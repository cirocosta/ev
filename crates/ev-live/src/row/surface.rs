//! The detail rows of a call that started a shell process: the exact
//! command, the process's kept output, and the folded original
//! observations. See [`super::process`] for what they are made from.

use std::borrow::Cow;
use std::sync::Arc;

use ev_protocol::{Entry, Item, ShellOutput, ShellProcess, ToolCallItem};

use super::Piece;
use super::detail::{self, ORIGINALS};
use super::hints;
use super::items::{Cx, tool_name};
use super::model::{Fold, OriginalsHead, OutputKind, RowBody, ToolLine};
use super::process::{self, Surface};
use super::tools;

/// Keep the newest originals plus one representative diagnostic, so
/// that each report rebuilds only a bounded number of rows.
const SHOWN: usize = 32;

/// The rows of the surface of `process`, started by `call`, one level
/// under the call's line. Returns the lines of the kept output.
pub fn rows(
    cx: &Cx<'_>,
    command: &str,
    process: &ShellProcess,
    surface: &Surface<'_>,
    out: &mut Vec<Piece>,
) -> u64 {
    // the expanded surface shows the exact command, whatever the line's
    // hint says of it.
    detail::output(OutputKind::Command, command, 1, out);
    let lines = detail::terminal(surface, 1, out);
    if surface.originals {
        originals(cx, process, surface, out);
    }
    lines
}

/// Each call that reported on the process, as a row of its own under a
/// folded head, with its output. A process that only its own call
/// reported on has nothing to add.
fn originals(cx: &Cx<'_>, process: &ShellProcess, surface: &Surface<'_>, out: &mut Vec<Piece>) {
    let all = &process.observations;
    let start = all.len().saturating_sub(SHOWN);
    let earlier_warning = surface.warning.filter(|&n| n < start);
    let hidden = start - usize::from(earlier_warning.is_some());
    out.push(Piece {
        key: ORIGINALS,
        depth: 1,
        fold: Fold::Closed,
        body: RowBody::Originals(OriginalsHead {
            count: u32::try_from(all.len()).unwrap_or(u32::MAX),
            hidden: u32::try_from(hidden).unwrap_or(u32::MAX),
        }),
    });
    for n in earlier_warning.into_iter().chain(start..all.len()) {
        let observation = &all[n];
        let (entry, item) = observation.at;
        let Some(Entry::Turn(turn)) = cx.transcript.entries.get(entry) else {
            continue;
        };
        let Some(Item::Tool(tool)) = turn.items.get(item) else {
            continue;
        };
        let base = ORIGINALS + ((n as u64 + 1) << 16);
        let at = out.len();
        let text = observation.output.as_ref().map_or_else(
            || Cow::Borrowed(tool.result.as_ref().map_or("", |r| r.text.as_str())),
            ShellOutput::uncached_text,
        );
        let output_warning = surface.warning == Some(n);
        let excerpt = output_warning.then(|| diagnostic_excerpt(&text)).flatten();
        let lines = detail::output_at(
            OutputKind::Result,
            excerpt.as_deref().unwrap_or(&text),
            3,
            (base + 1, base + 0xffff),
            out,
        );
        let own = surface
            .line
            .as_ref()
            .filter(|_| observation.at == process.origin);
        let hint = own.map_or_else(|| hints::shared_hint(tool, cx.cwd), Arc::clone);
        out.insert(
            at,
            Piece {
                key: base,
                depth: 2,
                fold: if lines > 0 { Fold::Closed } else { Fold::None },
                body: RowBody::Tool(call_line(tool, hint, lines, output_warning)),
            },
        );
    }
}

/// Keep a little of a diagnostic that the usual output prefix would cut.
fn diagnostic_excerpt(text: &str) -> Option<String> {
    const GAP: &str = "\n[Output gap: omitted from this preview]\n";
    let cap = text.floor_char_boundary(detail::CAP);
    if cap == text.len() {
        return None;
    }
    let line = process::diagnostic_line(text)?;
    let start = line.as_ptr().addr() - text.as_ptr().addr();
    let keyword = if line.starts_with("warning") {
        0
    } else {
        line.find(": warning:").map_or(0, |at| at + 2)
    };
    let from = line.ceil_char_boundary(keyword.saturating_sub(240));
    let to = line.floor_char_boundary(from + process::PREVIEW_BYTES);
    if start + to <= cap {
        return None;
    }
    let excerpt = &line[from..to];
    let after = if text[start + to..].trim_end_matches(['\r', '\n']).is_empty() {
        ""
    } else {
        GAP
    };
    let prefix = text.floor_char_boundary(
        (detail::CAP - GAP.len() - excerpt.len() - after.len()).min(start + from),
    );
    Some(format!("{}{GAP}{excerpt}{after}", &text[..prefix]))
}

/// The line of a call as it stands alone, for an original observation.
fn call_line(tool: &ToolCallItem, hint: Arc<str>, lines: u64, output_warning: bool) -> ToolLine {
    let (state, reason) = tools::state(&tool.call, tool.result.as_ref());
    ToolLine {
        name: tool_name(&tool.call.name),
        verb: tools::verb(&tool.call, tool.result.as_ref()),
        hint,
        // Original process observations are shell or experiment calls.
        path_hint_line: None,
        file_target: None,
        agent_targets: None,
        state,
        reason: reason.map(|r| Arc::from(r.as_str())),
        duration_ms: tools::duration_ms(tool),
        output_lines: Some(lines).filter(|n| *n > 0),
        added: 0,
        removed: 0,
        tests: None,
        process: None,
        process_has_reports: false,
        output_warning,
        recorded_edit: None,
    }
}
