use super::*;
use ev_gui::{Context, Render, TestAppContext, Window};

struct Label(&'static str);
impl Render for Label {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(360.)).child(call_text(
            self.0,
            "Read",
            "src/a-long-directory/main.rs:40".into(),
            theme::muted(),
        ))
    }
}

#[ev_gui::test]
fn read_action_precedes_the_clickable_file_location(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| Label("read_file"));
    cx.update(|window, cx| window.draw(cx).clear());
    let action = cx
        .debug_bounds("activity-action")
        .expect("read has an action");
    let path = cx.debug_bounds("file-path").unwrap();
    assert!(action.size.width > px(0.));
    assert!(action.right() <= path.left());
}

struct NarrowAction {
    view: Entity<SessionView>,
    width: f32,
    name: &'static str,
    args: serde_json::Value,
    skipped: bool,
}
impl Render for NarrowAction {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let time = chrono::Utc::now().fixed_offset();
        let tool = ToolCallItem {
            time,
            call: ev_protocol::ToolCall {
                id: "narrow".into(),
                name: self.name.into(),
                arguments: self.args.clone(),
            },
            result: Some(ev_protocol::ToolResult {
                seq: 1,
                time,
                text: "failed".into(),
                failed: !self.skipped,
                interrupted: false,
                skipped: self.skipped,
                facts: None,
                run: None,
                attachments: None,
            }),
            child: (self.name == "subagent").then(|| ev_protocol::Child {
                machine: "test".into(),
                session: "a".repeat(32),
            }),
        };
        div()
            .w(px(self.width))
            .debug_selector(|| "action-row".into())
            .child(super::tool(
                0,
                Key {
                    call: None,
                    entry: 0,
                    item: 0,
                },
                &tool,
                (
                    &tools::status(&tool.call, tool.result.as_ref()),
                    &tools::body(&tool.call, tool.result.as_ref()),
                    None,
                    Shown {
                        expanded: false,
                        full: false,
                        inline: false,
                        live: None,
                    },
                ),
                ("test", "/work"),
                &self.view,
            ))
    }
}

#[ev_gui::test]
fn long_action_phrases_leave_room_for_targets_and_status_at_narrow_widths(cx: &mut TestAppContext) {
    use serde_json::json;
    for width in [280., 360.] {
        for (name, args) in [
            ("shell", json!({"action":"stop", "id":"sh42"})),
            (
                "experiment",
                json!({"command":"cargo test", "hypothesis":"test", "expected":"pass"}),
            ),
            (
                "shell",
                json!({"command":format!("ssh {} 'false'", "h".repeat(100))}),
            ),
        ] {
            for skipped in [false, true] {
                let (_, cx) = cx.add_window_view(|_, cx| NarrowAction {
                    view: cx.new(|cx| crate::session::closed_view("test", "test", cx)),
                    width,
                    name,
                    args: args.clone(),
                    skipped,
                });
                cx.update(|window, cx| window.draw(cx).clear());
                let row = cx.debug_bounds("action-row").unwrap();
                let title = cx.debug_bounds("activity-title").unwrap();
                let action = cx.debug_bounds("activity-shell-action").unwrap();
                let target = cx.debug_bounds("activity-command-preview").unwrap();
                let status = cx.debug_bounds("activity-status").unwrap();
                assert!(
                    action.left() >= title.left() && action.right() <= title.right(),
                    "{name} {width}: {action:?}, {title:?}"
                );
                assert!(
                    target.size.width > px(0.),
                    "{name} {width}: target {target:?}"
                );
                assert!(target.left() >= action.right() && target.right() <= title.right());
                if let Some(host) = cx.debug_bounds("activity-shell-host") {
                    assert!(host.right() <= title.right());
                }
                assert!(title.right() <= status.left() && status.right() <= row.right());
            }
        }
    }
}

#[ev_gui::test]
fn narrow_agent_and_program_actions_keep_links_and_status_inside_the_row(cx: &mut TestAppContext) {
    use serde_json::json;
    for width in [280., 360.] {
        for (name, args, target) in [
            (
                "subagent",
                json!({"task":"Review these changes. ".repeat(20)}),
                "activity-child-name",
            ),
            (
                "codemode",
                json!({"source":"(+ 1 2)"}),
                "program-open-source-0-0",
            ),
        ] {
            for skipped in [false, true] {
                let (_, cx) = cx.add_window_view(|_, cx| NarrowAction {
                    view: cx.new(|cx| crate::session::closed_view("test", "test", cx)),
                    width,
                    name,
                    args: args.clone(),
                    skipped,
                });
                cx.update(|window, cx| window.draw(cx).clear());
                let row = cx.debug_bounds("action-row").unwrap();
                let prefix = cx.debug_bounds("activity-action").unwrap();
                let target = cx.debug_bounds(target).unwrap();
                let status = cx.debug_bounds("activity-status").unwrap();
                assert!(
                    prefix.size.width > px(0.) && prefix.right() <= target.left(),
                    "{name} {width}"
                );
                assert!(
                    target.size.width > px(0.) && target.right() <= status.left(),
                    "{name} {width}"
                );
                assert!(
                    prefix.left() >= row.left() && status.right() <= row.right(),
                    "{name} {width} skipped={skipped}: prefix {prefix:?}, status {status:?}, row {row:?}"
                );
                if let Some(value) = cx.debug_bounds("program-inline-value") {
                    assert!(value.size.width > px(0.) && value.right() <= status.left());
                }
            }
        }
    }
}
