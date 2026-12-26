use super::{MAX_OUTPUT, ReadFacts, line_count, newlines, read_text_limit};
use crate::{
    Result, Returns, ToolError, ToolResult, codemode::MAX_DATA, prepared_read::encoded_size,
};
use ev_protocol::Facts;
use serde::Serialize;
use serde_json::{Value, json};
use std::{collections::HashSet, path::Path};

// Bound per-record allocations independently of the encoded reply size.
const MAX_COLUMNS: usize = 4096;

pub(super) fn read(
    path: &Path,
    target: &Path,
    start: u64,
    count: u64,
    returns: Returns,
) -> Result<(ToolResult, Option<Value>)> {
    if start > 1 || count != 0 {
        return Err(ToolError(
            "csv_header requires the whole file: start at line 1 and omit line_count".into(),
        ));
    }
    let limit = if returns == Returns::Data {
        MAX_DATA
    } else {
        MAX_OUTPUT
    };
    let too_large = || ToolError(format!("csv_header result exceeds {limit} encoded bytes"));
    let text = read_text_limit(target, limit as u64)?;
    if text.is_empty() {
        return Err(malformed(1, "missing header"));
    }
    let total = line_count(&text) as u64;
    let facts = ReadFacts {
        path: path.display().to_string(),
        start: 1,
        end: total,
        total,
    };
    let mut data = json!({
        "format":"csv_header", "path":facts.path, "start_line":1,
        "end_line":total, "total_lines":total, "truncated":false, "rows":[],
    });
    let mut remaining = limit - encoded_size(&data, limit).map_err(|_| too_large())?;
    let (mut rest, mut end, header) = record(&text, 1)?;
    let mut names = HashSet::with_capacity(header.len());
    for name in &header {
        if name.trim().is_empty() {
            return Err(malformed(1, "blank header name"));
        }
        if !names.insert(name.as_str()) {
            return Err(malformed(1, "duplicate header name"));
        }
    }
    drop(names);

    let mut rows = Vec::new();
    while !rest.is_empty() {
        let start = end + 1;
        let (tail, last, cells) = record(rest, start)?;
        if cells.len() != header.len() {
            return Err(malformed(
                start,
                &format!("expected {} fields, found {}", header.len(), cells.len()),
            ));
        }
        // Charge escaped keys and values before cloning header names into a map.
        remaining = remaining
            .checked_sub(usize::from(!rows.is_empty()))
            .ok_or_else(too_large)?;
        let borrowed = BorrowedRow {
            start_line: start,
            end_line: last,
            value: Fields(&header, &cells),
        };
        remaining -= encoded_size(&borrowed, remaining).map_err(|_| too_large())?;
        let value: serde_json::Map<_, _> = header
            .iter()
            .cloned()
            .zip(cells.into_iter().map(Value::String))
            .collect();
        rows.push(json!({"start_line":start,"end_line":last,"value":Value::Object(value)}));
        rest = tail;
        end = last;
    }
    let count = rows.len();
    data["rows"] = Value::Array(rows);
    let (text, data) = if returns == Returns::Data {
        (
            format!(
                "[read {count} named CSV rows from {}: lines 1-{total}]",
                facts.path
            ),
            Some(data),
        )
    } else {
        (serde_json::to_string(&data)?, None)
    };
    Ok((
        ToolResult {
            text,
            facts: Some(Facts {
                read: Some(facts),
                ..Facts::default()
            }),
            ..ToolResult::default()
        },
        data,
    ))
}

#[derive(Serialize)]
struct BorrowedRow<'a> {
    start_line: u64,
    end_line: u64,
    value: Fields<'a>,
}

struct Fields<'a>(&'a [String], &'a [String]);

impl Serialize for Fields<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().zip(self.1))
    }
}

/// Decode one logical CSV record without losing its physical end line.
fn record(mut rest: &str, mut line: u64) -> Result<(&str, u64, Vec<String>)> {
    let mut cells = Vec::new();
    loop {
        if cells.len() == MAX_COLUMNS {
            return Err(malformed(line, "record exceeds 4096 columns"));
        }
        let value = if let Some(tail) = rest.strip_prefix('"') {
            rest = tail;
            let mut cell = String::new();
            loop {
                let Some((part, tail)) = rest.split_once('"') else {
                    return Err(malformed(line, "unterminated quoted field"));
                };
                line += newlines(part.as_bytes()) as u64;
                cell.push_str(part);
                if let Some(after_escape) = tail.strip_prefix('"') {
                    cell.push('"');
                    rest = after_escape;
                } else {
                    rest = tail;
                    break;
                }
            }
            cell
        } else {
            let end = memchr::memchr3(b',', b'\r', b'\n', rest.as_bytes()).unwrap_or(rest.len());
            let (part, tail) = rest.split_at(end);
            if part.contains('"') {
                return Err(malformed(line, "quote in an unquoted field"));
            }
            rest = tail;
            part.to_owned()
        };
        cells.push(value);
        if let Some(tail) = rest.strip_prefix(',') {
            rest = tail;
        } else if rest.is_empty() {
            return Ok((rest, line, cells));
        } else if let Some(tail) = rest
            .strip_prefix('\n')
            .or_else(|| rest.strip_prefix("\r\n"))
        {
            return Ok((tail, line, cells));
        } else {
            return Err(malformed(
                line,
                "expected a comma, LF, CRLF, or end of file",
            ));
        }
    }
}

fn malformed(line: u64, reason: &str) -> ToolError {
    ToolError(format!("malformed CSV at physical line {line}: {reason}"))
}
