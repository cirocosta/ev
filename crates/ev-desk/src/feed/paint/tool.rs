//! A tool call: one line, and a subagent's child row.
//!
//! The line reads left to right: the fold chevron (when the call has
//! detail), a mark of how it stands, the verb in muted ink, the hint
//! (the command, path or query) in faint monospace cut to fit with an
//! ellipsis, the reason of a failure in the failure color, and at the
//! right the duration and counts. A click anywhere on the line toggles
//! its detail.

use std::borrow::Cow;

use ev_draw::geom::Rect;
use ev_live::row::{ChildRef, ProcessStatus, ToolLine, ToolState, github_tool};
use ev_ui::slot;

use super::{Canvas, LABEL, LEVEL, LINE, fmt, tint};
use crate::feed::hit::Hit;
use crate::feed::model::FeedRow;
use crate::icons::Icon;
use crate::theme::slots;

/// A call's or a group's row height: one line; the gap above it is
/// [`super::gap_above`]'s.
pub fn height(_row: &FeedRow) -> f32 {
    LINE
}

/// Between the groups at the right of a line (`ml_3`).
const GAP: f32 = 12.0;

/// The icon of a tool, by name.
fn icon_of(name: &str) -> Icon {
    if let Some(tool) = github_tool(name) {
        return Icon::Github(tool.glyph);
    }
    match name {
        "shell" | "experiment" => Icon::Terminal,
        "codemode" => Icon::Braces,
        "read_file" => Icon::FileText,
        "write_file" | "edit_file" => Icon::FilePen,
        "glob_files" => Icon::Folder,
        "grep_files" | "mcp_search" => Icon::Search,
        "subagent" => Icon::Users,
        "machines" => Icon::Server,
        "skill" => Icon::Bookmark,
        "browser" => Icon::Globe,
        other if other == "mcp_select_tool" || other.starts_with("mcp__") => Icon::Plug,
        _ => Icon::Wrench,
    }
}

/// The gutter always identifies the tool; the right-hand label says its state.
pub fn mark(name: &str, state: ToolState) -> (Icon, u8) {
    let ink = match state {
        ToolState::Running => slot::TEXT_DIM,
        ToolState::Failed | ToolState::Interrupted => slots::FAILED,
        ToolState::Background | ToolState::Done | ToolState::Skipped => slots::FAINT,
    };
    (icon_of(name), ink)
}

fn state_word(state: ToolState) -> &'static str {
    match state {
        ToolState::Running => "Running",
        ToolState::Failed => "Failed",
        ToolState::Interrupted => "Interrupted",
        ToolState::Skipped => "Skipped",
        _ => "",
    }
}

fn call_status(line: &ToolLine) -> &str {
    let reason = line
        .reason
        .as_deref()
        .filter(|reason| !reason.trim().is_empty());
    match line.state {
        ToolState::Running => "Running",
        state => reason.unwrap_or(state_word(state)),
    }
}

/// What sits at the right of a line, from the right edge in: the status
/// words, the time, then the lines added and removed. Returns the left
/// edge of what it wrote. A part that is empty leaves no gap.
pub fn right_side(
    c: &mut Canvas,
    (status, tone): (&str, u8),
    timing: &str,
    (added, removed): (u64, u64),
    (right, y): (f32, f32),
) -> f32 {
    let st = c.st;
    let mut edge = right;
    if !status.is_empty() {
        edge -= c.label_right(status, tint(st.small, tone), edge, y) + GAP;
    }
    if !timing.is_empty() {
        edge -= c.label_right(timing, st.faint, edge, y) + 8.0;
    }
    if added > 0 || removed > 0 {
        // "+2 -11": one text each, 4 apart; a zero is not written
        let (plus, minus) = fmt::counts(added, removed);
        if !minus.is_empty() {
            edge -= c.label_right(&minus, tint(st.faint, slots::FAILED), edge, y) + 4.0;
        }
        if !plus.is_empty() {
            edge -= c.label_right(&plus, tint(st.faint, slots::RUNNING), edge, y) + GAP;
        }
    }
    edge
}

/// One tool call.
pub fn tool(c: &mut Canvas, line: &ToolLine) -> f32 {
    let st = c.st;
    let (x, right) = (c.left, c.right());
    let (top, bottom) = (0.0, 0.0);
    let text = top + (LINE - LABEL) / 2.0;
    // one glyph in the gutter: the kind icon; whether the call is open
    // shows by its output below it
    let (icon, ink) = mark(&line.name, line.state);
    c.gutter_kind(icon, ink, x, (top, LINE));
    // the icons hang in the gutter; the text starts one level in
    let at = x + LEVEL;

    // the words at the right: how it ended, the time, the lines changed
    let mut timing = Vec::with_capacity(2);
    timing.extend(line.duration_ms.and_then(fmt::notable));
    if let Some((total, failed)) = line.tests {
        timing.push(if failed > 0 {
            format!(
                "{} \u{b7} {failed} failed",
                fmt::count(total, "test", "tests")
            )
        } else {
            fmt::count(total, "test", "tests")
        });
    }
    let timing = timing.join(" \u{b7} ");
    let failed = line.state == ToolState::Failed;
    let shell = line.process_has_reports
        || line.output_warning
        || (line.process.is_some()
            && (matches!(
                line.state,
                ToolState::Failed | ToolState::Interrupted | ToolState::Skipped
            ) || matches!(
                line.process,
                Some(
                    ProcessStatus::Failed(_)
                        | ProcessStatus::Running
                        | ProcessStatus::NotReported
                        | ProcessStatus::Awaiting
                        | ProcessStatus::AwaitingApproval
                )
            )));
    // the verb in muted ink (the failure color when it failed), then the
    // hint, one space after it: a path in monospace, the rest in sans
    let verb_style = super::activity_text(&st, if failed { slots::FAILED } else { slot::TEXT });
    let space = c.width(" ", verb_style);
    let file = matches!(&*line.name, "read_file" | "write_file" | "edit_file");
    let hint_style = if file {
        super::activity_path(&st)
    } else {
        super::activity_text(&st, slot::TEXT_DIM)
    };
    // a finished file change names where it starts, as `path:line`
    let edit_line = c.row.edit_line();
    let named = match edit_line {
        Some(at) => Cow::Owned(format!("{}:{at}", line.hint)),
        None => Cow::Borrowed(&*line.hint),
    };
    let suffix = if file { None } else { count_suffix(&named) };
    let short = state_word(line.state);
    let essential = !short.is_empty();
    let status = if shell {
        Cow::Borrowed("")
    } else {
        let full = match line.process {
            Some(ProcessStatus::Completed) if !essential => Cow::Borrowed(""),
            Some(ProcessStatus::Completed) | None => Cow::Borrowed(call_status(line)),
            Some(process) => process.label(),
        };
        let available = (right - at).max(0.0);
        let share = if essential { 0.55 } else { 0.4 };
        let room = (available * share)
            .max(c.width(short, st.small))
            .min(available);
        // Some one-line diagnostics appear only here. Shorten their words
        // to fit rather than replacing them with the call's generic state.
        let fitted = match full {
            Cow::Borrowed(words) => bounded_fit(c, words, st.small, room),
            Cow::Owned(words) => {
                Cow::Owned(bounded_fit(c, &words, st.small, available).into_owned())
            }
        };
        if line.state == ToolState::Skipped && !fitted.starts_with("skipped") {
            bounded_fit(c, short, st.small, room)
        } else {
            fitted
        }
    };
    let tone = if matches!(line.state, ToolState::Failed | ToolState::Interrupted) {
        slots::FAILED
    } else {
        slot::TEXT_DIM
    };
    let status_label = if !shell {
        c.label_shape(&status, tint(st.small, tone))
    } else {
        None
    };
    let status_width = status_label
        .as_ref()
        .map_or(0.0, |label| label.width() + GAP);
    let mut edge = right;
    let verb = if shell {
        let verb_w = c.width(&line.verb, verb_style);
        let preview_w = suffix.map_or(0.0, |start| {
            space + GAP + c.width(&named[start..], hint_style)
        });
        edge = shell_status(c, line, &timing, at, (verb_w, preview_w), text);
        bounded_fit(c, &line.verb, verb_style, edge - at)
    } else if essential && status_width > 0.0 {
        bounded_fit(c, &line.verb, verb_style, right - at - status_width)
    } else {
        Cow::Borrowed(&*line.verb)
    };
    let hint_at = at + c.label(&verb, verb_style, at, text) + space;
    if !shell && (status_width > 0.0 || !timing.is_empty() || line.added > 0 || line.removed > 0) {
        // the state and preview count get room before optional metadata.
        let preview_width = suffix.map_or(0.0, |at| GAP + c.width(&named[at..], hint_style));
        let room = right - hint_at - status_width - preview_width;
        let optional = if room > 0.0 {
            let (plus, minus) = fmt::counts(line.added, line.removed);
            [
                (c.label_shape(&timing, st.faint), 8.0),
                (c.label_shape(&minus, tint(st.faint, slots::FAILED)), 4.0),
                (c.label_shape(&plus, tint(st.faint, slots::RUNNING)), GAP),
            ]
        } else {
            [(None, 8.0), (None, 4.0), (None, GAP)]
        };
        let keep_meta = optional
            .iter()
            .filter_map(|(label, gap)| label.as_ref().map(|label| label.width() + gap))
            .sum::<f32>()
            <= room;
        if (essential || keep_meta)
            && let Some(label) = status_label
        {
            edge -= c.shaped_right(label, edge, text) + GAP;
        }
        if keep_meta {
            for (label, gap) in optional {
                if let Some(label) = label {
                    edge -= c.shaped_right(label, edge, text) + gap;
                }
            }
        }
    }
    let room = (edge - hint_at - GAP).max(0.0);
    // keep the count whole, shortening the body first; if the count
    // cannot fit at all, show only the body
    let hint = match suffix {
        _ if file => {
            let line = line.path_hint_line.or(edit_line.map(u64::from));
            fit_path(c, &named, line, hint_style, room)
        }
        Some(at) if c.width(&named, hint_style) > room => {
            let (body, count) = named.split_at(at);
            let count_w = c.width(count, hint_style);
            if count_w > room {
                bounded_fit(c, body, hint_style, room)
            } else {
                let body = bounded_fit(c, body, hint_style, room - count_w);
                let combined = format!("{body}{count}");
                if c.width(&combined, hint_style) <= room {
                    Cow::Owned(combined)
                } else {
                    Cow::Borrowed(count)
                }
            }
        }
        _ if shell => bounded_fit(c, &named, hint_style, room),
        _ => c.fit(&named, hint_style, room),
    };
    if let Some(targets) = &line.agent_targets {
        agent_labels(c, line, targets, hint_style, hint_at, text, room);
    } else {
        let used = c.label(&hint, hint_style, hint_at, text);
        if line.file_target.is_some() && used > 0.0 {
            c.secondary_hit(
                Rect::new(hint_at, text, used.min(room), LABEL),
                crate::feed::hit::FILE_MENU,
            );
        }
    }
    if c.row.foldable() {
        let rect = Rect::new(x - 6.0, top - 2.0, c.w + 12.0, LINE + 4.0);
        c.hit(rect, Hit::Fold);
    }
    top + LINE + bottom
}

fn agent_labels(
    c: &mut Canvas,
    line: &ToolLine,
    targets: &ev_live::row::model::AgentTargets,
    style: ev_draw::text::TextStyle,
    mut x: f32,
    y: f32,
    room: f32,
) {
    use crate::feed::hit::SESSION_MENU;

    if !targets.schedule {
        wait_labels(c, targets, style, x, y, room);
        return;
    }
    let right = x + room;
    let Some(entry) = targets.entries.first() else {
        return;
    };
    if let Some(child) = &entry.route {
        let name = ev_live::row::label_atom(super::super::model::agent_name(
            c.row.agent_names.as_deref(),
            &targets.parent,
            child,
        ));
        let label = bounded_fit(c, &name, style, room * 0.55);
        let used = c.label(&label, style, x, y);
        if used > 0.0 {
            c.secondary_hit(Rect::new(x, y, used, LABEL), SESSION_MENU + 1);
            x += used;
            let divider = " · ";
            if x + c.width(divider, style) < right {
                x += c.label(divider, style, x, y);
            }
        }
    }
    let task = bounded_fit(c, &line.hint, style, right - x);
    let used = c.label(&task, style, x, y);
    if used > 0.0 {
        c.secondary_hit(Rect::new(x, y, used, LABEL), SESSION_MENU);
    }
}

fn wait_labels(
    c: &mut Canvas,
    targets: &ev_live::row::model::AgentTargets,
    style: ev_draw::text::TextStyle,
    mut x: f32,
    y: f32,
    room: f32,
) {
    use crate::feed::hit::SESSION_MENU;

    const DIVIDER: &str = ", ";
    let gap = c.width(DIVIDER, style);
    let entries = &targets.entries;
    let prefix_width = |count: usize| {
        entries[..count]
            .iter()
            .enumerate()
            .map(|(i, entry)| c.width(&entry.label, style) + if i == 0 { 0.0 } else { gap })
            .sum::<f32>()
    };
    // First budget for a compact prefix and a count of everything omitted,
    // including entries beyond Live's preview. Titles may use only spare room.
    let Some((count, marker, mut spare)) = (0..=entries.len()).rev().find_map(|count| {
        let omitted = targets.more + entries.len() - count;
        let marker = if omitted == 0 {
            String::new()
        } else if count == 0 {
            format!("+{omitted}")
        } else {
            format!(" +{omitted}")
        };
        let need = prefix_width(count) + c.width(&marker, style);
        (need <= room).then_some((count, marker, room - need))
    }) else {
        return;
    };
    for (i, entry) in entries[..count].iter().enumerate() {
        if i > 0 {
            x += c.label(DIVIDER, style, x, y);
        }
        let name = entry
            .route
            .as_ref()
            .filter(|_| count == entries.len())
            .map(|child| {
                ev_live::row::label_atom(super::super::model::agent_name(
                    c.row.agent_names.as_deref(),
                    &targets.parent,
                    child,
                ))
            });
        let compact = c.width(&entry.label, style);
        let label = name
            .as_deref()
            .map(|name| bounded_fit(c, name, style, compact + spare))
            .filter(|label| !label.is_empty())
            .unwrap_or(Cow::Borrowed(&entry.label));
        let used = c.label(&label, style, x, y);
        // A visible bound ID is a menu candidate. The menu rechecks the
        // current exact parent authority before offering or opening it.
        if used > 0.0 && entry.route.is_some() {
            c.secondary_hit(Rect::new(x, y, used, LABEL), SESSION_MENU + 1 + i as u64);
        }
        x += used;
        spare += compact - used;
    }
    c.label(&marker, style, x, y);
}

/// Keep the whole label if possible. Otherwise grow the suffix from the
/// filename toward the root, one whole parent at a time.
fn fit_path<'a>(
    c: &Canvas,
    label: &'a str,
    line: Option<u64>,
    style: ev_draw::text::TextStyle,
    room: f32,
) -> Cow<'a, str> {
    if c.width(label, style) <= room {
        return Cow::Borrowed(label);
    }
    // Only a recorded line can separate the suffix from the filename.
    let suffix = line.map(|line| format!(":{line}"));
    let path = suffix
        .as_deref()
        .and_then(|suffix| label.strip_suffix(suffix))
        .unwrap_or(label);
    let line_suffix = &label[path.len()..];
    let cuts = path.rmatch_indices('/').map(|(at, _)| at);
    let name_at = cuts.clone().next().map_or(0, |at| at + 1);
    let name = &label[name_at..];
    if c.width(name, style) <= room {
        let mut best = Cow::Borrowed(name);
        for at in cuts {
            let candidate = format!("{}{}", crate::text::ELLIPSIS, &label[at..]);
            if c.width(&candidate, style) > room {
                break;
            }
            best = Cow::Owned(candidate);
        }
        return best;
    }
    let filename = &path[name_at..];
    let line_width = c.width(line_suffix, style);
    // Keep the recorded line until it cannot fit, even if the bare
    // filename would fit. Otherwise it can reappear as the pane narrows.
    if line_suffix.is_empty() || line_width > room {
        return bounded_fit(c, filename, style, room);
    }
    let fitted = bounded_fit(c, filename, style, room - line_width);
    let candidate = format!("{fitted}{line_suffix}");
    if c.width(&candidate, style) <= room {
        Cow::Owned(candidate)
    } else {
        Cow::Borrowed(line_suffix)
    }
}

/// Reserve critical status first. Otherwise give a whole preview count
/// priority over metadata if it fits beside the verb.
fn shell_status(
    c: &mut Canvas,
    line: &ToolLine,
    timing: &str,
    at: f32,
    (verb_w, preview_w): (f32, f32),
    y: f32,
) -> f32 {
    let st = c.st;
    let critical = matches!(line.state, ToolState::Failed | ToolState::Interrupted)
        || matches!(line.process, Some(ProcessStatus::Failed(_)));
    let status = match (line.state, line.process) {
        (ToolState::Interrupted, _) => Cow::Borrowed("Interrupted"),
        (_, Some(p @ ProcessStatus::Failed(_))) => p.label(),
        (ToolState::Failed, _) => Cow::Borrowed(call_status(line)),
        (ToolState::Skipped, _) => Cow::Borrowed(call_status(line)),
        (ToolState::Running, Some(ProcessStatus::Completed) | None) => Cow::Borrowed("Running"),
        (_, Some(ProcessStatus::Completed)) if !line.process_has_reports => Cow::Borrowed(""),
        (_, Some(p)) => p.label(),
        (_, None) => Cow::Borrowed(""),
    };
    let mut edge = c.right();
    let active_w = if (matches!(line.state, ToolState::Running | ToolState::Skipped)
        || line.process == Some(ProcessStatus::NotReported))
        && !status.is_empty()
    {
        c.width(&status, st.small) + GAP
    } else {
        0.0
    };
    let keep_preview = !critical && preview_w > 0.0 && verb_w + preview_w + active_w <= edge - at;
    let reserve = if keep_preview {
        verb_w + preview_w
    } else {
        0.0
    };
    let warning = "Check output";
    let show_warning = line.output_warning
        && c.width(warning, st.small)
            + if status.is_empty() {
                0.0
            } else {
                GAP + c.width(&status, st.small)
            }
            + reserve
            + if keep_preview { GAP } else { 0.0 }
            <= edge - at;
    if show_warning {
        edge -= c.label_right(warning, tint(st.small, slots::WAITING), edge, y) + GAP;
    }
    let status = if keep_preview {
        if c.width(&status, st.small) + GAP <= edge - at - reserve {
            status
        } else {
            Cow::Borrowed("")
        }
    } else {
        bounded_fit(c, &status, st.small, edge - at)
    };
    if !status.is_empty() {
        let tone = if critical {
            slots::FAILED
        } else {
            slot::TEXT_DIM
        };
        edge -= c.label_right(&status, tint(st.small, tone), edge, y) + GAP;
    }
    if !timing.is_empty()
        && c.width(timing, st.faint) + (verb_w + 48.0).max(reserve + 8.0) <= edge - at
    {
        edge -= c.label_right(timing, st.faint, edge, y) + 8.0;
    }
    edge
}

pub(super) fn bounded_fit<'a>(
    c: &Canvas,
    text: &'a str,
    style: ev_draw::text::TextStyle,
    room: f32,
) -> Cow<'a, str> {
    let fitted = c.fit(text, style, room);
    if c.width(&fitted, style) <= room {
        fitted
    } else {
        Cow::Borrowed("")
    }
}

/// Where a hint's count of what it leaves out starts: the ` · +N more`
/// or ` · +N lines` that ends a shell preview or title.
fn count_suffix(hint: &str) -> Option<usize> {
    let at = hint.rfind(" \u{b7} +")?;
    let rest = &hint[at + " \u{b7} +".len()..];
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    (digits > 0 && matches!(&rest[digits..], " more" | " lines")).then_some(at)
}

/// A subagent's child session: its task, its status, and an "Open"
/// button that opens the session in a tab.
pub fn child(c: &mut Canvas, child: &ChildRef) -> f32 {
    let st = c.st;
    let (x, right) = (c.left, c.right());
    let (top, bottom) = (0.0, 0.0);
    let y = top + (LINE - LABEL) / 2.0;
    let (glyph, color) = match &*child.status {
        "running" => (Icon::Loader, slot::TEXT_DIM),
        "done" | "completed" => (Icon::Check, slots::FAINT),
        "failed" | "error" => (Icon::X, slots::FAILED),
        "interrupted" | "cancelled" => (Icon::Square, slots::WAITING),
        _ => (Icon::Circle, slots::FAINT),
    };
    c.gutter_kind(glyph, color, x, (top, LINE));
    let pill_w = c.width("Open", st.small) + 20.0;
    let pill = Rect::new(right - pill_w, top, pill_w, LINE);
    c.framed(pill, slot::SURFACE, slot::BORDER, 6.0);
    c.label("Open", tint(st.small, slots::LINK), pill.x + 10.0, y);
    c.hit(pill, Hit::OpenChild);
    let mut at = x + LEVEL;
    let status = if child.machine.is_empty() {
        child.status.to_string()
    } else {
        format!("{} \u{b7} {}", child.status, child.machine)
    };
    let status_w = c.width(&status, st.small);
    let room = (pill.x - at - status_w - 24.0).max(40.0);
    let ui = super::activity_text(&st, slot::TEXT_DIM);
    let task = c.fit(&child.task, ui, room);
    let used = c.label(&task, ui, at, y);
    // a child with no task starts its status on the text edge
    if used > 0.0 {
        at += used + 12.0;
    }
    c.label(&status, st.small, at, y);
    top + LINE + bottom
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_live::row::GithubGlyph;

    #[test]
    fn a_call_keeps_its_kind_when_its_state_changes() {
        for (tool, icon) in [
            ("shell", Icon::Terminal),
            ("grep_files", Icon::Search),
            ("session_self", Icon::Wrench),
            (
                "mcp__ev_github__get_pull_request",
                Icon::Github(GithubGlyph::Pull),
            ),
            ("mcp__ev_github__get_body", Icon::Github(GithubGlyph::Body)),
            (
                "mcp__ev_github__get_checks",
                Icon::Github(GithubGlyph::Checks),
            ),
            (
                "mcp__ev_github__get_job_log",
                Icon::Github(GithubGlyph::Log),
            ),
            (
                "mcp__ev_github__create_pull_request",
                Icon::Github(GithubGlyph::OpenPull),
            ),
            (
                "mcp__ev_github__merge_pull_request",
                Icon::Github(GithubGlyph::Merge),
            ),
            ("mcp__ev_github__future_tool", Icon::Plug),
            ("mcp__another__get_checks", Icon::Plug),
        ] {
            for (state, ink) in [
                (ToolState::Running, slot::TEXT_DIM),
                (ToolState::Done, slots::FAINT),
                (ToolState::Failed, slots::FAILED),
                (ToolState::Interrupted, slots::FAILED),
            ] {
                assert_eq!(mark(tool, state), (icon, ink));
            }
        }
    }
}
