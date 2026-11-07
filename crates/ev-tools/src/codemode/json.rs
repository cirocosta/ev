//! A direct JSON reader into run values, so tool data never passes through
//! `serde_json::Value`, whose numbers are strings in this workspace.

use super::Budget;
use super::value::{MAX_DEPTH, MAX_SAFE, Value};
use std::rc::Rc;

pub fn parse(text: &str, budget: &mut Budget) -> Result<Value, String> {
    budget.bytes(text.len())?;
    parse_counted(text, budget)
}

/// Parses text whose bytes the caller already counted.
pub fn parse_counted(text: &str, budget: &mut Budget) -> Result<Value, String> {
    let mut p = Parser {
        text,
        bytes: text.as_bytes(),
        at: 0,
        budget,
        values: Vec::new(),
        keys: Vec::new(),
        interned: vec![None; INTERNED],
        shapes: Vec::new(),
    };
    p.space();
    let value = p.value(0)?;
    p.space();
    if p.at != p.bytes.len() {
        return Err(p.error("unexpected data after the JSON value"));
    }
    Ok(value)
}

/// Keys and short values such as status names repeat across rows; a small
/// hashed table shares one allocation per repeated string.
const INTERNED: usize = 256;
const INTERN_MAX: usize = 24;
/// Shapes alternate in nested rows, so a few are remembered.
const SHAPES: usize = 8;

/// One object key order and the permutation that sorts it.
struct Shape {
    keys: Vec<Rc<str>>,
    sorted: Vec<(Rc<str>, u32)>,
}

struct Parser<'a, 'b> {
    text: &'a str,
    bytes: &'a [u8],
    at: usize,
    budget: &'b mut Budget,
    /// Items and entry values of the open collections, so each collection
    /// allocates once at its final size.
    values: Vec<Value>,
    keys: Vec<Rc<str>>,
    interned: Vec<Option<Rc<str>>>,
    shapes: Vec<Shape>,
}

impl Parser<'_, '_> {
    /// Quotes around the failure: an offset alone sends the program hunting
    /// for a value it cannot see. Bytes on each side keep whole files out.
    fn error(&self, message: &str) -> String {
        const QUOTED: usize = 32;
        let start = self
            .text
            .floor_char_boundary(self.at.saturating_sub(QUOTED));
        let end = self.text.ceil_char_boundary(self.at.saturating_add(QUOTED));
        let before = if start > 0 { "..." } else { "" };
        let after = if end < self.text.len() { "..." } else { "" };
        format!(
            "invalid JSON at byte {} in {before}{:?}{after}: {message}",
            self.at,
            &self.text[start..end]
        )
    }
    fn space(&mut self) {
        while let Some(b' ' | b'\n' | b'\r' | b'\t') = self.bytes.get(self.at) {
            self.at += 1;
        }
    }
    fn literal(&mut self, word: &str, value: Value) -> Result<Value, String> {
        if self.bytes[self.at..].starts_with(word.as_bytes()) {
            self.at += word.len();
            Ok(value)
        } else {
            Err(self.error("unknown literal"))
        }
    }
    fn value(&mut self, depth: u32) -> Result<Value, String> {
        self.budget.values(1)?;
        match self.bytes.get(self.at) {
            Some(b'{') => self.object(depth + 1),
            Some(b'[') => self.array(depth + 1),
            Some(b'"') => Ok(Value::Str(self.string()?)),
            Some(b't') => self.literal("true", Value::Bool(true)),
            Some(b'f') => self.literal("false", Value::Bool(false)),
            Some(b'n') => self.literal("null", Value::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) => Err(self.error("expected a value")),
            None => Err(self.error("unexpected end")),
        }
    }
    fn array(&mut self, depth: u32) -> Result<Value, String> {
        if depth > MAX_DEPTH {
            return Err(self.error("nesting is too deep"));
        }
        self.at += 1;
        let mark = self.values.len();
        self.space();
        if self.bytes.get(self.at) == Some(&b']') {
            self.at += 1;
            return Value::array(Vec::new());
        }
        loop {
            self.space();
            let item = self.value(depth)?;
            self.values.push(item);
            self.space();
            match self.bytes.get(self.at) {
                Some(b',') => self.at += 1,
                Some(b']') => {
                    self.at += 1;
                    let items = self.values.drain(mark..).collect();
                    return Value::array(items);
                }
                _ => return Err(self.error("expected , or ]")),
            }
        }
    }
    fn object(&mut self, depth: u32) -> Result<Value, String> {
        if depth > MAX_DEPTH {
            return Err(self.error("nesting is too deep"));
        }
        self.at += 1;
        let mark = self.values.len();
        let key_mark = self.keys.len();
        self.space();
        if self.bytes.get(self.at) == Some(&b'}') {
            self.at += 1;
            return Value::object(Vec::new());
        }
        loop {
            self.space();
            if self.bytes.get(self.at) != Some(&b'"') {
                return Err(self.error("expected a string key"));
            }
            let key = self.key()?;
            self.keys.push(key);
            self.space();
            if self.bytes.get(self.at) != Some(&b':') {
                return Err(self.error("expected :"));
            }
            self.at += 1;
            self.space();
            let item = self.value(depth)?;
            self.values.push(item);
            self.space();
            match self.bytes.get(self.at) {
                Some(b',') => self.at += 1,
                Some(b'}') => {
                    self.at += 1;
                    return self.finish_object(mark, key_mark);
                }
                _ => return Err(self.error("expected , or }")),
            }
        }
    }
    /// Sorts the open object's entries through a remembered shape.
    fn finish_object(&mut self, mark: usize, key_mark: usize) -> Result<Value, String> {
        let keys = &self.keys[key_mark..];
        let found = self.shapes.iter().position(|shape| {
            shape.keys.len() == keys.len()
                && shape.keys.iter().zip(keys).all(|(a, b)| Rc::ptr_eq(a, b))
        });
        let index = if let Some(index) = found {
            index
        } else {
            {
                let mut sorted: Vec<(Rc<str>, u32)> = keys
                    .iter()
                    .enumerate()
                    .map(|(i, k)| (k.clone(), u32::try_from(i).unwrap_or(u32::MAX)))
                    .collect();
                sorted.sort_by(|a, b| a.0.cmp(&b.0));
                if let Some(w) = sorted.windows(2).find(|w| w[0].0 == w[1].0) {
                    return Err(self.error(&format!("duplicate object key {:?}", &*w[0].0)));
                }
                if self.shapes.len() == SHAPES {
                    self.shapes.remove(0);
                }
                self.shapes.push(Shape {
                    keys: keys.to_vec(),
                    sorted,
                });
                self.shapes.len() - 1
            }
        };
        let values = &mut self.values[mark..];
        let entries = self.shapes[index]
            .sorted
            .iter()
            .map(|(key, from)| (key.clone(), std::mem::take(&mut values[*from as usize])))
            .collect();
        self.values.truncate(mark);
        self.keys.truncate(key_mark);
        Value::object_sorted(entries)
    }
    fn key(&mut self) -> Result<Rc<str>, String> {
        self.string()
    }
    /// Shares short strings through a direct-mapped table.
    fn intern(&mut self, text: &str) -> Rc<str> {
        if text.len() > INTERN_MAX {
            return Rc::from(text);
        }
        // FNV-1a: short, cheap, and good enough for a direct-mapped table.
        let mut hash: u32 = 0x811c_9dc5;
        for &b in text.as_bytes() {
            hash = (hash ^ u32::from(b)).wrapping_mul(0x0100_0193);
        }
        let slot = &mut self.interned[(hash as usize) % INTERNED];
        if let Some(existing) = slot
            && **existing == *text
        {
            return existing.clone();
        }
        let fresh: Rc<str> = Rc::from(text);
        *slot = Some(fresh.clone());
        fresh
    }
    /// The end of the run of bytes needing no escape handling.
    fn plain_end(&self, mut at: usize) -> usize {
        // eight bytes at a time: find a quote, backslash, or control byte.
        const ONES: u64 = 0x0101_0101_0101_0101;
        const HIGHS: u64 = 0x8080_8080_8080_8080;
        while let Some(chunk) = self.bytes.get(at..at + 8) {
            let word = u64::from_le_bytes(chunk.try_into().expect("eight bytes"));
            let quote = word ^ (ONES * u64::from(b'"'));
            let slash = word ^ (ONES * u64::from(b'\\'));
            let zero = |x: u64| x.wrapping_sub(ONES) & !x & HIGHS;
            let control = word.wrapping_sub(ONES * 0x20) & !word & HIGHS;
            let hits = zero(quote) | zero(slash) | control;
            if hits != 0 {
                return at + (hits.trailing_zeros() / 8) as usize;
            }
            at += 8;
        }
        while let Some(&b) = self.bytes.get(at) {
            if b == b'"' || b == b'\\' || b < 0x20 {
                break;
            }
            at += 1;
        }
        at
    }
    fn string(&mut self) -> Result<Rc<str>, String> {
        let start = self.at + 1;
        self.at = self.plain_end(start);
        match self.bytes.get(self.at) {
            Some(b'"') => {
                self.at += 1;
                let text = &self.text[start..self.at - 1];
                Ok(self.intern(text))
            }
            Some(b'\\') => self.escaped(start),
            Some(_) => Err(self.error("control character in string")),
            None => Err(self.error("unterminated string")),
        }
    }
    fn escaped(&mut self, start: usize) -> Result<Rc<str>, String> {
        let mut out = String::from(&self.text[start..self.at]);
        loop {
            let Some(&b) = self.bytes.get(self.at) else {
                return Err(self.error("unterminated string"));
            };
            match b {
                b'"' => {
                    self.at += 1;
                    return Ok(Rc::from(out));
                }
                b'\\' => {
                    self.at += 1;
                    let c = match self.bytes.get(self.at) {
                        Some(b'"') => '"',
                        Some(b'\\') => '\\',
                        Some(b'/') => '/',
                        Some(b'b') => '\u{8}',
                        Some(b'f') => '\u{c}',
                        Some(b'n') => '\n',
                        Some(b'r') => '\r',
                        Some(b't') => '\t',
                        Some(b'u') => self.unicode()?,
                        _ => return Err(self.error("invalid escape")),
                    };
                    self.at += 1;
                    out.push(c);
                }
                0..=0x1f => return Err(self.error("control character in string")),
                _ => {
                    // copy the run up to the next quote or escape at once.
                    let run = self.at;
                    self.at = self.plain_end(run);
                    out.push_str(&self.text[run..self.at]);
                }
            }
        }
    }
    /// Reads `uXXXX` (and a following low surrogate); leaves `at` on the last digit.
    fn unicode(&mut self) -> Result<char, String> {
        let high = self.hex4()?;
        let code = if (0xd800..0xdc00).contains(&high) {
            if self.bytes.get(self.at + 1..self.at + 3) != Some(b"\\u") {
                return Err(self.error("unpaired surrogate"));
            }
            self.at += 2;
            let low = self.hex4()?;
            if !(0xdc00..0xe000).contains(&low) {
                return Err(self.error("unpaired surrogate"));
            }
            0x10000 + ((high - 0xd800) << 10) + (low - 0xdc00)
        } else {
            high
        };
        char::from_u32(code).ok_or_else(|| self.error("unpaired surrogate"))
    }
    fn hex4(&mut self) -> Result<u32, String> {
        let digits = self
            .bytes
            .get(self.at + 1..self.at + 5)
            .ok_or_else(|| self.error("short unicode escape"))?;
        let mut code = 0;
        for &d in digits {
            code = code * 16
                + char::from(d)
                    .to_digit(16)
                    .ok_or_else(|| self.error("invalid unicode escape"))?;
        }
        self.at += 4;
        Ok(code)
    }
    fn number(&mut self) -> Result<Value, String> {
        let (token, end) =
            scan_number(self.bytes, self.at).ok_or_else(|| self.error("invalid number"))?;
        self.at = end;
        number_value(&self.text[token..end]).map_err(|e| self.error(e))
    }
}

/// Returns the token start and end of a JSON number at `at`.
pub fn scan_number(bytes: &[u8], at: usize) -> Option<(usize, usize)> {
    let mut i = at;
    if bytes.get(i) == Some(&b'-') {
        i += 1;
    }
    match bytes.get(i) {
        Some(b'0') => i += 1,
        Some(b'1'..=b'9') => {
            while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
        }
        _ => return None,
    }
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        if !bytes.get(i).is_some_and(u8::is_ascii_digit) {
            return None;
        }
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    if let Some(b'e' | b'E') = bytes.get(i) {
        i += 1;
        if let Some(b'+' | b'-') = bytes.get(i) {
            i += 1;
        }
        if !bytes.get(i).is_some_and(u8::is_ascii_digit) {
            return None;
        }
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    Some((at, i))
}

/// Converts a validated JSON number token.
pub fn number_value(token: &str) -> Result<Value, &'static str> {
    let digits = token.strip_prefix('-').unwrap_or(token);
    let integer = digits.bytes().all(|b| b.is_ascii_digit());
    if integer && digits.len() <= 15 {
        // exact without float parsing: at most 15 digits fit in 2^53.
        let mut n: i64 = 0;
        for b in digits.bytes() {
            n = n * 10 + i64::from(b - b'0');
        }
        #[expect(clippy::cast_precision_loss, reason = "below 2^53")]
        let n = n as f64;
        return Ok(Value::Num(if digits.len() == token.len() { n } else { -n }));
    }
    if let Some(n) = decimal(digits) {
        return Ok(Value::Num(if digits.len() == token.len() { n } else { -n }));
    }
    let n: f64 = token.parse().map_err(|_| "invalid number")?;
    if !n.is_finite() {
        return Err("number must be finite");
    }
    if integer && n.abs() > MAX_SAFE {
        return Ok(Value::Big(Rc::from(token)));
    }
    Ok(Value::Num(n))
}

/// Converts host data, counting each value and string byte.
pub fn from_serde(value: &serde_json::Value, budget: &mut Budget) -> Result<Value, String> {
    from_serde_at(value, budget, 0)
}

fn from_serde_at(
    value: &serde_json::Value,
    budget: &mut Budget,
    depth: u32,
) -> Result<Value, String> {
    budget.values(1)?;
    if depth > MAX_DEPTH {
        return Err("tool data nests too deeply".into());
    }
    Ok(match value {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(b) => Value::Bool(*b),
        serde_json::Value::Number(n) => {
            let token = n.to_string();
            number_value(&token).map_err(str::to_string)?
        }
        serde_json::Value::String(s) => {
            budget.bytes(s.len())?;
            Value::str(s)
        }
        serde_json::Value::Array(items) => Value::array(
            items
                .iter()
                .map(|v| from_serde_at(v, budget, depth + 1))
                .collect::<Result<_, _>>()?,
        )?,
        serde_json::Value::Object(fields) => Value::object(
            fields
                .iter()
                .map(|(k, v)| {
                    budget.bytes(k.len())?;
                    Ok((Rc::from(k.as_str()), from_serde_at(v, budget, depth + 1)?))
                })
                .collect::<Result<_, String>>()?,
        )?,
    })
}

/// Clinger's fast path: an integer mantissa below 2^53 divided by an exact
/// power of ten rounds correctly. Covers decimals such as `96.25`.
fn decimal(digits: &str) -> Option<f64> {
    const POWERS: [f64; 16] = [
        1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15,
    ];
    let (whole, fraction) = digits.split_once('.')?;
    if whole.len() + fraction.len() > 15 || fraction.bytes().any(|b| !b.is_ascii_digit()) {
        return None;
    }
    let mut mantissa: u64 = 0;
    for b in whole.bytes().chain(fraction.bytes()) {
        mantissa = mantissa * 10 + u64::from(b - b'0');
    }
    #[expect(clippy::cast_precision_loss, reason = "at most 15 digits, below 2^53")]
    Some(mantissa as f64 / POWERS[fraction.len()])
}
