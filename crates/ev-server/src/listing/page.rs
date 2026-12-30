//! Pages over one immutable listing. Use the same content generation as
//! the full response so an unchanged cache refresh keeps cursors valid.
use super::{App, Hint, Projection, ServerError, Time, current, parse_filters};
use ev_protocol::session_labels::Label;
use ev_protocol::{DEFAULT_SESSION_PAGE_SIZE, MAX_SESSION_PAGE_SIZE};
use sha2::{Digest as _, Sha256};
use std::cmp::Reverse;
use std::collections::HashMap;

struct Cursor {
    generation: u64,
    index: usize,
}

pub(super) const MAX_PAGE_BYTES: usize = 2 << 20;
// leaves room for the response envelope and a continuation cursor.
pub(super) const PAGE_OVERHEAD: usize = 128;

enum LabelFilter {
    Unlabeled,
    Pair(Label),
}

pub(crate) struct PageQuery {
    hint: Hint,
    label: Option<LabelFilter>,
    limit: usize,
    cursor: Option<Cursor>,
}

impl PageQuery {
    pub(crate) fn parse(query: &HashMap<String, String>) -> Result<Self, ServerError> {
        if query
            .keys()
            .any(|key| !["status", "top_level", "label", "limit", "cursor"].contains(&key.as_str()))
        {
            return Err(ServerError::invalid("unknown session page parameter"));
        }
        let (statuses, top_level) = parse_filters(
            query.get("status").map(String::as_str),
            query.get("top_level").map(String::as_str),
        )
        .ok_or_else(|| ServerError::invalid("invalid session page filter"))?;
        let limit = match query.get("limit") {
            None => DEFAULT_SESSION_PAGE_SIZE,
            Some(value) if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) => value
                .parse()
                .map_err(|_| ServerError::invalid("invalid limit"))?,
            _ => return Err(ServerError::invalid("invalid limit")),
        };
        if !(1..=MAX_SESSION_PAGE_SIZE).contains(&limit) {
            return Err(ServerError::invalid(format!(
                "limit must be 1..{MAX_SESSION_PAGE_SIZE}"
            )));
        }
        let label = match query.get("label").map(String::as_str) {
            None => None,
            Some("unlabeled") => Some(LabelFilter::Unlabeled),
            Some(pair) => Some(LabelFilter::Pair(
                Label::parse(pair).map_err(ServerError::invalid)?,
            )),
        };
        let mut page = Self {
            hint: Hint {
                statuses,
                top_level,
                last: None,
            },
            label,
            limit,
            cursor: None,
        };
        if let Some(cursor) = query.get("cursor") {
            page.cursor = Some(page.decode_cursor(cursor)?);
        }
        Ok(page)
    }

    fn encode_cursor(&self, generation: u64, index: usize) -> String {
        // cursors are embedded in JSON and have a fixed byte budget. bind the
        // full filter without including arbitrary text from the label value.
        let label = match &self.label {
            None => String::new(),
            Some(LabelFilter::Unlabeled) => ".unlabeled".to_owned(),
            Some(LabelFilter::Pair(pair)) => {
                let hash = format!("{:x}", Sha256::digest(pair.to_string()));
                format!(".{}", &hash[..32])
            }
        };
        format!(
            "{generation:016x}.{}.{}.{}{label}.{index}",
            self.hint.statuses,
            u8::from(self.hint.top_level),
            self.limit
        )
    }

    fn matches_labels(&self, summary: &serde_json::Value) -> bool {
        let Some(filter) = &self.label else {
            return true;
        };
        let labels = summary["labels"]
            .as_array()
            .map_or([].as_slice(), Vec::as_slice);
        match filter {
            LabelFilter::Unlabeled => labels.is_empty(),
            LabelFilter::Pair(pair) => labels
                .iter()
                .any(|label| label["key"] == pair.key && label["value"] == pair.value),
        }
    }

    fn decode_cursor(&self, token: &str) -> Result<Cursor, ServerError> {
        let invalid = || ServerError::invalid("invalid session page cursor");
        let (version, rest) = token.split_once('.').ok_or_else(invalid)?;
        let (_, offset) = rest.rsplit_once('.').ok_or_else(invalid)?;
        let generation = u64::from_str_radix(version, 16).map_err(|_| invalid())?;
        let index: usize = offset.parse().map_err(|_| invalid())?;
        if index == 0 || self.encode_cursor(generation, index) != token {
            return Err(invalid());
        }
        Ok(Cursor { generation, index })
    }
}

pub(crate) fn page(
    app: &App,
    query: &PageQuery,
    turn: tokio::sync::OwnedMutexGuard<()>,
) -> Result<Vec<u8>, ServerError> {
    let kept = current(app)?;
    let listed = kept.listed.as_ref().expect("a current listing");
    let body = listed.body.clone();
    let projection = listed.projection.clone();
    drop(kept);
    drop(turn);
    #[cfg(test)]
    {
        let hook = app.listing.before_scan.lock().unwrap().take();
        if let Some(hook) = hook {
            hook();
        }
    }
    let start = match &query.cursor {
        None => 0,
        Some(cursor) if cursor.generation != projection.generation => {
            return Err(ServerError::session_page_changed());
        }
        Some(cursor) if cursor.index >= projection.rows.len() => {
            return Err(ServerError::invalid("invalid session page cursor"));
        }
        Some(cursor) => cursor.index,
    };
    let order = page_order(&projection)?;
    let mut output = b"{\"sessions\":[".to_vec();
    let mut count = 0;
    let mut next = None;
    for (index, span) in order.iter().enumerate().skip(start) {
        let row = &projection.rows[span.row];
        let begin = span.start;
        let end = begin + row.len as usize;
        if !query.hint.matches(*row) || !query.matches_labels(&projection.summaries[span.row]) {
            continue;
        }
        let size = row.len as usize + usize::from(count > 0);
        if count == query.limit || output.len() + size + PAGE_OVERHEAD > MAX_PAGE_BYTES {
            if count == 0 {
                return Err(ServerError::session_page_row_too_large());
            }
            next = Some(index);
            break;
        }
        if count > 0 {
            output.push(b',');
        }
        output.extend_from_slice(&body[begin..end]);
        count += 1;
    }
    output.push(b']');
    if let Some(index) = next {
        let cursor = query.encode_cursor(projection.generation, index);
        output.extend_from_slice(format!(",\"next_cursor\":\"{cursor}\"").as_bytes());
    }
    output.extend_from_slice(b"}\n");
    debug_assert!(output.len() <= MAX_PAGE_BYTES);
    Ok(output)
}

/// An index into the same rows and encoded bytes that answer a full list.
/// Build this ordering only on a page request, outside the catalogue lock.
pub(super) struct Span {
    row: usize,
    start: usize,
}

fn page_order(projection: &Projection) -> Result<&[Span], ServerError> {
    projection
        .page_order
        .get_or_init(|| {
            let mut end = 0;
            let mut ranked = Vec::with_capacity(projection.rows.len());
            for (index, (row, summary)) in projection
                .rows
                .iter()
                .zip(&projection.summaries)
                .enumerate()
            {
                if row.len == 0 {
                    return None;
                }
                let begin = end + 1;
                end = begin + row.len as usize;
                let updated = summary["updated"].as_str()?.parse::<Time>().ok()?;
                let id = summary["id"].as_str().filter(|id| !id.is_empty())?;
                ranked.push((Reverse(updated), id, index, begin));
            }
            ranked.sort_unstable();
            Some(
                ranked
                    .into_iter()
                    .map(|(_, _, row, start)| Span { row, start })
                    .collect(),
            )
        })
        .as_ref()
        .map(Vec::as_slice)
        .ok_or_else(|| ServerError::internal("session row cannot be ordered for paging"))
}
