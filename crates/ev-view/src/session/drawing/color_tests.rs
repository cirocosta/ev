//! painted colors of feed rows, read from the drawn row rather than from
//! the tokens a builder was given.

use super::*;
use ev_gui::{AppContext as _, Context, Hsla, Render, TestAppContext, VisualTestContext};
use ev_protocol::{ToolCall, ToolCallItem, ToolResult};
use serde_json::json;

struct Row {
    session: Entity<SessionView>,
    item: Item,
}

impl Render for Row {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.session.clone();
        div().w(px(600.)).child(session.update(cx, |view, cx| {
            view.item_card(0, Key::top(0, 0), Some(&self.item), &session, cx)
        }))
    }
}

/// A finished call to `name` whose result reads `text`.
fn call(name: &str, arguments: serde_json::Value, text: &str) -> ToolCallItem {
    ToolCallItem {
        time: chrono::Utc::now().fixed_offset(),
        call: ToolCall {
            id: format!("{name}-call"),
            name: name.into(),
            arguments,
        },
        result: Some(ToolResult {
            seq: 1,
            attachments: None,
            time: chrono::Utc::now().fixed_offset(),
            text: text.into(),
            failed: false,
            interrupted: false,
            skipped: false,
            facts: None,
            run: None,
        }),
        child: None,
    }
}

/// Draws `tool` as its feed row in both appearances and returns, per
/// appearance, the painted color of each selector.
fn painted<const N: usize>(
    cx: &mut TestAppContext,
    tool: ToolCallItem,
    open: bool,
    selectors: [&'static str; N],
) -> [(bool, [Hsla; N]); 2] {
    let session = cx.new(|cx| crate::session::closed_view("local", "owner", cx));
    if open {
        session.update(cx, |view, _| {
            view.folds.calls.insert(Key::top(0, 0));
        });
    }
    let (_, cx) = cx.add_window_view(|_, _| Row {
        session,
        item: Item::Tool(tool),
    });
    let was_dark = theme::is_dark();
    let colors = [false, true].map(|dark| {
        theme::set_dark(dark);
        cx.redraw();
        (dark, selectors.map(|selector| color(cx, selector)))
    });
    theme::set_dark(was_dark);
    colors
}

/// `token` as the appearance `dark` paints it.
fn tone(dark: bool, token: fn() -> ev_gui::Rgba) -> Hsla {
    let was_dark = theme::is_dark();
    theme::set_dark(dark);
    let color = token().into();
    theme::set_dark(was_dark);
    color
}

fn color(cx: &mut VisualTestContext, selector: &'static str) -> Hsla {
    cx.debug_text_color(selector)
        .unwrap_or_else(|| panic!("{selector} was drawn"))
}

/// One row of each family: its verb and the target after it.
#[ev_gui::test]
fn neutral_verbs_paint_muted_and_their_targets_faint(cx: &mut TestAppContext) {
    let session = "a".repeat(32);
    let rows = [
        (
            "ordinary tool",
            call("grep_files", json!({"query": "needle"}), "a.rs:1"),
            ["activity-action", "activity-target"],
        ),
        (
            "read",
            call("read_file", json!({"path": "src/lib.rs"}), "fn main() {}"),
            ["activity-action", "file-path"],
        ),
        (
            "command",
            call("shell", json!({"command": "cargo test"}), "ok"),
            ["activity-shell-action", "activity-command-preview"],
        ),
        (
            "program",
            call("codemode", json!({"source": "1 + 1"}), "2"),
            ["activity-action", "program-inline-value"],
        ),
        (
            "edit",
            call(
                "edit_file",
                json!({"path": "src/lib.rs", "old_string": "a", "new_string": "b"}),
                "edited",
            ),
            ["activity-action", "file-path"],
        ),
        (
            "delegation",
            call(
                "subagent",
                json!({"task": "review the parser", "session": session}),
                "",
            ),
            ["activity-child-action", "activity-child-task"],
        ),
        (
            "sent note",
            call(
                "session_send",
                json!({"recipients": [{"session": "b".repeat(32)}, {"session": "c".repeat(32)}],
                       "text": "hello"}),
                "delivered",
            ),
            ["activity-action", "peer-sent-header"],
        ),
    ];
    // every family reports, so one failure shows the whole rule.
    let mut wrong = Vec::new();
    for (family, tool, selectors) in rows {
        for (dark, [verb, target]) in painted(cx, tool, false, selectors) {
            if verb != tone(dark, theme::muted) {
                wrong.push(format!("{family} verb in dark={dark}: {verb:?}"));
            }
            if target != tone(dark, theme::faint) {
                wrong.push(format!("{family} target in dark={dark}: {target:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[ev_gui::test]
fn a_failed_row_keeps_its_failure_color(cx: &mut TestAppContext) {
    let mut tool = call(
        "grep_files",
        json!({"query": "needle"}),
        "permission denied",
    );
    tool.result.as_mut().expect("a result").failed = true;
    for (dark, [verb]) in painted(cx, tool, false, ["activity-action"]) {
        assert_eq!(
            verb,
            tone(dark, theme::danger),
            "failed verb in dark={dark}"
        );
    }
}

#[ev_gui::test]
fn an_expanded_body_keeps_its_reading_color(cx: &mut TestAppContext) {
    let tool = call("shell", json!({"command": "cargo test"}), "ok");
    for (dark, [command, output]) in painted(cx, tool, true, ["output-command", "output-output"]) {
        assert_eq!(command, tone(dark, theme::text), "command in dark={dark}");
        assert_eq!(output, tone(dark, theme::muted), "output in dark={dark}");
    }
}

struct Header {
    session: Entity<SessionView>,
    calls: Vec<ToolCallItem>,
}

impl Render for Header {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let calls = self.calls.iter().collect::<Vec<_>>();
        div().w(px(600.)).child(cards::activity(
            0,
            Key::top(0, 0),
            &calls,
            None,
            "",
            true,
            (false, 0),
            0,
            &crate::session::ToolCache::default(),
            &self.session,
        ))
    }
}

/// The group header is the reference the row tones follow.
#[ev_gui::test]
fn the_activity_header_keeps_its_colors(cx: &mut TestAppContext) {
    let session = cx.new(|cx| crate::session::closed_view("local", "owner", cx));
    let calls = vec![
        call("shell", json!({"command": "cargo test"}), "ok"),
        call("grep_files", json!({"query": "needle"}), "a.rs:1"),
    ];
    let (_, cx) = cx.add_window_view(|_, _| Header { session, calls });
    let was_dark = theme::is_dark();
    for dark in [false, true] {
        theme::set_dark(dark);
        cx.redraw();
        assert_eq!(
            color(cx, "activity-title"),
            tone(dark, theme::muted),
            "title in dark={dark}"
        );
        assert_eq!(
            color(cx, "activity-tally"),
            tone(dark, theme::faint),
            "breakdown in dark={dark}"
        );
    }
    theme::set_dark(was_dark);
}
