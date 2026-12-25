#[cfg(test)]
mod tests;

use std::ops::Range;

use serde_json::value::RawValue;

pub(super) const MAX_BYTES: usize = 2_621_440;
const MAX_ROWS: usize = 10_000;
const MAX_DEPTH: u8 = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    Document,
    Lines,
}

impl Format {
    pub(crate) fn of(path: &str) -> Option<Self> {
        let ext = std::path::Path::new(path).extension()?.to_str()?;
        if ext.eq_ignore_ascii_case("json") {
            Some(Self::Document)
        } else if ext.eq_ignore_ascii_case("jsonl") || ext.eq_ignore_ascii_case("ndjson") {
            Some(Self::Lines)
        } else {
            None
        }
    }
}

#[derive(Default)]
pub(crate) struct Model {
    pub(super) source: String,
    pub(super) rows: Vec<Row>,
    /// What the preview shows of the file, in one line.
    pub(super) says: String,
    pub(super) notice: Option<&'static str>,
}

pub(super) enum Body {
    Token(Range<usize>),
    Fixed(&'static str),
    Error(String),
}

pub(super) struct Row {
    pub depth: u8,
    pub key: Option<Range<usize>>,
    pub body: Body,
    pub comma: bool,
    // The first row after the matching closer; stable indices within this model.
    pub end: Option<usize>,
    /// How long a key or value is that the row draws only the start of.
    pub size: Option<Box<str>>,
}

impl Row {
    pub fn text<'a>(&'a self, source: &'a str) -> &'a str {
        match &self.body {
            Body::Token(span) => &source[span.clone()],
            Body::Fixed(text) => text,
            Body::Error(text) => text,
        }
    }
}

pub(super) fn prepare(source: String, format: Format, cut: bool) -> Model {
    let mut model = parse(source, format, cut);
    let source = &model.source;
    for row in &mut model.rows {
        let long = row.key.as_ref().map_or(0, ExactSizeIterator::len);
        let long = long.max(row.text(source).len());
        if long > super::MAX_ROW_BYTES {
            row.size = Some(crate::feed::paint::fmt::bytes(long as u64).into());
        }
    }
    model.says = match (model.notice, format) {
        (Some(notice), _) => notice.into(),
        (None, Format::Document) => String::new(),
        (None, Format::Lines) => {
            // a record is one line of the file: its closer is not another
            let closes = |row: &Row| matches!(row.body, Body::Fixed("}" | "]"));
            let records = model.rows.iter().filter(|r| r.depth == 0 && !closes(r));
            crate::feed::paint::fmt::count(records.count() as u64, "record", "records")
        }
    };
    model
}

fn parse(mut source: String, format: Format, cut: bool) -> Model {
    let mut model = Model::default();
    if cut || source.len() > MAX_BYTES {
        if format == Format::Document {
            model.notice = Some("JSON preview limit: 2.5 MiB. The full text is in Edit.");
            return model;
        }
        let end = source.as_bytes()[..source.len().min(MAX_BYTES)]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1);
        source.truncate(end);
        model.notice = Some("More records not shown (2.5 MiB preview limit).");
    }
    // some editors start the file with a byte order mark, which is not JSON
    let json = source.strip_prefix('\u{feff}').unwrap_or(&source);
    if format == Format::Document {
        if let Err(problem) = record(&source, json, &mut model.rows) {
            model.rows.clear();
            model.rows.push(problem.row(None));
        }
    } else {
        for (line, text) in json.split('\n').enumerate() {
            if text.trim_matches(json_space).is_empty() {
                continue;
            }
            let start = model.rows.len();
            if start == MAX_ROWS {
                model.notice = Some("More records not shown (10,000-row preview limit).");
                break;
            }
            if let Err(problem) = record(&source, text, &mut model.rows) {
                model.rows.truncate(start);
                if matches!(problem, Problem::Rows) {
                    model.notice = Some("More records not shown (10,000-row preview limit).");
                    break;
                }
                model.rows.push(problem.row(Some(line + 1)));
            }
        }
        if model.rows.is_empty() && model.notice.is_none() {
            model.notice = Some("No JSON records.");
        }
    }
    model.source = source;
    model
}

fn json_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

enum Problem {
    Invalid {
        line: usize,
        column: usize,
        reason: String,
    },
    Depth,
    Rows,
}

impl Problem {
    fn row(self, physical: Option<usize>) -> Row {
        let message = match self {
            Self::Invalid {
                line,
                column,
                reason,
            } => {
                let line = physical.unwrap_or(line);
                format!("Line {line}, column {column}: {reason}")
            }
            Self::Depth => physical.map_or_else(
                || "JSON preview limit: 64 container levels.".to_owned(),
                |line| format!("Line {line}: JSON preview limit of 64 container levels."),
            ),
            Self::Rows => "JSON preview limit: 10,000 rows.".to_owned(),
        };
        Row {
            depth: 0,
            key: None,
            body: Body::Error(message),
            comma: false,
            end: None,
            size: None,
        }
    }
}

fn invalid(input: &str, offset: usize, error: &serde_json::Error) -> Problem {
    let prefix = &input.as_bytes()[..offset];
    let newlines = memchr::memchr_iter(b'\n', prefix).count();
    let column_base = memchr::memrchr(b'\n', prefix).map_or(offset, |i| offset - i - 1);
    let mut reason = error.to_string();
    if let Some(at) = reason.rfind(" at line ") {
        reason.truncate(at);
    }
    Problem::Invalid {
        line: newlines + error.line(),
        column: error.column() + if error.line() == 1 { column_base } else { 0 },
        reason,
    }
}

fn record(source: &str, input: &str, rows: &mut Vec<Row>) -> Result<(), Problem> {
    // Borrowing RawValue validates the grammar and trailing input without a DOM.
    // Its string-skip path does not check surrogate pairs; check \u strings
    // through serde's ordinary string decoder as the span pass sees them.
    serde_json::from_str::<&RawValue>(input).map_err(|err| invalid(input, 0, &err))?;
    let mut writer = Writer {
        input,
        rest: input,
        base: input.as_ptr() as usize - source.as_ptr() as usize,
        rows,
    };
    writer.value(0, None)
}

struct Writer<'a, 'b> {
    input: &'a str,
    rest: &'a str,
    base: usize,
    rows: &'b mut Vec<Row>,
}

impl Writer<'_, '_> {
    fn peek(&mut self) -> u8 {
        self.rest = self.rest.trim_start_matches(json_space);
        self.rest.as_bytes().first().copied().unwrap_or_default()
    }

    fn offset(&self) -> usize {
        self.input.len() - self.rest.len()
    }

    fn string(&mut self) -> Result<Range<usize>, Problem> {
        let start = self.offset();
        let mut escaped = false;
        let mut unicode = false;
        for (i, byte) in self.rest.bytes().enumerate().skip(1) {
            if escaped {
                unicode |= byte == b'u';
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                let (token, rest) = self.rest.split_at(i + 1);
                if unicode {
                    serde_json::from_str::<String>(token)
                        .map_err(|err| invalid(self.input, start, &err))?;
                }
                self.rest = rest;
                return Ok(self.base + start..self.base + self.offset());
            }
        }
        unreachable!("RawValue accepted a complete string")
    }

    fn push(&mut self, depth: u8, key: Option<Range<usize>>, body: Body) -> Result<usize, Problem> {
        let i = self.rows.len();
        if i == MAX_ROWS {
            return Err(Problem::Rows);
        }
        self.rows.push(Row {
            depth,
            key,
            body,
            comma: false,
            end: None,
            size: None,
        });
        Ok(i)
    }

    fn value(&mut self, depth: u8, key: Option<Range<usize>>) -> Result<(), Problem> {
        let first = self.peek();
        let last = match first {
            b'{' | b'[' => self.container(depth, key, first)?,
            _ => {
                let span = if first == b'"' {
                    self.string()?
                } else {
                    let len = self
                        .rest
                        .find(|c| json_space(c) || matches!(c, ',' | ']' | '}'))
                        .unwrap_or(self.rest.len());
                    let start = self.base + self.offset();
                    self.rest = &self.rest[len..];
                    start..start + len
                };
                self.push(depth, key, Body::Token(span))?
            }
        };
        // Leave the separating comma to the containing loop.
        self.rows[last].comma = self.peek() == b',';
        Ok(())
    }

    fn container(
        &mut self,
        depth: u8,
        key: Option<Range<usize>>,
        open: u8,
    ) -> Result<usize, Problem> {
        if depth == MAX_DEPTH {
            return Err(Problem::Depth);
        }
        let (close, opening, closing, empty) = if open == b'{' {
            (b'}', "{", "}", "{}")
        } else {
            (b']', "[", "]", "[]")
        };
        self.rest = &self.rest[1..];
        if self.peek() == close {
            self.rest = &self.rest[1..];
            return self.push(depth, key, Body::Fixed(empty));
        }
        let start = self.push(depth, key, Body::Fixed(opening))?;
        loop {
            let key = if open == b'{' {
                let key = self.string()?;
                let colon = self.peek();
                debug_assert_eq!(colon, b':');
                self.rest = &self.rest[1..];
                Some(key)
            } else {
                None
            };
            self.value(depth + 1, key)?;
            let next = self.peek();
            self.rest = &self.rest[1..];
            if next == close {
                break;
            }
            debug_assert_eq!(next, b',');
            self.peek();
        }
        let last = self.push(depth, None, Body::Fixed(closing))?;
        self.rows[start].end = Some(last + 1);
        Ok(last)
    }
}
