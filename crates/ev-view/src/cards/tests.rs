use super::*;
use gpui::{Context, Render, TestAppContext, Window};

#[test]
fn experiment_details_keep_hypothesis_and_expected_text() {
    let call = ev_protocol::ToolCall {
        id: "e".into(),
        name: "experiment".into(),
        arguments: serde_json::json!({"command":"printf exact", "hypothesis":"all bytes\nremain", "expected":"exact output"}),
    };
    assert_eq!(
        experiment_metadata(&call).as_deref(),
        Some("Hypothesis: all bytes\nremain\nExpected: exact output")
    );
    assert_eq!(tools::shell_hint(&call), "printf exact");
}

#[test]
fn diagram_repair_labels_do_not_impersonate_messages_or_keep_fixing() {
    assert!(diagram_repair_title("requested").contains("fixing"));
    assert!(!diagram_repair_title("interrupted").contains("fixing"));
    assert!(!diagram_repair_title("resolved").contains("fixing"));
    assert!(!diagram_repair_title("future-status").contains("fixing"));
}

struct UserBubble {
    text: String,
    view: Entity<SessionView>,
}

impl Render for UserBubble {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .child(user(
                (
                    0,
                    Key {
                        call: None,
                        entry: 0,
                        item: 0,
                    },
                ),
                &self.text,
                &[],
                None,
                false,
                &self.view,
                None,
            ))
            .debug_selector(|| "user-bubble".into())
    }
}

fn user_bubble_context(cx: &mut TestAppContext, text: String) -> &mut gpui::VisualTestContext {
    use gpui::AppContext as _;

    let view = cx.update(|cx| {
        cx.new(|cx| {
            let (tx, rx) = async_channel::unbounded();
            std::mem::forget(tx);
            SessionView::with_feed(
                "test".into(),
                "session".into(),
                crate::bench_client(),
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        })
    });
    let (_, cx) = cx.add_window_view(move |_, _| UserBubble { text, view });
    cx
}

#[gpui::test]
fn user_bubble_renders_code_spans_and_copies_the_raw_prompt(cx: &mut TestAppContext) {
    let text = "Run `git ci`; **keep literal** and [link](https://example.com).";
    let parsed = crate::markdown::code_spans(text);
    assert_eq!(
        parsed.text,
        "Run git ci; **keep literal** and [link](https://example.com)."
    );
    assert_eq!(
        parsed
            .spans
            .iter()
            .map(|(range, span)| (&parsed.text[range.clone()], *span))
            .collect::<Vec<_>>(),
        [("git ci", crate::markdown::Span::Code)]
    );
    let cx = user_bubble_context(cx, text.into());
    cx.update(|window, cx| window.draw(cx).clear());
    assert!(
        cx.debug_bounds("user-bubble").is_some(),
        "the user bubble renders"
    );
    assert!(
        cx.debug_bounds("user-code").is_some(),
        "inline code in the user bubble uses code styling"
    );
    let copy = cx.debug_bounds("user-copy").expect("copy control renders");
    cx.simulate_click(copy.center(), gpui::Modifiers::default());
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some(text.into())
    );
}

struct EditLabel(f32, String, &'static str);

impl Render for EditLabel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        call_line("edit-label".into())
            .w(px(self.0))
            .debug_selector(|| "edit-header".into())
            .child(
                call_text(self.2, "Edited", self.1.clone(), theme::muted())
                    .debug_selector(|| "edit-text".into()),
            )
            .children(details(vec![
                ("+3".into(), Tone::Added),
                ("-1".into(), Tone::Removed),
            ]))
            .child(disclosure(true))
    }
}

#[gpui::test]
fn long_file_paths_keep_the_filename_and_location_visible(cx: &mut TestAppContext) {
    let path = format!(
        "/work/{}highlighting_tests.rs:37",
        "long-directory/".repeat(20)
    );
    for (width, path, name) in [
        (360., path.clone()),
        (480., path),
        (280., format!("/work/{}.rs:37", "long-basename".repeat(20))),
        (280., format!("{}.rs:37", "long-basename".repeat(20))),
        (280., "highlighting_tests.rs:37".into()),
    ]
    .into_iter()
    .flat_map(|case| ["edit_file", "write_file", "read_file"].map(|name| (case.clone(), name)))
    .map(|((width, path), name)| (width, path, name))
    {
        let (_, cx) = cx.add_window_view(|_, _| EditLabel(width, path, name));
        cx.update(|window, cx| window.draw(cx).clear());
        let header = cx.debug_bounds("edit-header").unwrap();
        let text = cx.debug_bounds("edit-text").unwrap();
        let path = cx.debug_bounds("file-path").unwrap();
        assert!(path.size.width > px(100.), "{name} {width}: {path:?}");
        assert!(path.right() <= text.right(), "the path stays in its text");
        assert!(
            text.right() < header.right(),
            "leave room for counts and disclosure"
        );
    }
}

#[test]
fn test_file_headings_shorten_paths_but_not_package_names() {
    assert_eq!(
        test_file_label("/work/project/tests/main.rs", true, "/work/project"),
        "./tests/main.rs"
    );
    assert_eq!(
        test_file_label("tests/main.rs", true, "/work/project"),
        "./tests/main.rs"
    );
    for name in ["github.com/org/project/pkg", "test-binary"] {
        assert_eq!(test_file_label(name, false, "/work/project"), name);
    }
    assert_eq!(
        test_file_label("/other/tests/main.rs", true, "/work/project"),
        "/other/tests/main.rs"
    );
}

#[test]
fn a_long_effect_folds_to_its_first_lines() {
    let short = "run make test\nin /w";
    assert_eq!(effect_shown(short, false), (short.to_string(), 0));
    let long = (1..=9)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (shown, hidden) = effect_shown(&long, false);
    assert_eq!(shown.lines().count(), EFFECT_LINES);
    assert_eq!(hidden, 9 - EFFECT_LINES);
    assert_eq!(effect_shown(&long, true), (long.clone(), 0));
    // one line more than the fold shows whole: a link for one line
    // saves nothing.
    let five = (1..=5)
        .map(|i| format!("l{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(effect_shown(&five, false).1, 0);
}
use ev_protocol::{ToolCall, ToolResult};
use serde_json::json;

fn remote(id: &str) -> ToolCallItem {
    ToolCallItem {
        time: chrono::DateTime::parse_from_rfc3339("2026-10-18T10:00:00Z").unwrap(),
        call: ToolCall {
            id: id.into(),
            name: "mcp__team__lookup".into(),
            arguments: json!({"query": "private"}),
        },
        result: None,
        child: None,
    }
}

#[test]
fn remote_group_runs_like_others_and_hides_arguments() {
    let (first, queued) = (remote("first"), remote("queued"));
    let calls = [&first, &queued];
    assert_eq!(run_status(&calls, true), Status::Running);
    assert_eq!(tools::activity_run_tally(&calls), "2 MCP calls");
    assert_eq!(tools::display_hint(&queued), "lookup on team");
    assert_eq!(tool_icon(&queued.call.name), Icon::Plug);
    assert_eq!(tool_icon("mcp_search"), Icon::Search);
}

#[test]
fn approval_identity_requires_both_call_id_and_callable_in_this_turn() {
    let tool = remote("first");
    let mut approval = Approval {
        call_id: "first".into(),
        tool: tool.call.name.clone(),
        ..Approval::default()
    };
    let mut turn = Turn {
        id: "turn".into(),
        start: tool.time,
        end: None,
        items: vec![ev_protocol::Item::Tool(tool)],
        calls: vec![],
    };
    assert_eq!(
        approval_label(&turn, &approval).as_deref(),
        Some("lookup on team")
    );
    approval.tool = "other".into();
    assert_eq!(approval_label(&turn, &approval), None);
    approval.tool = "mcp__team__lookup".into();
    approval.call_id = "other".into();
    assert_eq!(approval_label(&turn, &approval), None);
    turn.items.clear();
    assert_eq!(approval_label(&turn, &approval), None);
}

#[test]
fn approval_bar_scopes_paths_without_changing_commands_or_identity() {
    for (name, arguments) in [
        ("shell", json!({"command": "printf hello"})),
        ("read_file", json!({"path": "/tmp/readme"})),
    ] {
        let mut tool = remote("ordinary");
        tool.call.name = name.into();
        tool.call.arguments = arguments;
        let expected = tools::hint(&tool.call);
        assert_ne!(expected, "");
        let mut approval = Approval {
            call_id: tool.call.id.clone(),
            tool: name.into(),
            ..Approval::default()
        };
        let turn = Turn {
            id: "turn".into(),
            start: tool.time,
            end: None,
            items: vec![ev_protocol::Item::Tool(tool)],
            calls: vec![],
        };
        assert_eq!(approval_hint(&turn, &approval, ""), Some(expected.clone()));
        let scoped = if name == "read_file" {
            "./readme"
        } else {
            &expected
        };
        assert_eq!(
            approval_hint(&turn, &approval, "/tmp"),
            Some(scoped.to_string())
        );
        assert_eq!(approval_label(&turn, &approval), None);
        approval.tool = "wrong".into();
        assert_eq!(approval_hint(&turn, &approval, ""), None);
        approval.tool = name.into();
        approval.call_id = "wrong".into();
        assert_eq!(approval_hint(&turn, &approval, ""), None);
    }
}

#[test]
fn a_run_fails_when_its_last_shell_call_fails() {
    let shell = |code: i32| {
        let time = chrono::DateTime::parse_from_rfc3339("2026-10-18T10:00:00Z").unwrap();
        ToolCallItem {
            time,
            call: ToolCall {
                id: format!("c{code}"),
                name: "shell".into(),
                arguments: json!({"command": format!("exit {code}")}),
            },
            result: Some(ToolResult {
                seq: 0,
                time,
                text: json!({"id": "sh1", "exit_code": code}).to_string(),
                failed: false,
                interrupted: false,
                skipped: false,
                facts: None,
                run: None,
                attachments: None,
            }),
            child: None,
        }
    };
    let (fail, pass) = (shell(1), shell(0));
    assert!(matches!(run_status(&[&fail], false), Status::Failed(_)));
    assert!(matches!(
        run_status(&[&pass, &fail], false),
        Status::Failed(_)
    ));
    // a test run that fails before a fix, or a grep without a match,
    // does not fail a run that ends well.
    assert_eq!(run_status(&[&fail, &pass], false), Status::Done);
    assert_eq!(run_status(&[&fail], true), Status::Running);
}

#[test]
fn expanded_command_caps_large_unicode_text() {
    // 界 takes 3 bytes: the cap keeps 6666 of them and counts the rest.
    let command = "界".repeat(EXPANDED_CHARS);
    let text = command_text(&command);
    let (kept, rest) = text.split_once('\n').expect("a capped command");
    assert_eq!(kept, format!("$ {}", "界".repeat(6666)));
    assert_eq!(
        rest,
        format!("... {} more characters", EXPANDED_CHARS - 6666)
    );
    assert_eq!(command_text("  echo ok\n"), "$ echo ok");
}
