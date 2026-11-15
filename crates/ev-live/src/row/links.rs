//! The annotation marks of an answer, resolved onto the spans of its
//! blocks.
//!
//! A server that records annotations sends, with an answer, a mark for
//! each link it understood: a `file` mark (path and line), a `ref` mark
//! (a shell run the answer cites, with the calls that show it) and marks
//! of other `ev:` kinds. The Markdown parser keeps each link's
//! destination on its span; a mark names its link by the same
//! destination, so a span takes the target of the valid mark that
//! matches it, and a link the server did not mark or marked invalid
//! keeps none. Nothing here reads the rest of the transcript but the
//! calls a ref names.

use std::sync::Arc;

use ev_protocol::{Entry, Item, MARK_FILE, MARK_REF, Mark};

use super::RowId;
use super::derive::turn_key;
use super::items::{Cx, tool_id};
use super::model::{LinkTarget, Span, TextBlock};

/// The mark kind of a link to another session.
const SESSION: &str = "session";

/// Gives the link spans of `blocks` the targets `marks` resolve them to.
pub fn apply(cx: &Cx<'_>, marks: &[Mark], blocks: &mut [TextBlock]) {
    if marks.is_empty() {
        return;
    }
    for block in blocks {
        if !block.spans.iter().any(|span| span.link.is_some()) {
            continue;
        }
        let spans: Vec<Span> = block
            .spans
            .iter()
            .map(|span| Span {
                target: span
                    .link
                    .as_deref()
                    .and_then(|destination| resolve(cx, marks, destination))
                    .map(Arc::new),
                ..span.clone()
            })
            .collect();
        block.spans = spans.into();
    }
}

fn resolve(cx: &Cx<'_>, marks: &[Mark], destination: &str) -> Option<LinkTarget> {
    let destination = destination.trim();
    let destination = destination
        .strip_prefix('<')
        .and_then(|rest| rest.strip_suffix('>'))
        .unwrap_or(destination);
    if let Some(rest) = destination.strip_prefix("ev:") {
        let (kind, reference) = rest.split_once('/')?;
        let mark = marks.iter().find(|mark| {
            mark.is_ev()
                && mark.invalid.is_empty()
                && mark.kind == kind
                && mark.reference == reference
        })?;
        return match kind {
            MARK_REF if !mark.calls.is_empty() => Some(LinkTarget::Shell {
                id: reference.into(),
                row: mark.calls.iter().rev().find_map(|id| call_row(cx, id)),
            }),
            SESSION => Some(LinkTarget::Session {
                id: reference.into(),
            }),
            _ => None,
        };
    }
    // a file link may carry a line fragment (`x.go#L2`) the mark holds
    // apart as a number.
    let path = destination.split(['#', '?']).next()?;
    let path = path.strip_prefix("./").unwrap_or(path);
    let mark = marks.iter().find(|mark| {
        mark.kind == MARK_FILE
            && mark.invalid.is_empty()
            && !mark.path.is_empty()
            && mark.path == path
    })?;
    Some(LinkTarget::File {
        path: mark.path.as_str().into(),
        line: u32::try_from(mark.line).unwrap_or(u32::MAX),
        end_line: u32::try_from(mark.end_line).unwrap_or(u32::MAX),
    })
}

/// The row of the call `id`, searching from this turn back, since an
/// answer names recent runs.
fn call_row(cx: &Cx<'_>, id: &str) -> Option<RowId> {
    for entry in (0..=cx.entry).rev() {
        let Some(Entry::Turn(turn)) = cx.transcript.entries.get(entry) else {
            continue;
        };
        if turn
            .items
            .iter()
            .any(|item| matches!(item, Item::Tool(tool) if tool.call.id == id))
        {
            let key = if entry == cx.entry {
                cx.key
            } else {
                turn_key(&turn.id, entry)
            };
            return Some(tool_id(key, id));
        }
    }
    None
}
