//! Run-local values. `Rc` keeps copies O(1); a run never leaves its thread.

use std::fmt::Write as _;
use std::rc::Rc;

#[cfg(test)]
thread_local! {
    pub(crate) static OBJECT_METADATA_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Collections nest at most this deep, so encoding and dropping stay bounded.
pub const MAX_DEPTH: u32 = 128;
/// Integers beyond this magnitude keep their exact JSON token.
pub const MAX_SAFE: f64 = 9_007_199_254_740_991.0;

#[derive(Clone, Debug, Default)]
pub enum Value {
    #[default]
    Null,
    Bool(bool),
    Num(f64),
    /// An exact integer token beyond ±(2^53-1): comparable and forwardable,
    /// never rounded by arithmetic.
    Big(Rc<str>),
    Str(Rc<str>),
    Arr(Rc<Array>),
    Obj(Rc<Object>),
    Recipe(Reference),
    /// A dead local marked during debugging, never an operand.
    Released,
}

#[derive(Clone, Debug)]
pub enum Reference {
    Envelope(u32),
    Projection(Rc<(u32, Vec<Value>)>),
}

impl Reference {
    pub fn parts(&self) -> (u32, &[Value]) {
        match self {
            Self::Envelope(id) => (*id, &[]),
            Self::Projection(projection) => (projection.0, &projection.1),
        }
    }
}

#[derive(Debug, Default)]
pub struct Array {
    pub depth: u32,
    pub unresolved: bool,
    pub items: Vec<Value>,
}

/// Entries sorted by key, without duplicates.
#[derive(Clone, Debug, Default)]
pub struct Object {
    pub depth: u32,
    pub unresolved: bool,
    pub entries: Vec<(Rc<str>, Value)>,
}

impl Object {
    pub fn assoc(&mut self, key: Rc<str>, item: Value) -> Result<(), String> {
        let depth = item.depth() + 1;
        if depth > MAX_DEPTH {
            return Err(nesting_error());
        }
        let unresolved = item.unresolved();
        let replaced = match self.entries.binary_search_by(|(k, _)| (**k).cmp(&key)) {
            Ok(i) => Some(std::mem::replace(&mut self.entries[i].1, item)),
            Err(i) => {
                self.entries.insert(i, (key, item));
                None
            }
        };
        // Only removing a deepest child can lower the cached depth.
        if depth < self.depth
            && replaced
                .as_ref()
                .is_some_and(|v| v.depth() + 1 == self.depth)
        {
            self.depth = object_depth(&self.entries);
        } else {
            self.depth = self.depth.max(depth);
        }
        // Only removing an unresolved child can clear the cached flag.
        self.unresolved = unresolved
            || (self.unresolved
                && (!replaced.as_ref().is_some_and(Value::unresolved)
                    || self.entries.iter().any(|(_, v)| v.unresolved())));
        Ok(())
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        // most tool objects are small; a linear scan beats binary search there.
        if self.entries.len() <= 8 {
            return self
                .entries
                .iter()
                .find(|(k, _)| &**k == key)
                .map(|(_, v)| v);
        }
        self.entries
            .binary_search_by(|(k, _)| (**k).cmp(key))
            .ok()
            .map(|i| &self.entries[i].1)
    }
}

impl Value {
    pub fn depth(&self) -> u32 {
        match self {
            Value::Arr(a) => a.depth,
            Value::Obj(o) => o.depth,
            _ => 0,
        }
    }
    pub fn kind(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Num(_) | Value::Big(_) => "number",
            Value::Str(_) => "string",
            Value::Arr(_) => "array",
            Value::Obj(_) => "object",
            Value::Recipe(..) => "unresolved recipe",
            Value::Released => "released variable",
        }
    }
    pub fn unresolved(&self) -> bool {
        match self {
            Self::Recipe(..) => true,
            Self::Arr(array) => array.unresolved,
            Self::Obj(object) => object.unresolved,
            _ => false,
        }
    }
    pub fn concrete(&self) -> Result<(), String> {
        if self.unresolved() {
            Err("unresolved recipe; use resolve before inspecting or encoding its reply".into())
        } else {
            Ok(())
        }
    }
    pub fn array(items: Vec<Value>) -> Result<Value, String> {
        let depth = items.iter().map(Value::depth).max().unwrap_or(0) + 1;
        if depth > MAX_DEPTH {
            return Err(format!("values nest deeper than {MAX_DEPTH} levels"));
        }
        let unresolved = items.iter().any(Value::unresolved);
        Ok(Value::Arr(Rc::new(Array {
            depth,
            unresolved,
            items,
        })))
    }
    /// Sorts entries and rejects duplicate keys.
    pub fn object(mut entries: Vec<(Rc<str>, Value)>) -> Result<Value, String> {
        if !entries.is_sorted_by(|a, b| a.0 < b.0) {
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            if let Some(w) = entries.windows(2).find(|w| w[0].0 == w[1].0) {
                return Err(format!("duplicate object key {:?}", &*w[0].0));
            }
        }
        Value::object_sorted(entries)
    }
    /// Builds an object from entries already sorted without duplicates.
    pub fn object_sorted(entries: Vec<(Rc<str>, Value)>) -> Result<Value, String> {
        debug_assert!(entries.is_sorted_by(|a, b| a.0 < b.0));
        let depth = object_depth(&entries);
        if depth > MAX_DEPTH {
            return Err(nesting_error());
        }
        let unresolved = entries.iter().any(|(_, value)| value.unresolved());
        Ok(Value::Obj(Rc::new(Object {
            depth,
            unresolved,
            entries,
        })))
    }
    pub fn str(text: &str) -> Value {
        Value::Str(Rc::from(text))
    }
}

fn object_depth(entries: &[(Rc<str>, Value)]) -> u32 {
    #[cfg(test)]
    OBJECT_METADATA_SCANS.set(OBJECT_METADATA_SCANS.get() + 1);
    entries.iter().map(|(_, v)| v.depth()).max().unwrap_or(0) + 1
}

fn nesting_error() -> String {
    format!("values nest deeper than {MAX_DEPTH} levels")
}

/// Appends compact JSON, stopping once `out` exceeds `limit` bytes. Values
/// share structure, so their encoding can be exponentially larger than
/// their memory; the bound keeps a short program from exhausting memory.
pub fn encode_within(value: &Value, out: &mut String, limit: usize) -> Result<(), ()> {
    encode(value, out, limit, false)
}

/// Measures a typed template without serializing references for tools.
pub fn encode_template(value: &Value, out: &mut String, limit: usize) -> Result<(), ()> {
    encode(value, out, limit, true)
}

fn encode(value: &Value, out: &mut String, limit: usize, template: bool) -> Result<(), ()> {
    match value {
        Value::Recipe(..) if template => out.push_str("null"),
        Value::Recipe(..) | Value::Released => return Err(()),
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Num(n) => number(*n, out),
        Value::Big(token) => out.push_str(token),
        Value::Str(s) => string(s, out, limit)?,
        Value::Arr(a) => {
            out.push('[');
            for (i, item) in a.items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                encode(item, out, limit, template)?;
            }
            out.push(']');
        }
        Value::Obj(o) => {
            out.push('{');
            for (i, (key, item)) in o.entries.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                string(key, out, limit)?;
                out.push(':');
                encode(item, out, limit, template)?;
            }
            out.push('}');
        }
    }
    if out.len() > limit { Err(()) } else { Ok(()) }
}

/// A value as compact JSON for a person, cut after about `limit` bytes.
pub fn show(value: &Value, limit: usize) -> String {
    if matches!(value, Value::Released) {
        return "<released>".into();
    }
    if value.unresolved() {
        return match value {
            Value::Recipe(reference) => format!("<unresolved recipe {}>", reference.parts().0),
            _ => "<holds unresolved recipes>".into(),
        };
    }
    let mut out = String::new();
    if encode_within(value, &mut out, limit).is_err() {
        out.truncate(out.floor_char_boundary(limit));
        out.push_str(" ...");
    }
    out
}

pub fn number(n: f64, out: &mut String) {
    if n.fract() == 0.0 && n.abs() <= MAX_SAFE {
        #[expect(clippy::cast_possible_truncation, reason = "integral and in range")]
        let _ = write!(out, "{}", n as i64);
    } else if let Some(number) = serde_json::Number::from_f64(n) {
        let _ = write!(out, "{number}");
    } else {
        out.push_str("null");
    }
}

/// Stops once `out` exceeds `limit`: escapes grow a string up to sixfold.
fn string(s: &str, out: &mut String, limit: usize) -> Result<(), ()> {
    out.push('"');
    let bytes = s.as_bytes();
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let escape = match b {
            b'"' => "\\\"",
            b'\\' => "\\\\",
            b'\n' => "\\n",
            b'\r' => "\\r",
            b'\t' => "\\t",
            0..=0x1f => "",
            _ => continue,
        };
        out.push_str(&s[start..i]);
        if escape.is_empty() {
            let _ = write!(out, "\\u{b:04x}");
        } else {
            out.push_str(escape);
        }
        if out.len() > limit {
            return Err(());
        }
        start = i + 1;
    }
    out.push_str(&s[start..]);
    out.push('"');
    Ok(())
}

/// Scalar equality; numbers compare exactly, including preserved tokens.
#[expect(clippy::float_cmp, reason = "equality is exact by definition")]
#[expect(clippy::match_same_arms, reason = "each arm compares a different type")]
pub fn equal(left: &Value, right: &Value) -> Option<bool> {
    Some(match (left, right) {
        (Value::Recipe(..), _) | (_, Value::Recipe(..)) => return None,
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Num(x), Value::Num(y)) => x == y,
        (Value::Big(x), Value::Big(y)) => x == y,
        // a preserved token lies beyond every safe float, but 2^53 itself is a float.
        // only a float the token parses to can match, so most compares skip the format.
        (Value::Big(token), Value::Num(n)) | (Value::Num(n), Value::Big(token)) => {
            n.abs() > MAX_SAFE && token.parse() == Ok(*n) && format!("{n:.0}") == **token
        }
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::Arr(_) | Value::Obj(_), _) | (_, Value::Arr(_) | Value::Obj(_)) => return None,
        _ => false,
    })
}
