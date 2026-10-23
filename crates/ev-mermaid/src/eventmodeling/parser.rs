use super::{Diagram, Frame, Kind, Lane, Note, Specification};
use crate::{
    Error,
    source::{Line, MAX_EDGES, MAX_NODES, MAX_SOURCE_BYTES},
};
use std::collections::{HashMap, HashSet};

#[derive(Debug)]
struct Token {
    text: String,
    line: usize,
}
struct Reader {
    tokens: Vec<Token>,
    pos: usize,
}
impl Reader {
    fn peek(&self) -> &str {
        self.tokens.get(self.pos).map_or("", |t| t.text.as_str())
    }
    fn line(&self) -> usize {
        self.tokens.get(self.pos).map_or(1, |t| t.line)
    }
    fn take(&mut self) -> Result<String, Error> {
        let t = self.tokens.get(self.pos).ok_or_else(|| {
            Error::syntax(self.line(), "unexpected end of event modeling diagram")
        })?;
        self.pos += 1;
        Ok(t.text.clone())
    }
    fn expect(&mut self, s: &str) -> Result<(), Error> {
        if self.peek() != s {
            return Err(Error::syntax(self.line(), &format!("expected {s}")));
        }
        self.pos += 1;
        Ok(())
    }
    fn accept(&mut self, s: &str) -> bool {
        if self.peek() == s {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn id(&mut self) -> Result<String, Error> {
        let line = self.line();
        let s = self.take()?;
        if !identifier(&s) || reserved(&s) {
            return Err(Error::syntax(line, "expected an entity identifier"));
        }
        Ok(s)
    }
    fn qualified(&mut self) -> Result<String, Error> {
        let mut s = self.id()?;
        while self.accept(".") {
            s.push('.');
            s.push_str(&self.id()?);
        }
        Ok(s)
    }
    fn frame_id(&mut self) -> Result<String, Error> {
        let line = self.line();
        let s = self.take()?;
        if s.is_empty() || s.len() > 3 || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Error::syntax(
                line,
                "expected a one-to-three digit frame ID",
            ));
        }
        Ok(s)
    }
    fn data_type(&mut self) -> Result<Option<String>, Error> {
        if !self.accept("`") {
            return Ok(None);
        }
        let line = self.line();
        let s = self.take()?;
        if ![
            "json", "jsobj", "figma", "salt", "uri", "md", "html", "text",
        ]
        .contains(&s.as_str())
        {
            return Err(Error::syntax(line, "unknown event modeling data type"));
        }
        self.expect("`")?;
        Ok(Some(s))
    }
    fn block(&mut self) -> Result<String, Error> {
        let line = self.line();
        let s = self.take()?;
        if !s.starts_with(['{', '\'', '"']) {
            return Err(Error::syntax(line, "expected a data block or quoted value"));
        }
        Ok(block_text(&s))
    }
}
fn identifier(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}
fn kind(s: &str) -> Option<Kind> {
    match s {
        "ui" => Some(Kind::Ui),
        "pcr" | "processor" => Some(Kind::Processor),
        "cmd" | "command" => Some(Kind::Command),
        "rmo" | "readmodel" => Some(Kind::ReadModel),
        "evt" | "event" => Some(Kind::Event),
        _ => None,
    }
}
fn reserved(s: &str) -> bool {
    kind(s).is_some()
        || [
            "tf",
            "timeframe",
            "rf",
            "resetframe",
            "entity",
            "data",
            "note",
            "gwt",
            "given",
            "when",
            "then",
            "json",
            "jsobj",
            "figma",
            "salt",
            "uri",
            "md",
            "html",
            "text",
        ]
        .contains(&s)
}
fn block_text(raw: &str) -> String {
    let inner = match (raw.find('{'), raw.rfind('}')) {
        (Some(a), Some(b)) if b > a => &raw[a + 1..b],
        _ => &raw[1..raw.len() - 1],
    };
    let rows: Vec<_> = inner.lines().collect();
    let indent = rows
        .iter()
        .filter(|r| !r.trim().is_empty())
        .map(|r| r.len() - r.trim_start().len())
        .min()
        .unwrap_or(0);
    rows.iter()
        .map(|r| r.get(indent.min(r.len())..).unwrap_or("").trim_end())
        .collect::<Vec<_>>()
        .join("\n")
        .trim_matches('\n')
        .to_string()
}

fn lex(lines: &[Line]) -> Result<Vec<Token>, Error> {
    let bytes = lines.iter().map(|l| l.text.len() + 1).sum::<usize>();
    if bytes > MAX_SOURCE_BYTES {
        return Err(Error::limit("event modeling source exceeds 50000 bytes"));
    }
    let text = lines
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let mut tokens = Vec::new();
    let mut at = 0;
    let mut row = 0;
    while at < text.len() {
        let rest = &text[at..];
        let ch = rest.chars().next().unwrap_or(' ');
        if ch.is_whitespace() {
            if ch == '\n' {
                row += 1;
            }
            at += ch.len_utf8();
            continue;
        }
        let line = lines.get(row).map_or(1, |l| l.num);
        let len = token_len(rest, line)?;
        let value = &rest[..len];
        if !["//", "/*", "%%"]
            .iter()
            .any(|prefix| value.starts_with(prefix))
        {
            tokens.push(Token {
                text: value.to_string(),
                line,
            });
        }
        row += value.bytes().filter(|b| *b == b'\n').count();
        at += len;
    }
    Ok(tokens)
}
fn token_len(s: &str, line: usize) -> Result<usize, Error> {
    if s.starts_with("/*") {
        return s
            .find("*/")
            .map(|i| i + 2)
            .ok_or_else(|| Error::syntax(line, "unterminated comment"));
    }
    if s.starts_with("//") || s.starts_with("%%") {
        return Ok(s.find('\n').unwrap_or(s.len()));
    }
    if let Some(length) = metadata_len(s, line) {
        return length;
    }
    if s.starts_with('{') {
        return block_len(s, line);
    }
    if s.starts_with(['\'', '"']) {
        let quote = s.chars().next().unwrap_or('"');
        let end = s.find('\n').unwrap_or(s.len());
        return s[1..end]
            .rfind(quote)
            .map(|i| i + 2)
            .ok_or_else(|| Error::syntax(line, "unterminated quoted data"));
    }
    word_len(s, line)
}
fn metadata_len(s: &str, line: usize) -> Option<Result<usize, Error>> {
    for prefix in ["title ", "accTitle:", "accDescr:"] {
        if s.starts_with(prefix) {
            return Some(Ok(s.find('\n').unwrap_or(s.len())));
        }
    }
    if s.starts_with("accDescr") && s[8..].trim_start().starts_with('{') {
        return Some(
            s.find('}')
                .map(|i| i + 1)
                .ok_or_else(|| Error::syntax(line, "unterminated accessibility description")),
        );
    }
    None
}
fn word_len(s: &str, line: usize) -> Result<usize, Error> {
    for sign in ["->>", "[[", "]]", "`", "."] {
        if s.starts_with(sign) {
            return Ok(sign.len());
        }
    }
    let len = s
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(s.len());
    if len == 0 {
        return Err(Error::syntax(line, "unsupported event modeling syntax"));
    }
    Ok(len)
}
fn block_len(s: &str, line: usize) -> Result<usize, Error> {
    // inline blocks consume through the final brace on their line; multiline blocks end on a standalone brace.
    let first = s.find('\n').unwrap_or(s.len());
    if let Some(end) = s[..first].rfind('}') {
        return Ok(end + 1);
    }
    // inspect each line once; brace-heavy literal data must not rescan its prefix.
    let mut offset = first;
    for text in s[first..].split_inclusive('\n') {
        let content = text.trim_start();
        if content.starts_with('}') {
            return Ok(offset + text.len() - content.len() + 1);
        }
        offset += text.len();
    }
    Err(Error::syntax(
        line,
        "unterminated data block; put the closing brace on its own line",
    ))
}

struct Pending {
    frame: Frame,
    sources: Vec<String>,
    reference: Option<String>,
}
fn frame(r: &mut Reader, reset: bool) -> Result<Pending, Error> {
    let id = r.frame_id()?;
    let line = r.line();
    let k = r.take()?;
    let kind = kind(&k).ok_or_else(|| {
        Error::syntax(line, "expected ui, command, event, readmodel, or processor")
    })?;
    let entity = r.qualified()?;
    let mut sources = Vec::new();
    while r.accept("->>") {
        sources.push(r.frame_id()?);
    }
    let reference = if r.accept("[[") {
        let name = r.id()?;
        r.expect("]]")?;
        Some(name)
    } else {
        None
    };
    let data_type = r.data_type()?;
    let data = if data_type.is_some() || r.peek().starts_with(['{', '\'', '"']) {
        Some(r.block()?)
    } else {
        None
    };
    Ok(Pending {
        frame: Frame {
            id,
            kind,
            name: entity.clone(),
            entity,
            lane: 0,
            reset,
            data,
            data_type,
        },
        sources,
        reference,
    })
}
fn statements(r: &mut Reader) -> Result<Vec<String>, Error> {
    let mut out = Vec::new();
    while kind(r.peek()).is_some() {
        r.take()?;
        out.push(r.id()?);
    }
    if out.is_empty() {
        return Err(Error::syntax(
            r.line(),
            "expected a given/when/then entity statement",
        ));
    }
    Ok(out)
}
fn specification(r: &mut Reader) -> Result<Specification, Error> {
    let frame = r.frame_id()?;
    r.expect("given")?;
    let given = statements(r)?;
    let when = if r.accept("when") {
        statements(r)?
    } else {
        Vec::new()
    };
    r.expect("then")?;
    let then = statements(r)?;
    Ok(Specification {
        frame,
        given,
        when,
        then,
    })
}
/// Parses the Pele event modeling grammar with bounded frame and relation counts.
pub fn parse(lines: &[Line]) -> Result<Diagram, Error> {
    let mut r = Reader {
        tokens: lex(lines)?,
        pos: 0,
    };
    r.expect("eventmodeling")?;
    let mut d = Diagram::default();
    let mut pending = Vec::new();
    let mut data = HashMap::new();
    let mut ids = HashSet::new();
    while !r.peek().is_empty() {
        if r.pos > 20_000 {
            return Err(Error::limit("too many event modeling tokens"));
        }
        let line = r.line();
        let word = r.take()?;
        match word.as_str() {
            "tf" | "timeframe" | "rf" | "resetframe" => {
                let p = frame(&mut r, word == "rf" || word == "resetframe")?;
                if !ids.insert(p.frame.id.clone()) {
                    return Err(Error::syntax(
                        line,
                        &format!("duplicate event modeling frame ID {}", p.frame.id),
                    ));
                }
                pending.push(p);
            }
            "entity" => d.entities.push(r.qualified()?),
            "data" => {
                let id = r.id()?;
                r.data_type()?;
                let text = r.block()?;
                data.entry(id).or_insert(text);
            }
            "note" => {
                let frame = r.frame_id()?;
                let data_type = r.data_type()?;
                let text = r.block()?;
                d.notes.push(Note {
                    frame,
                    text,
                    data_type,
                });
            }
            "gwt" => d.specifications.push(specification(&mut r)?),
            _ => metadata(&mut d, &word, line)?,
        }
        if pending.len() + d.notes.len() + d.specifications.len() + d.entities.len() > MAX_NODES {
            return Err(Error::limit("event modeling exceeds 500 frames and cards"));
        }
    }
    build(&mut d, pending, &data)?;
    Ok(d)
}
fn metadata(d: &mut Diagram, s: &str, line: usize) -> Result<(), Error> {
    if let Some(v) = s.strip_prefix("title ") {
        d.title = Some(v.trim().to_string());
    } else if let Some(v) = s.strip_prefix("accTitle:") {
        d.acc_title = Some(v.trim().to_string());
    } else if let Some(v) = s.strip_prefix("accDescr:") {
        d.acc_descr = Some(v.trim().to_string());
    } else if s.starts_with("accDescr") && s.contains('{') {
        d.acc_descr = Some(block_text(s));
    } else {
        return Err(Error::syntax(
            line,
            "expected a frame, entity, data, note, or specification",
        ));
    }
    Ok(())
}
fn build(
    d: &mut Diagram,
    pending: Vec<Pending>,
    data: &HashMap<String, String>,
) -> Result<(), Error> {
    let mut expanded_bytes = 0;
    let mut expanded_rows = 0;
    for mut p in pending {
        let lane = lane_for(d, &mut p.frame);
        p.frame.lane = lane;
        if let Some(text) = p.reference.and_then(|id| data.get(&id)) {
            p.frame.data = Some(text.clone());
        }
        expanded_bytes += p.frame.data.as_ref().map_or(0, String::len);
        expanded_rows += p.frame.data.as_deref().map_or(0, |text| {
            text.split('\n')
                .map(|row| row.len().div_ceil(48).max(1))
                .sum::<usize>()
        });
        if expanded_rows > 10_000 {
            return Err(Error::limit(
                "event modeling expanded data exceeds 10000 rows; reduce repeated data references",
            ));
        }
        if expanded_bytes > 200_000 {
            return Err(Error::limit(
                "event modeling expanded data exceeds 200000 bytes; reduce repeated data references",
            ));
        }
        connect(d, &p.frame, &p.sources);
        d.frames.push(p.frame);
        if d.relations.len() > MAX_EDGES {
            return Err(Error::limit("event modeling exceeds 1000 relations"));
        }
    }
    let mut order: Vec<_> = (0..d.lanes.len()).collect();
    order.sort_by_key(|&i| d.lanes[i].index);
    for frame in &mut d.frames {
        frame.lane = order.iter().position(|&i| i == frame.lane).unwrap_or(0);
    }
    d.lanes = order.into_iter().map(|i| d.lanes[i].clone()).collect();
    Ok(())
}

fn lane_for(d: &mut Diagram, frame: &mut Frame) -> usize {
    let parts: Vec<_> = frame.entity.split('.').collect();
    let namespace = (parts.len() == 2).then(|| parts[0].to_string());
    if parts.len() == 2 {
        frame.name = parts[1].to_string();
    }
    let group = frame.kind.group();
    d.lanes
        .iter()
        .position(|l| l.group == group && l.namespace == namespace)
        .unwrap_or_else(|| {
            let label = namespace.as_ref().map_or_else(
                || ["UI/Automation", "Command/Read Model", "Events"][group].to_string(),
                |n| format!("{}{}", ["UI/A: ", "C/RM: ", "Stream: "][group], n),
            );
            let offset = if namespace.is_some() {
                1 + d
                    .lanes
                    .iter()
                    .filter(|lane| lane.group == group && lane.namespace.is_some())
                    .count()
            } else {
                0
            };
            d.lanes.push(Lane {
                index: group * 100 + offset,
                label,
                group,
                namespace,
            });
            d.lanes.len() - 1
        })
}

fn connect(d: &mut Diagram, frame: &Frame, sources: &[String]) {
    let target = d.frames.len();
    if !sources.is_empty() {
        for (i, f) in d.frames.iter().enumerate() {
            if sources.contains(&f.id) {
                d.relations.push((i, target));
            }
        }
        if sources.contains(&frame.id) {
            d.relations.push((target, target));
        }
    } else if !frame.reset
        && let Some(i) = d.frames.iter().rposition(|f| f.lane != frame.lane)
    {
        d.relations.push((i, target));
    }
}
