//! Rendered activity-gutter regressions; registered as a child of drawing.

use super::*;
use ev_protocol::{Event, Transcript};
use gpui::{AppContext as _, Context, Render, TestAppContext};

struct ReadabilityRows {
    session: Entity<SessionView>,
    only: Option<Row>,
}

impl Render for ReadabilityRows {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.session.update(cx, |session, cx| {
            div().w_full().flex().flex_col().children(
                session
                    .rows
                    .iter()
                    .enumerate()
                    .filter(|(_, (row, _))| self.only.is_none_or(|only| only == *row))
                    .map(|(ix, _)| {
                        div()
                            .flex_none()
                            .debug_selector(move || format!("readability-row-{ix}"))
                            .when(self.only.is_some(), |row| {
                                row.debug_selector(|| "readability-selected-row".into())
                            })
                            .child(session.render_row(ix, &self.session, cx))
                    }),
            )
        })
    }
}

fn session(events: &[Event], cx: &mut TestAppContext) -> Entity<SessionView> {
    cx.new(|cx| {
        let (_, rx) = async_channel::unbounded();
        let mut session = SessionView::with_feed(
            "test".into(),
            "test".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        );
        session.transcript = Transcript::from_events(events);
        session.folds.open.extend(session.turn_entries());
        session.relayout(true);
        session
    })
}

fn fixture(name: &str) -> Vec<Event> {
    let path = format!(
        "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[gpui::test]
fn delegated_name_navigation_and_chevron_have_independent_actions(cx: &mut TestAppContext) {
    let session = session(&super::super::fixture::diff_session(1, 1), cx);
    session.update(cx, |v, _| {
        let Entry::Turn(turn) = &mut v.transcript.entries[0] else {
            panic!("turn")
        };
        let Item::Tool(tool) = &mut turn.items[1] else {
            panic!("tool")
        };
        tool.call.name = "subagent".into();
        tool.call.arguments = serde_json::json!({"task":"Review changes"});
        tool.child = Some(ev_protocol::Child {
            machine: "test".into(),
            session: "child".into(),
        });
        v.children
            .insert((0, 1), Child::new("test".into(), "child".into()));
        v.relayout(true);
    });
    let (_, cx) = cx.add_window_view(|_, _| ReadabilityRows {
        session: session.clone(),
        only: Some(Row::Item(0, 1)),
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let name = cx.debug_bounds("activity-child-name").unwrap();
    cx.simulate_click(name.center(), gpui::Modifiers::default());
    assert!(
        !session.read_with(cx, |v, _| v.folds.calls.contains(&Key::top(0, 1))),
        "name does not expand inline"
    );
    let row = cx.debug_bounds("activity-tool-0-1").unwrap();
    cx.simulate_click(
        gpui::point(row.left() + px(6.), row.center().y),
        gpui::Modifiers::default(),
    );
    assert!(
        session.read_with(cx, |v, _| v.folds.calls.contains(&Key::top(0, 1))),
        "chevron expands inline"
    );
}

#[gpui::test]
fn activity_click_preserves_the_reading_edge_without_nested_run(cx: &mut TestAppContext) {
    let session = session(&super::super::fixture::diff_session(4, 1), cx);
    session.update(cx, |v, _| {
        v.folds.activities.insert(Key::top(0, 1));
        v.relayout(true);
    });
    let (host, cx) = cx.add_window_view(|_, _| ReadabilityRows {
        session: session.clone(),
        only: Some(Row::Item(0, 0)),
    });
    cx.simulate_resize(gpui::size(px(1000.), px(900.)));
    cx.update(|window, cx| window.draw(cx).clear());
    let column = cx.debug_bounds("transcript-column").unwrap();
    host.update(cx, |host, cx| {
        host.only = Some(Row::Activity(0, 1));
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let gutter = cx
        .debug_bounds("activity-gutter")
        .expect("collapsed run rail");
    let disclosure = cx.debug_bounds("activity-disclosure").unwrap();
    assert_eq!(gutter.left(), column.left());
    assert_eq!(gutter.right(), column.right());
    assert_eq!(disclosure.left() - gutter.left(), px(20.));
    assert!(disclosure.size.height > px(0.));

    cx.simulate_click(disclosure.center(), gpui::Modifiers::default());
    session.read_with(cx, |session, _| {
        assert!(!session.folds.activities.contains(&Key::top(0, 1)));
        assert!(
            !session
                .rows
                .iter()
                .any(|(row, _)| matches!(row, Row::Run(..)))
        );
        assert!(
            session
                .rows
                .iter()
                .any(|(row, _)| *row == Row::Nested(0, 1))
        );
    });
    host.update(cx, |host, cx| {
        host.only = Some(Row::Nested(0, 1));
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let expanded = cx
        .debug_bounds("activity-gutter")
        .expect("expanded call rail");
    let header = cx.debug_bounds("activity-tool-0-1").unwrap();
    assert_eq!(expanded.left(), gutter.left());
    assert_eq!(expanded.right(), gutter.right());
    let disclosure = cx.debug_bounds("activity-disclosure").unwrap();
    assert_eq!(disclosure.left() - expanded.left(), px(40.));
    // the file rail's hover target extends four pixels past its content.
    assert_eq!(header.right(), expanded.right() + px(4.));
}

#[gpui::test]
fn diff_and_test_continuations_keep_the_rail_without_row_gaps(cx: &mut TestAppContext) {
    for events in [
        super::super::fixture::diff_session(1, 1),
        super::super::fixture::diff_session(4, 1),
        fixture("tests"),
        crate::terminal_demo::activity::headers(true, true),
    ] {
        let session = session(&events, cx);
        session.update(cx, |session, _| {
            session.folds.runs.insert(Key::top(0, 1));
            session.relayout(true);
        });
        let rows = session.read_with(cx, |session, _| {
            session
                .rows
                .iter()
                .enumerate()
                .filter(|(_, (row, _))| matches!(row, Row::Diff(_) | Row::Test(_)))
                .map(|(ix, (row, _))| (ix, *row))
                .collect::<Vec<_>>()
        });
        assert!(rows.len() > 1, "fixture must exercise continuation rows");
        let (host, cx) = cx.add_window_view(|_, _| ReadabilityRows {
            session: session.clone(),
            only: None,
        });
        cx.simulate_resize(gpui::size(px(1000.), px(1800.)));
        cx.update(|window, cx| window.draw(cx).clear());
        let column = cx
            .debug_bounds("transcript-column")
            .or_else(|| cx.debug_bounds("activity-gutter"))
            .unwrap();
        let mut edge = None;
        for (_, row) in rows {
            host.update(cx, |host, cx| {
                host.only = Some(row);
                cx.notify();
            });
            cx.update(|window, cx| window.draw(cx).clear());
            let outer = cx.debug_bounds("readability-selected-row").unwrap();
            let gutter = cx
                .debug_bounds("activity-gutter")
                .expect("continuation rail");
            assert_eq!(gutter.top(), outer.top(), "{row:?}");
            assert_eq!(gutter.bottom(), outer.bottom(), "{row:?}");
            let (selector, nested, inset) = match row {
                Row::Diff(row) => (
                    "diff-frame",
                    row.nested,
                    cards::DISCLOSURE_WIDTH + cards::MARK_WIDTH,
                ),
                Row::Test(row) => (
                    "test-content",
                    row.nested,
                    cards::DISCLOSURE_WIDTH + cards::MARK_CENTER,
                ),
                _ => unreachable!(),
            };
            let owner_nested = session.read_with(cx, |v, _| {
                let key = super::super::rows::activity_key(row).unwrap();
                v.rows
                    .iter()
                    .any(|r| r.0 == Row::Nested(key.entry, key.item))
            });
            assert_eq!(
                nested, owner_nested,
                "continuations follow their owner: {row:?}"
            );
            let content = cx.debug_bounds(selector).unwrap();
            if let Row::Diff(row) = row {
                assert_eq!(
                    content.top() - gutter.top(),
                    px(if row.edge.first { 4. } else { 0. }),
                    "first diff edge: {row:?}"
                );
            }
            assert_eq!(
                content.left() - gutter.left(),
                px(20. + if nested { 20. } else { 0. } + inset)
            );
            assert_eq!(content.right(), gutter.right());
            assert!(gutter.size.height > px(0.), "{row:?}");
            let current = (gutter.left(), gutter.right());
            assert_eq!(current, (column.left(), column.right()), "{row:?}");
            if let Some(edge) = edge {
                assert_eq!(current, edge, "continuations must not drift: {row:?}");
            }
            edge = Some(current);
            session.read_with(cx, |session, _| {
                assert_eq!(session.spacing(row, Some(row)), 0., "{row:?}");
            });
        }
    }
}

#[gpui::test]
fn pending_forms_stay_on_the_prose_edge_until_the_answer_arrives(cx: &mut TestAppContext) {
    for (name, pending_len) in [("approval", 6), ("question", 6)] {
        let events = fixture(name);
        let session = session(&events[..pending_len], cx);
        let row = session.read_with(cx, |session, _| {
            session
                .rows
                .iter()
                .find_map(|(row, _)| {
                    let Row::Item(entry, item) = *row else {
                        return None;
                    };
                    let Entry::Turn(turn) = &session.transcript.entries[entry] else {
                        return None;
                    };
                    matches!(
                        turn.items[item],
                        Item::Approval { .. } | Item::Question { .. }
                    )
                    .then_some(*row)
                })
                .expect("pending form row")
        });
        let (host, cx) = cx.add_window_view(|_, _| ReadabilityRows {
            session: session.clone(),
            only: Some(row),
        });
        cx.simulate_resize(gpui::size(px(1000.), px(900.)));
        cx.update(|window, cx| window.draw(cx).clear());
        let column = cx.debug_bounds("transcript-column").unwrap();
        assert!(column.size.height > px(0.));
        assert!(
            cx.debug_bounds("activity-gutter").is_none(),
            "pending {name}"
        );
        session.read_with(cx, |session, _| assert!(!session.activity_row(row)));

        session.update(cx, |session, _| {
            session.transcript = Transcript::from_events(&events[..=pending_len]);
            session.relayout(true);
        });
        session.read_with(cx, |session, _| assert!(session.activity_row(row)));
        host.update(cx, |_, cx| cx.notify());
        cx.update(|window, cx| window.draw(cx).clear());
        let gutter = cx
            .debug_bounds("activity-gutter")
            .expect("resolved form rail");
        assert_eq!(gutter.left(), column.left(), "resolved {name}");
        assert_eq!(gutter.right(), column.right(), "resolved {name}");
    }
}

#[gpui::test]
fn rendered_rows_pause_around_activity_but_join_consecutive_activity(cx: &mut TestAppContext) {
    let session = session(&super::super::fixture::diff_session(1, 1), cx);
    let run = Row::Run(0, 1);
    let prose = session.read_with(cx, |session, _| {
        session
            .rows
            .iter()
            .rev()
            .find_map(|(row, _)| matches!(row, Row::Item(..)).then_some(*row))
            .unwrap()
    });
    let (host, cx) = cx.add_window_view(|_, _| ReadabilityRows {
        session: session.clone(),
        only: Some(run),
    });
    cx.simulate_resize(gpui::size(px(1000.), px(900.)));
    for (previous, gap) in [(Row::Item(0, 0), 18.), (Row::Run(0, 0), 0.)] {
        session.update(cx, |session, _| {
            session.rows = vec![(previous, 0), (run, 0)];
        });
        host.update(cx, |_, cx| cx.notify());
        cx.update(|window, cx| window.draw(cx).clear());
        let outer = cx.debug_bounds("readability-selected-row").unwrap();
        let rail = cx.debug_bounds("activity-gutter").unwrap();
        assert_eq!(rail.top() - outer.top(), px(gap));
        assert_eq!(rail.bottom(), outer.bottom());
    }

    // the same prose body gets eight more pixels after activity (24 vs 16).
    let mut heights = Vec::new();
    for previous in [Row::Item(0, 0), run] {
        session.update(cx, |session, _| {
            session.rows = vec![(previous, 0), (prose, 0)];
        });
        host.update(cx, |host, cx| {
            host.only = Some(prose);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let outer = cx.debug_bounds("readability-selected-row").unwrap();
        let column = cx.debug_bounds("transcript-column").unwrap();
        assert!(column.size.height > px(24.));
        heights.push(outer.size.height);
    }
    assert_eq!(heights[1] - heights[0], px(8.));
}

#[gpui::test]
fn mixed_tool_and_collapsed_terminal_headers_keep_a_24px_rhythm(cx: &mut TestAppContext) {
    use serde_json::json;

    // multiline commands and output must not leak height into a folded terminal.
    let command = "printf 'first\\n'\nprintf 'second\\n'\nprintf 'third\\n'";
    let output = "first\nsecond\nthird\n";
    let values = [
        json!({"type": "session", "session": {"id": "mixed", "cwd": "/w",
            "settings": {"model": "m", "permissions": "full-access"}}}),
        json!({"type": "turn.start", "turn_start": {"id": "t"}}),
        json!({"type": "message", "message": {"role": "assistant", "tool_calls": [
            {"id": "before", "name": "read_file", "arguments": {"path": "/w/before.rs"}}
        ]}}),
        json!({"type": "message", "message": {"role": "tool", "tool_call_id": "before", "text": "before"}}),
        json!({"type": "message", "message": {"role": "assistant", "tool_calls": [
            {"id": "shell", "name": "shell", "arguments": {"action": "run", "command": command}}
        ]}}),
        json!({"type": "message", "message": {"role": "tool", "tool_call_id": "shell",
            "text": json!({"id": "sh1", "running": false, "exit_code": 0, "output": output}).to_string(),
            "facts": {"shell": {"id": "sh1", "exit_code": 0, "duration_ms": 10,
                "background": false, "output_bytes": output.len(), "output_lines": 3, "truncated": false}}}}),
        json!({"type": "message", "message": {"role": "assistant", "tool_calls": [
            {"id": "after", "name": "read_file", "arguments": {"path": "/w/after.rs"}}
        ]}}),
        json!({"type": "message", "message": {"role": "tool", "tool_call_id": "after", "text": "after"}}),
    ];
    let events = values
        .into_iter()
        .enumerate()
        .map(|(ix, mut value)| {
            value["seq"] = (ix + 1).into();
            value["time"] = "2026-10-18T18:00:06Z".into();
            serde_json::from_value(value).unwrap()
        })
        .collect::<Vec<Event>>();
    let session = session(&events, cx);
    let (host, cx) = cx.add_window_view(|_, _| ReadabilityRows {
        session: session.clone(),
        only: None,
    });
    cx.simulate_resize(gpui::size(px(1000.), px(900.)));
    cx.update(|window, cx| window.draw(cx).clear());

    let before = cx.debug_bounds("activity-tool-0-0").unwrap();
    let terminal = cx.debug_bounds("process-terminal").unwrap();
    let after = cx.debug_bounds("activity-tool-0-2").unwrap();
    let title = cx.debug_bounds("terminal-title").unwrap();
    let icon = cx.debug_bounds("terminal-icon").unwrap();
    for header in [before, terminal, after] {
        assert_eq!(header.size.height, px(24.));
    }
    // ordinary tools extend their hover targets four pixels beyond the rail.
    assert_eq!(after.left(), before.left());
    assert_eq!(after.right(), before.right());
    assert_eq!(terminal.left(), before.left() + px(4.));
    assert_eq!(terminal.right(), before.right() - px(4.));
    assert_eq!(terminal.top(), before.bottom());
    assert_eq!(after.top(), terminal.bottom());
    assert_eq!(terminal.center().y - before.center().y, px(24.));
    assert_eq!(after.center().y - terminal.center().y, px(24.));

    // inspect each ordinary title independently: its selector is shared.
    for item in [0, 2] {
        host.update(cx, |host, cx| {
            host.only = Some(Row::Nested(0, item));
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let normal = cx.debug_bounds("activity-title").unwrap();
        let disclosure = cx.debug_bounds("activity-disclosure").unwrap();
        assert_eq!(normal.left(), title.left(), "item {item}: title column");
        assert_eq!(
            disclosure.left() + px(cards::DISCLOSURE_WIDTH),
            icon.left(),
            "item {item}: icon column"
        );
        assert_eq!(
            normal.center().y
                - cx.debug_bounds(if item == 0 {
                    "activity-tool-0-0"
                } else {
                    "activity-tool-0-2"
                })
                .unwrap()
                .top(),
            title.center().y - terminal.top(),
            "item {item}: text baseline rhythm"
        );
    }
}

fn readability_message(text: &str) -> Event {
    serde_json::from_value(serde_json::json!({
        "time": "2026-10-18T18:00:06Z", "type": "message",
        "message": {"role": "assistant", "text": text}
    }))
    .unwrap()
}

#[gpui::test]
fn resolved_forms_invalidate_the_following_gap_without_moving_the_reader(cx: &mut TestAppContext) {
    for name in ["question", "approval"] {
        for following_activity in [false, true] {
            let events = fixture(name);
            let mut pending = events[..6].to_vec();
            let mut following: Event = if following_activity {
                serde_json::from_value(serde_json::json!({
                    "time": "2026-10-18T18:00:06Z", "type": "message",
                    "message": {"role": "assistant", "tool_calls": [{
                        "id": "following-call", "name": "shell",
                        "arguments": {"command": "pwd"}
                    }]}
                }))
                .unwrap()
            } else {
                readability_message("Following prose.\n\nThe reader stays here.")
            };
            following.seq = 7;
            pending.push(following);
            let session = session(&pending, cx);
            session.update(cx, |session, _| {
                let form = session
                    .rows
                    .iter()
                    .position(|(row, _)| {
                        let Row::Item(entry, item) = *row else {
                            return false;
                        };
                        let Entry::Turn(turn) = &session.transcript.entries[entry] else {
                            return false;
                        };
                        matches!(
                            turn.items[item],
                            Item::Approval { .. } | Item::Question { .. }
                        )
                    })
                    .expect("pending form");
                let following = form + 1;
                let (row, shape) = session.rows[following];
                assert_eq!(session.activity_row(row), following_activity);
                let gap = session.spacing(row, Some(session.rows[form].0));
                session.at_tail.set(false);
                session.list.scroll_to(gpui::ListOffset {
                    item_ix: following,
                    offset_in_item: px(7.),
                });
                let before = session.list.logical_scroll_top();
                let mut resolved = pending.clone();
                let mut resolution = events[6].clone();
                resolution.seq = 8;
                resolved.push(resolution);
                session.transcript = Transcript::from_events(&resolved);
                session.relayout(false);
                assert_eq!(session.rows[following].0, row, "{name}");
                assert_ne!(
                    session.rows[following].1, shape,
                    "{name}: following gap shape"
                );
                assert_ne!(session.spacing(row, Some(session.rows[form].0)), gap);
                let after = session.list.logical_scroll_top();
                assert_eq!(
                    (after.item_ix, after.offset_in_item),
                    (before.item_ix, before.offset_in_item),
                    "{name}, activity={following_activity}"
                );
                assert!(!session.at_tail.get());
            });
        }
    }
}

#[gpui::test]
fn streaming_and_committed_multiblock_markdown_keep_the_same_geometry(cx: &mut TestAppContext) {
    let text = "Opening paragraph.\n\n- first item\n- second item\n\n```rust\nlet answer = 42;\n```\n\nClosing paragraph.";
    let events = super::super::fixture::answer_session(1, text);
    let session = session(&events[..4], cx);
    session.update(cx, |session, _| {
        session.streamed.text = text.into();
        session
            .folds
            .full
            .insert(super::super::rows::stream_key(&session.transcript).unwrap());
        session.restream();
    });
    let (host, cx) = cx.add_window_view(|_, _| ReadabilityRows {
        session: session.clone(),
        only: None,
    });
    cx.simulate_resize(gpui::size(px(1000.), px(1800.)));
    cx.update(|window, cx| window.draw(cx).clear());
    let parts = session.read_with(cx, |session, _| {
        session
            .rows
            .iter()
            .enumerate()
            .filter_map(|(ix, (row, _))| matches!(row, Row::Stream(..)).then_some((ix, *row)))
            .collect::<Vec<_>>()
    });
    assert!(
        parts.len() >= 3,
        "exercise gaps across multiple streaming rows"
    );
    let mut streamed_height = px(0.);
    let mut columns = Vec::new();
    for (_, row) in &parts {
        host.update(cx, |host, cx| {
            host.only = Some(*row);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let column = cx.debug_bounds("transcript-column").unwrap();
        streamed_height += cx
            .debug_bounds("readability-selected-row")
            .unwrap()
            .size
            .height;
        columns.push((column.left(), column.size.width));
    }
    session.update(cx, |session, _| {
        session.streamed.text.clear();
        session.transcript = Transcript::from_events(&events[..5]);
        session.relayout(false);
    });
    let row = session.read_with(cx, |session, _| {
        session
            .rows
            .iter()
            .enumerate()
            .rev()
            .find_map(|(_, (row, _))| matches!(row, Row::Item(..)).then_some(*row))
            .unwrap()
    });
    host.update(cx, |host, cx| {
        host.only = Some(row);
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let committed = cx.debug_bounds("readability-selected-row").unwrap();
    let column = cx.debug_bounds("transcript-column").unwrap();
    // separate list rows round to physical pixels independently.
    let footer = cx.debug_bounds("answer-body").unwrap().size.height
        - cx.debug_bounds("answer-clip").unwrap().size.height;
    assert!((streamed_height - (committed.size.height - footer)).abs() <= px(1.));
    for streamed in columns {
        assert_eq!(streamed, (column.left(), column.size.width));
    }
}

fn mcp_events(result: Option<(&str, bool)>) -> Vec<Event> {
    use serde_json::json;
    let mut events = vec![
        json!({"type":"session","session":{"id":"s","cwd":"/tmp"}}),
        json!({"type":"turn.start","turn_start":{"id":"t"}}),
        json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"mcp","name":"mcp__atlassian__getJiraIssue","arguments":{"issueIdOrKey":"TEST-1"}}]}}),
    ];
    if let Some((text, failed)) = result {
        events.push(json!({"type":"message","message":{"role":"tool","tool_call_id":"mcp","text":text,"failed":failed}}));
    }
    events
        .into_iter()
        .enumerate()
        .map(|(i, mut event)| {
            event["seq"] = (i as u64 + 1).into();
            event["time"] = "2026-10-19T00:00:00Z".into();
            serde_json::from_value(event).unwrap()
        })
        .collect()
}

const MCP_ISSUE: &str = r#"{"key":"TEST-1","fields":{"summary":"Synthetic issue title","status":{"name":"Open"},"description":"Actual synthetic description\nwith a second line"}}"#;

#[gpui::test]
fn jira_read_and_edit_labels_survive_pending_failed_and_unstructured_results(
    cx: &mut TestAppContext,
) {
    for method in ["getJiraIssue", "editJiraIssue"] {
        for result in [
            None,
            Some(("Updated successfully", false)),
            Some(("Failure details", true)),
        ] {
            let mut events = mcp_events(result);
            events[2].message.as_mut().unwrap().tool_calls[0].name =
                format!("mcp__atlassian__{method}");
            let view = session(&events, cx);
            let (_, cx) = cx.add_window_view(|_, _| ReadabilityRows {
                session: view.clone(),
                only: Some(Row::Item(0, 0)),
            });
            cx.simulate_resize(gpui::size(px(460.), px(900.)));
            cards::capture_jira_label_colors();
            cx.update(|window, cx| window.draw(cx).clear());
            assert!(cx.debug_bounds("jira-activity-label").is_some());
            assert_eq!(
                cards::take_jira_label_colors(),
                vec![gpui::Hsla::from(
                    if result.is_some_and(|(_, failed)| failed) {
                        theme::danger()
                    } else {
                        theme::muted()
                    }
                )]
            );
            let header = cx.debug_bounds("activity-tool-0-0").unwrap();
            cx.simulate_click(header.center(), gpui::Modifiers::default());
            cx.update(|window, cx| window.draw(cx).clear());
            assert!(cx.debug_bounds("jira-activity-label").is_some());
            assert!(
                cx.debug_bounds("mcp-section-1").is_none(),
                "labels do not invent a semantic result"
            );
            assert!(
                cx.debug_bounds("readability-selected-row")
                    .unwrap()
                    .size
                    .height
                    > header.size.height,
                "original inspection stays available"
            );
        }
    }
}

#[gpui::test]
fn mcp_generic_pending_and_failed_keep_existing_inspection(cx: &mut TestAppContext) {
    let mut pending_height = px(0.);
    for result in [
        None,
        Some(("Unknown response", false)),
        Some(("Failure details", true)),
    ] {
        let view = session(&mcp_events(result), cx);
        let (_, cx) = cx.add_window_view(|_, _| ReadabilityRows {
            session: view.clone(),
            only: Some(Row::Item(0, 0)),
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let header = cx.debug_bounds("activity-tool-0-0").unwrap();
        cx.simulate_click(header.center(), gpui::Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(
            cx.debug_bounds("readability-selected-row")
                .unwrap()
                .size
                .height
                > header.size.height
        );
        let height = cx
            .debug_bounds("readability-selected-row")
            .unwrap()
            .size
            .height;
        if result.is_none() {
            pending_height = height;
        } else {
            assert!(
                height > pending_height,
                "generic result is visible without another disclosure"
            );
        }
        // generic inspection has no semantic controls, hence no inverted disclosure intent.
        assert!(cx.debug_bounds("mcp-section-1").is_none());
        view.read_with(cx, |view, _| {
            assert!(view.folds.calls.contains(&Key::top(0, 0)));
            assert!(view.folds.mcp_sections.is_empty());
        });
        view.update(cx, |view, _| {
            view.transcript = Transcript::from_events(&mcp_events(Some((MCP_ISSUE, false))));
            view.tool_views.clear();
            view.relayout(true);
        });
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("mcp-section-1").is_some());
        view.read_with(cx, |view, _| {
            assert!(view.folds.calls.contains(&Key::top(0, 0)));
            assert!(
                view.folds.mcp_sections.is_empty(),
                "semantic originals start closed after generic inspection"
            );
        });
    }
}

#[gpui::test]
fn mcp_semantic_disclosures_mouse_and_keyboard_preserve_parent(cx: &mut TestAppContext) {
    let view = session(&mcp_events(Some((MCP_ISSUE, false))), cx);
    let (_, cx) = cx.add_window_view(|_, _| ReadabilityRows {
        session: view.clone(),
        only: Some(Row::Item(0, 0)),
    });
    cx.simulate_resize(gpui::size(px(320.), px(900.)));
    cx.update(|window, cx| window.draw(cx).clear());
    let header = cx.debug_bounds("activity-tool-0-0").unwrap();
    cx.simulate_click(header.center(), gpui::Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear());
    for section in 0..3 {
        let closed = cx.debug_bounds("readability-selected-row").unwrap();
        let button = cx
            .debug_bounds(["mcp-section-0", "mcp-section-1", "mcp-section-2"][section as usize])
            .unwrap();
        assert!(button.left() >= closed.left() && button.right() <= closed.right());
        cx.simulate_click(button.center(), gpui::Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        let opened = cx.debug_bounds("readability-selected-row").unwrap();
        for selector in [
            "mcp-issue-title",
            "mcp-issue-metadata",
            [
                "mcp-section-text-0",
                "mcp-section-text-1",
                "mcp-section-text-2",
            ][section as usize],
        ] {
            let text = cx.debug_bounds(selector).expect("visible text block");
            assert!(text.size.height > px(0.) && text.size.width > px(0.));
            assert!(text.left() >= opened.left() && text.right() <= opened.right());
            assert!(text.top() >= opened.top() && text.bottom() <= opened.bottom());
        }
        assert!(
            opened.size.height > closed.size.height,
            "section {section} adds visible text"
        );
        view.read_with(cx, |view, _| {
            assert!(view.folds.calls.contains(&Key::top(0, 0)));
            for other in 0..3 {
                assert_eq!(
                    view.folds.mcp_sections.contains(&(Key::top(0, 0), other)),
                    other == section
                );
            }
        });
        // enter the tab order, then retain the same focus across both toggles.
        let focused = cx.update(|window, cx| {
            window.blur();
            for _ in 0..=section {
                window.focus_next();
            }
            window.focused(cx).expect("disclosure is in the tab order")
        });
        cx.simulate_keystrokes("enter");
        cx.update(|window, cx| window.draw(cx).clear());
        assert_eq!(
            cx.debug_bounds("readability-selected-row")
                .unwrap()
                .size
                .height,
            closed.size.height
        );
        cx.simulate_keystrokes("space");
        cx.update(|window, cx| {
            window.draw(cx).clear();
            assert!(focused.is_focused(window), "disclosure focus is stable");
        });
        assert_eq!(
            cx.debug_bounds("readability-selected-row")
                .unwrap()
                .size
                .height,
            opened.size.height
        );
        cx.simulate_keystrokes("enter");
        cx.update(|window, cx| window.draw(cx).clear());
    }
}

#[gpui::test]
fn mixed_activity_headers_share_columns_across_feed_states(cx: &mut TestAppContext) {
    for appearance in [gpui::WindowAppearance::Light, gpui::WindowAppearance::Dark] {
        theme::set_appearance(appearance);
        for (width, long) in [(460., true), (460., false), (1120., true), (1120., false)] {
            for grouped in [false, true] {
                for expanded in [false, true] {
                    let events = crate::terminal_demo::activity::headers(long, grouped);
                    let session = session(&events, cx);
                    session.update(cx, |v, _| {
                        for (e, entry) in v.transcript.entries.iter().enumerate() {
                            let Entry::Turn(turn) = entry else { continue };
                            for (i, item) in turn.items.iter().enumerate() {
                                let key = Key::top(e, i);
                                v.folds.runs.insert(key);
                                match item {
                                    Item::Tool(tool) if tools::changed_file(tool).is_some() => {
                                        if !expanded {
                                            v.folds.calls.insert(key);
                                        }
                                    }
                                    Item::Tool(_) | Item::Thinking { .. } if expanded => {
                                        v.folds.calls.insert(key);
                                    }
                                    _ => {}
                                }
                            }
                        }
                        v.relayout(true);
                    });
                    let rows = session.read_with(cx, |v, _| {
                        v.rows
                            .iter()
                            .filter_map(|(row, _)| {
                                let (e, i, nested) = match *row {
                                    Row::Item(e, i) => (e, i, false),
                                    Row::Nested(e, i) => (e, i, true),
                                    _ => return None,
                                };
                                let Entry::Turn(turn) = &v.transcript.entries[e] else {
                                    return None;
                                };
                                matches!(turn.items[i], Item::Tool(_) | Item::Thinking { .. })
                                    .then_some((*row, e, i, nested))
                            })
                            .collect::<Vec<_>>()
                    });
                    assert_eq!(rows.len(), 10, "every mixed activity is visible: {rows:?}");
                    session.read_with(cx, |v, _| {
                        assert_eq!(
                            v.rows
                                .iter()
                                .filter(|(row, _)| matches!(row, Row::Activity(..)))
                                .count(),
                            1
                        );
                    });
                    let (host, cx) = cx.add_window_view(|_, _| ReadabilityRows {
                        session: session.clone(),
                        only: None,
                    });
                    cx.simulate_resize(gpui::size(px(width), px(1800.)));
                    let plan = session.read_with(cx, |v, _| {
                        v.rows
                            .iter()
                            .find_map(|(row, _)| matches!(row, Row::Plan(..)).then_some(*row))
                            .unwrap()
                    });
                    host.update(cx, |host, cx| {
                        host.only = Some(plan);
                        cx.notify();
                    });
                    cards::capture_rendered_marks();
                    cx.update(|window, cx| window.draw(cx).clear());
                    assert!(
                        cards::take_rendered_marks()
                            .iter()
                            .any(|(requested, actual, _)| *requested
                                == crate::icons::Icon::ListChecks
                                && *actual == crate::icons::Icon::ListChecks)
                    );
                    let plan_level = cx.debug_bounds("plan-step-text").unwrap().left()
                        - cx.debug_bounds("activity-title").unwrap().left();
                    assert_eq!(plan_level, px(cards::MARK_WIDTH));
                    for (row, _e, _i, nested) in rows {
                        host.update(cx, |host, cx| {
                            host.only = Some(row);
                            cx.notify();
                        });
                        cards::capture_rendered_marks();
                        cx.update(|window, cx| window.draw(cx).clear());
                        assert_mixed_header(cx, row, nested, plan_level, expanded);
                    }
                }
            }
        }
    }
    theme::set_appearance(gpui::WindowAppearance::Light);
}

fn assert_mixed_header(
    cx: &mut gpui::VisualTestContext,
    row: Row,
    nested: bool,
    plan_level: Pixels,
    expanded: bool,
) {
    let marks = cards::take_rendered_marks();
    if cx.debug_bounds("thinking-toggle").is_some() {
        assert!(marks.iter().any(|(requested, actual, color)| *requested
            == crate::icons::Icon::CircleDot
            && *actual == crate::icons::Icon::CircleDot
            && *color == gpui::Hsla::from(theme::faint())));
    }
    let gutter = cx.debug_bounds("activity-gutter").unwrap();
    let inset = px(if nested { 20. } else { 0. }) + plan_level;
    let terminal = cx.debug_bounds("process-terminal");
    if let Some(terminal) = terminal {
        assert_eq!(terminal.left() - gutter.left(), inset, "{row:?}");
        let title = cx.debug_bounds("terminal-title").unwrap();
        assert_eq!(
            title.left() - gutter.left(),
            inset + px(cards::DISCLOSURE_WIDTH + cards::MARK_WIDTH)
        );
    } else {
        let disclosure = cx.debug_bounds("activity-disclosure").unwrap();
        assert_eq!(disclosure.left() - gutter.left(), inset, "{row:?}");
        let title = cx
            .debug_bounds("activity-title")
            .expect("shared content column");
        assert_eq!(
            title.left() - disclosure.left(),
            px(cards::DISCLOSURE_WIDTH + cards::MARK_WIDTH),
            "{row:?}"
        );
        assert!(title.size.width > px(0.));
        assert_thought_output_rail(cx, expanded);
    }
}

fn assert_thought_output_rail(cx: &mut gpui::VisualTestContext, expanded: bool) {
    if cx.debug_bounds("thinking-toggle").is_none() {
        return;
    }
    let body = cx.debug_bounds("thinking-text");
    assert_eq!(body.is_some(), expanded);
    if let Some(body) = body {
        let title = cx.debug_bounds("activity-title").unwrap();
        assert_eq!(
            body.left(),
            title.left(),
            "thought output rail shares the tool output column"
        );
    }
}

#[gpui::test]
fn child_activity_children_take_one_level_and_keep_inline_outputs_with_the_owner(
    cx: &mut TestAppContext,
) {
    let events = crate::terminal_demo::activity::headers(false, true);
    let session = session(&events, cx);
    let call = (0, 4);
    session.update(cx, |v, _| {
        let mut child = Child::new("offline-study".into(), "synthetic-child".into());
        child.transcript = Transcript::from_events(&events);
        v.children.insert(call, child);
        v.folds.calls.insert(Key::top(call.0, call.1));
        v.folds.calls.insert(Key::child(call, 0, 1));
        v.folds.calls.insert(Key::child(call, 0, 3));
        v.relayout(true);
    });
    let (host, cx) = cx.add_window_view(|_, _| ReadabilityRows {
        session: session.clone(),
        only: Some(Row::Child(call, Step::Activity(0, 0))),
    });
    for width in [460., 1120.] {
        cx.simulate_resize(gpui::size(px(width), px(1800.)));
        host.update(cx, |host, cx| {
            host.only = Some(Row::Child(call, Step::Activity(0, 0)));
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let group = cx.debug_bounds("activity-disclosure").unwrap();
        let child_rail = cx.debug_bounds("child-activity").unwrap();
        for item in [1, 3] {
            host.update(cx, |host, cx| {
                host.only = Some(Row::Child(call, Step::Nested(0, item)));
                cx.notify();
            });
            cx.update(|window, cx| window.draw(cx).clear());
            assert_eq!(
                cx.debug_bounds("child-activity").unwrap().left(),
                child_rail.left(),
                "group ownership does not indent the child session rail twice"
            );
            if item == 1 {
                let disclosure = cx.debug_bounds("activity-disclosure").unwrap();
                assert_eq!(disclosure.left() - group.left(), px(cards::MARK_WIDTH));
                let frame = cx.debug_bounds("diff-frame").unwrap();
                assert_eq!(
                    frame.left() - disclosure.left(),
                    px(cards::DISCLOSURE_WIDTH + cards::MARK_WIDTH)
                );
            } else {
                let terminal = cx.debug_bounds("process-terminal").unwrap();
                assert_eq!(terminal.left() - group.left(), px(cards::MARK_WIDTH));
                if cx.debug_bounds("terminal-output").is_none() {
                    let header = cx.debug_bounds("terminal-header").unwrap();
                    cx.simulate_click(header.center(), gpui::Modifiers::default());
                    cx.update(|window, cx| window.draw(cx).clear());
                }
                let output = cx.debug_bounds("terminal-output").unwrap();
                let terminal = cx.debug_bounds("process-terminal").unwrap();
                assert!(output.left() > terminal.left());
                assert!(output.right() <= terminal.right());
                assert!(
                    output.left() - group.left() > px(cards::MARK_WIDTH),
                    "the terminal's own output rail stays inside its single nesting level"
                );
                assert!(
                    cx.debug_bounds("readability-selected-row")
                        .unwrap()
                        .size
                        .height
                        > px(24.),
                    "child terminal output is expanded"
                );
            }
        }
    }
}

#[gpui::test]
fn mixed_file_paths_use_quiet_normal_mono_in_both_palettes(cx: &mut TestAppContext) {
    for appearance in [gpui::WindowAppearance::Light, gpui::WindowAppearance::Dark] {
        theme::set_appearance(appearance);
        let session = session(&crate::terminal_demo::activity::headers(true, false), cx);
        let rows = session.read_with(cx, |v, _| v.rows.iter().filter_map(|(row, _)| {
            let (Row::Nested(e, i) | Row::Item(e, i)) = *row else { return None };
            let Entry::Turn(turn) = &v.transcript.entries[e] else { return None };
            matches!(&turn.items[i], Item::Tool(tool) if matches!(tool.call.name.as_str(), "read_file" | "edit_file" | "write_file"))
                .then_some(*row)
        }).collect::<Vec<_>>());
        assert_eq!(rows.len(), 6);
        let (host, cx) = cx.add_window_view(|_, _| ReadabilityRows {
            session: session.clone(),
            only: None,
        });
        cx.simulate_resize(gpui::size(px(460.), px(900.)));
        for row in rows {
            cards::take_painted_styles();
            host.update(cx, |host, cx| {
                host.only = Some(row);
                cx.notify();
            });
            cx.update(|window, cx| window.draw(cx).clear());
            let paths = cards::take_painted_styles();
            assert!(!paths.is_empty(), "path was actually painted: {row:?}");
            for (_, style, directory) in paths {
                assert_eq!(
                    style.color,
                    gpui::Hsla::from(theme::muted()),
                    "{row:?} {appearance:?}"
                );
                assert_eq!(directory, Some(gpui::Hsla::from(theme::faint())));
                assert_eq!(style.font_family.as_ref(), theme::MONO);
                assert_eq!(style.font_weight, gpui::FontWeight::NORMAL, "{row:?}");
                assert_eq!(style.font_size.to_pixels(px(16.)), px(12.), "{row:?}");
            }
        }
    }
    theme::set_appearance(gpui::WindowAppearance::Light);
}

#[gpui::test]
fn mixed_group_summary_stays_on_its_rail_when_closed_and_reopened(cx: &mut TestAppContext) {
    for appearance in [gpui::WindowAppearance::Light, gpui::WindowAppearance::Dark] {
        theme::set_appearance(appearance);
        for width in [460., 1120.] {
            let session = session(&crate::terminal_demo::activity::headers(true, true), cx);
            session.update(cx, |v, cx| v.fold_groups(None, true, cx));
            session.read_with(cx, |v, _| {
                assert_eq!(
                    v.rows
                        .iter()
                        .filter(|(row, _)| matches!(row, Row::Activity(..)))
                        .count(),
                    1
                );
                assert!(!v.rows.iter().any(|(row, _)| matches!(
                    row,
                    Row::Item(..) | Row::Nested(..) | Row::Diff(..)
                )));
            });
            let (_, cx) = cx.add_window_view(|_, _| ReadabilityRows {
                session: session.clone(),
                only: None,
            });
            cx.simulate_resize(gpui::size(px(width), px(1800.)));
            cards::capture_rendered_marks();
            cx.update(|window, cx| window.draw(cx).clear());
            assert!(cards::take_rendered_marks().iter().any(
                |(requested, actual, color)| *requested == crate::icons::Icon::ChartGantt
                    && *actual == crate::icons::Icon::Loader
                    && *color == gpui::Hsla::from(theme::accent())
            ));
            let closed = cx.debug_bounds("activity-group-toggle").unwrap();
            let gutter = cx.debug_bounds("activity-gutter").unwrap();
            let title = cx.debug_bounds("activity-title").unwrap();
            assert_eq!(closed.left() + px(4.) - gutter.left(), px(20.));
            assert_eq!(
                title.left() - gutter.left(),
                px(20. + cards::DISCLOSURE_WIDTH + cards::MARK_WIDTH)
            );
            cx.simulate_click(closed.center(), gpui::Modifiers::default());
            cx.update(|window, cx| window.draw(cx).clear());
            assert_eq!(cx.debug_bounds("activity-group-toggle").unwrap(), closed);
            session.read_with(cx, |v, _| {
                assert!(v.rows.iter().any(|(row, _)| matches!(row, Row::Diff(..))));
                assert!(v.folds.activities.is_empty());
            });
            let read = cx.debug_bounds("activity-tool-0-0").unwrap();
            let edit = cx.debug_bounds("activity-tool-0-1").unwrap();
            let thought = cx.debug_bounds("thinking-toggle").unwrap();
            assert_eq!(
                read.left() - closed.left(),
                px(cards::MARK_WIDTH),
                "activity disclosure is one level below the group disclosure"
            );
            assert_eq!(read.left(), edit.left());
            assert_eq!(read.left(), thought.left());
        }
    }
    theme::set_appearance(gpui::WindowAppearance::Light);
}
