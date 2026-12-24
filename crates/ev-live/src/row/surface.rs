//! The detail rows of a call that started a shell process: the exact
//! command, the process's kept output, and the folded original
//! observations. See [`super::process`] for what they are made from.

use std::sync::Arc;

use ev_protocol::{Entry, Item, ShellOutput, ShellProcess, ToolCallItem};

use super::Piece;
use super::detail::{self, ORIGINALS};
use super::hints;
use super::items::{Cx, tool_name};
use super::model::{Fold, OriginalsHead, OutputKind, RowBody, ToolLine};
use super::process::Surface;
use super::tools;

/// The original observations that get rows: the newest, since a process
/// polled a hundred times would otherwise rebuild every one of them each
/// time a report arrives.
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
        originals(cx, process, surface.line.as_ref(), out);
    }
    lines
}

/// Each call that reported on the process, as a row of its own under a
/// folded head, with its output. A process that only its own call
/// reported on has nothing to add. `line` is that of the process's call.
fn originals(cx: &Cx<'_>, process: &ShellProcess, line: Option<&Arc<str>>, out: &mut Vec<Piece>) {
    let all = &process.observations;
    let hidden = all.len().saturating_sub(SHOWN);
    out.push(Piece {
        key: ORIGINALS,
        depth: 1,
        fold: Fold::Closed,
        body: RowBody::Originals(OriginalsHead {
            count: u32::try_from(all.len()).unwrap_or(u32::MAX),
            hidden: u32::try_from(hidden).unwrap_or(u32::MAX),
        }),
    });
    for (n, observation) in all[hidden..].iter().enumerate() {
        let (entry, item) = observation.at;
        let Some(Entry::Turn(turn)) = cx.transcript.entries.get(entry) else {
            continue;
        };
        let Some(Item::Tool(tool)) = turn.items.get(item) else {
            continue;
        };
        let base = ORIGINALS + (((n + hidden) as u64 + 1) << 16);
        let at = out.len();
        let text = observation
            .output
            .as_ref()
            .map(ShellOutput::text)
            .or_else(|| tool.result.as_ref().map(|r| r.text.as_str()))
            .unwrap_or_default();
        let lines = detail::output_at(OutputKind::Result, text, 3, (base + 1, base + 0xffff), out);
        let own = line.filter(|_| observation.at == process.origin);
        let hint = own.map_or_else(|| hints::shared_hint(tool, cx.cwd), Arc::clone);
        out.insert(
            at,
            Piece {
                key: base,
                depth: 2,
                fold: if lines > 0 { Fold::Closed } else { Fold::None },
                body: RowBody::Tool(call_line(tool, hint, lines)),
            },
        );
    }
}

/// The line of a call as it stands alone, for an original observation.
fn call_line(tool: &ToolCallItem, hint: Arc<str>, lines: u64) -> ToolLine {
    let (state, reason) = tools::state(&tool.call, tool.result.as_ref());
    ToolLine {
        name: tool_name(&tool.call.name),
        verb: tools::verb(&tool.call, tool.result.as_ref()),
        hint,
        state,
        reason: reason.map(|r| Arc::from(r.as_str())),
        duration_ms: tools::duration_ms(tool),
        output_lines: Some(lines).filter(|n| *n > 0),
        added: 0,
        removed: 0,
        tests: None,
        process: None,
    }
}
