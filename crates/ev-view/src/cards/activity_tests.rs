//! Activity cards use the production rows and the session's real click handlers.

use super::*;
use ev_gui::{Context, Render, TestAppContext, VisualTestContext, Window};
use ev_protocol::{ToolCall, ToolResult};
use serde_json::json;
use std::fmt::Write as _;

fn key(item: usize) -> Key {
    Key {
        call: None,
        entry: 0,
        item,
    }
}

fn call(name: &str, command: &str) -> ToolCallItem {
    let time = chrono::DateTime::parse_from_rfc3339("2026-10-18T12:00:00Z").unwrap();
    ToolCallItem {
        time,
        call: ToolCall {
            id: "activity".into(),
            name: name.into(),
            arguments: json!({"command": command}),
        },
        result: Some(ToolResult {
            seq: 0,
            time,
            text: json!({"id":"sh1","exit_code":1,"output":"failed"}).to_string(),
            failed: false,
            interrupted: false,
            skipped: false,
            facts: None,
            run: None,
            attachments: None,
        }),
        child: None,
    }
}

struct ChildNavigation {
    view: Entity<SessionView>,
    machine: String,
    width: f32,
}
impl Render for ChildNavigation {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mut tool = call("subagent", "");
        tool.call.arguments = json!({"task": "Review these changes. ".repeat(40)});
        tool.child = Some(ev_protocol::Child {
            machine: self.machine.clone(),
            session: "child-id".into(),
        });
        div().w(px(self.width)).child(super::tool(
            0,
            key(0),
            &tool,
            (
                &Status::Done,
                &Body::Text("done".into()),
                None,
                Shown {
                    expanded: false,
                    full: false,
                    inline: false,
                    live: None,
                },
            ),
            ("test", "/work", None),
            &self.view,
        ))
    }
}

#[ev_gui::test]
fn subagent_label_is_bounded_and_hover_reveals_identity(cx: &mut TestAppContext) {
    let view = session(cx);
    let (_, cx) = cx.add_window_view(|_, _| ChildNavigation {
        view,
        machine: "remote".into(),
        width: 900.,
    });
    cx.simulate_resize(ev_gui::size(px(1000.), px(500.)));
    draw(cx);
    let label = cx.debug_bounds("activity-child-name").unwrap();
    assert!(
        label.size.width <= px(360.),
        "long tasks must not fill wide rows"
    );
    cx.simulate_mouse_move(label.center(), None, ev_gui::Modifiers::default());
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(cx.debug_bounds("activity-child-session-id").is_some());
    assert_eq!(cx.debug_bounds("activity-child-name").unwrap(), label);
}

#[ev_gui::test]
fn subagent_identity_stays_fixed_while_neutral_task_yields(cx: &mut TestAppContext) {
    let mut id_width = None;
    for width in [360., 900.] {
        let view = session(cx);
        let (_, cx) = cx.add_window_view(|_, _| ChildNavigation {
            view,
            machine: "remote".into(),
            width,
        });
        draw(cx);
        let id = cx.debug_bounds("activity-child-name").unwrap();
        let task = cx
            .debug_bounds("activity-child-task")
            .expect("task is separate from the ID link");
        let row = cx.debug_bounds("activity-tool-0-0").unwrap();
        assert!(id.size.width < px(120.), "only the short ID is linked");
        assert!(
            task.right() <= id.left(),
            "the task leads; the ID is secondary"
        );
        assert!(task.right() <= row.right());
        assert!(task.size.width > px(30.));
        if let Some(previous) = id_width {
            assert_eq!(id.size.width, previous, "task width must not shrink the ID");
        }
        id_width = Some(id.size.width);
    }
}

#[ev_gui::test]
fn subagent_name_navigates_by_mouse_and_keyboard_without_consuming_disclosure(
    cx: &mut TestAppContext,
) {
    for machine in ["", "remote"] {
        let view = session(cx);
        let (navigation, cx) = cx.add_window_view(|_, _| ChildNavigation {
            view: view.clone(),
            machine: machine.into(),
            width: 420.,
        });
        let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let events = opened.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &crate::session::OpenSession, _| {
                events
                    .borrow_mut()
                    .push((event.machine.clone(), event.session.clone()));
            })
        });
        draw(cx);
        let name = cx
            .debug_bounds("activity-child-name")
            .expect("subagent name is the navigation target");
        let row = cx.debug_bounds("activity-tool-0-0").unwrap();
        assert!(name.left() > row.left() && name.right() <= row.right());
        cx.simulate_click(name.center(), ev_gui::Modifiers::default());
        assert_eq!(
            opened.borrow().as_slice(),
            &[(
                if machine.is_empty() { "test" } else { machine }.into(),
                "child-id".into()
            )]
        );
        let task = cx.debug_bounds("activity-child-task").unwrap();
        cx.simulate_click(task.center(), ev_gui::Modifiers::default());
        assert_eq!(opened.borrow().len(), 1, "the task must not navigate");
        cx.simulate_click(
            ev_gui::point(row.left() + px(6.), row.center().y),
            ev_gui::Modifiers::default(),
        );
        assert_eq!(
            opened.borrow().len(),
            1,
            "chevron still expands inline instead of navigating"
        );
        cx.update(|window, _| {
            window.blur();
            window.focus_next();
        });
        navigation.update(cx, |_, cx| cx.notify());
        draw(cx);
        cx.simulate_keystrokes("enter");
        cx.simulate_keystrokes("space");
        assert_eq!(
            opened.borrow().len(),
            3,
            "name supports Enter and Space after redraw"
        );
    }
}

struct WaitNavigation(Entity<SessionView>, Option<ev_protocol::DelegationState>);

impl Render for WaitNavigation {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mut wait = call("subagent", "");
        wait.call.arguments = json!({"session":"child-id"});
        // the durable launch owns the inline child, so waits have no child link.
        wait.child = None;
        div().w(px(360.)).child(super::tool(
            0,
            key(0),
            &wait,
            (
                &Status::Done,
                &Body::Text("legacy result".into()),
                None,
                Shown {
                    expanded: false,
                    full: false,
                    inline: false,
                    live: None,
                },
            ),
            ("test", "/work", self.1.as_ref()),
            &self.0,
        ))
    }
}

#[ev_gui::test]
fn agent_wait_recovers_task_and_route_without_an_inline_child(cx: &mut TestAppContext) {
    let view = session(cx);
    let (navigation, cx) = cx.add_window_view(|_, _| WaitNavigation(view.clone(), None));
    let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let events = opened.clone();
    let _sub = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &crate::session::OpenSession, _| {
            events
                .borrow_mut()
                .push((event.machine.clone(), event.session.clone()));
        })
    });
    draw(cx);
    assert!(cx.debug_bounds("activity-child-action").is_some());
    assert!(cx.debug_bounds("activity-child-name").is_some());
    assert!(
        cx.debug_bounds("activity-child-task").is_none(),
        "do not invent a task"
    );
    navigation.update(cx, |navigation, cx| {
        navigation.1 = Some(ev_protocol::DelegationState {
            child: "child-id".into(),
            task: "Review the feed labels and navigation".into(),
            machine: "remote".into(),
            ..Default::default()
        });
        cx.notify();
    });
    draw(cx);
    let task = cx.debug_bounds("activity-child-task").unwrap();
    let link = cx.debug_bounds("activity-child-name").unwrap();
    assert!(task.size.width > px(30.));
    assert!(task.right() <= link.left());
    cx.simulate_click(link.center(), ev_gui::Modifiers::default());
    assert_eq!(
        opened.borrow().as_slice(),
        &[("remote".into(), "child-id".into())]
    );
}

struct NoteNavigation {
    view: Entity<SessionView>,
    arguments: serde_json::Value,
    machine: String,
}

impl Render for NoteNavigation {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mut note = call("session_send", "");
        note.call.arguments = self.arguments.clone();
        note.result.as_mut().unwrap().text = r#"{"receipts":[{"status":"accepted"}]}"#.into();
        div().w(px(600.)).child(super::tool(
            0,
            key(0),
            &note,
            (
                &Status::Done,
                &Body::Text("accepted".into()),
                None,
                Shown {
                    expanded: false,
                    full: false,
                    inline: false,
                    live: None,
                },
            ),
            (&self.machine, "/work", None),
            &self.view,
        ))
    }
}

#[ev_gui::test]
fn session_note_recipient_navigates_without_consuming_disclosure(cx: &mut TestAppContext) {
    let id = "a".repeat(32);
    for recipient_machine in [None, Some(""), Some("remote")] {
        let view = session(cx);
        let mut recipient = json!({"session":id});
        if let Some(machine) = recipient_machine {
            recipient["machine"] = json!(machine);
        }
        let (navigation, cx) = cx.add_window_view(|_, _| NoteNavigation {
            view: view.clone(),
            arguments: json!({"recipients":[recipient],"text":"a note"}),
            machine: "owning-machine".into(),
        });
        let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let events = opened.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &crate::session::OpenSession, _| {
                events
                    .borrow_mut()
                    .push((event.machine.clone(), event.session.clone()));
            })
        });
        draw(cx);
        let link = cx
            .debug_bounds("activity-child-name")
            .expect("recipient ID must be a session link");
        cx.simulate_click(link.center(), ev_gui::Modifiers::default());
        assert_eq!(
            opened.borrow().as_slice(),
            &[(
                recipient_machine
                    .filter(|m| !m.is_empty())
                    .unwrap_or("owning-machine")
                    .into(),
                id.clone()
            )]
        );
        let row = cx.debug_bounds("activity-tool-0-0").unwrap();
        cx.simulate_click(
            ev_gui::point(row.left() + px(6.), row.center().y),
            ev_gui::Modifiers::default(),
        );
        assert_eq!(opened.borrow().len(), 1, "disclosure must not navigate");
        cx.update(|window, _| {
            window.blur();
            window.focus_next();
        });
        navigation.update(cx, |_, cx| cx.notify());
        draw(cx);
        cx.simulate_keystrokes("enter");
        cx.simulate_keystrokes("space");
        assert_eq!(
            opened.borrow().len(),
            3,
            "recipient supports Enter and Space"
        );
    }
}

#[ev_gui::test]
fn session_note_summary_does_not_guess_a_recipient(cx: &mut TestAppContext) {
    for recipients in [
        json!([]),
        json!([{}]),
        json!([{"session":""}]),
        json!([{"session":42}]),
        json!([{"session":"a".repeat(32)},{"session":"b".repeat(32)}]),
    ] {
        let view = session(cx);
        let (_, cx) = cx.add_window_view(|_, _| NoteNavigation {
            view,
            arguments: json!({"recipients":recipients,"text":"a note"}),
            machine: "owning-machine".into(),
        });
        draw(cx);
        assert!(cx.debug_bounds("activity-child-name").is_none());
    }
}

fn session(cx: &mut TestAppContext) -> Entity<SessionView> {
    cx.new(|cx| crate::session::closed_view("test", "activity", cx))
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Tool,
    Unified,
    ToolsOnly,
    Thinking,
    ThinkingAfterTools,
    BackgroundBeforeCompletedTool,
    PendingTool,
    Plan,
    Tests,
}

struct Activity {
    view: Entity<SessionView>,
    width: f32,
    kind: Kind,
}

impl Render for Activity {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let command = format!(
            "ssh -o BatchMode=yes tokyo 'printf {}'",
            "long-command-".repeat(30)
        );
        let mut tool = call("shell", &command);
        tool.result.as_mut().unwrap().run = Some(ev_protocol::Run {
            start: tool.time,
            duration_ms: 1234,
        });
        let body = Body::Command {
            command,
            output: "failed".into(),
        };
        let card = match self.kind {
            Kind::Tool => super::tool(
                0,
                key(0),
                &tool,
                (
                    &Status::Failed("exit 1".into()),
                    &body,
                    None,
                    Shown {
                        expanded: false,
                        full: false,
                        inline: false,
                        live: None,
                    },
                ),
                ("test", "/work", None),
                &self.view,
            ),
            Kind::Thinking => activity(0, key(0), &[], "/work", true, (true, 0), 1, &self.view),
            Kind::Unified
            | Kind::ToolsOnly
            | Kind::ThinkingAfterTools
            | Kind::BackgroundBeforeCompletedTool
            | Kind::PendingTool => {
                let mut first = tool.clone();
                if matches!(self.kind, Kind::BackgroundBeforeCompletedTool) {
                    first.result.as_mut().unwrap().text =
                        r#"{"id":"sh1","running":true,"exit_code":null,"output":""}"#.into();
                }
                if matches!(self.kind, Kind::PendingTool) {
                    tool.result = None;
                }
                let (open, status, thinking) = match self.kind {
                    Kind::Unified => (false, (false, 2), 1),
                    Kind::ToolsOnly => (true, (false, 0), 0),
                    Kind::ThinkingAfterTools => (true, (true, 0), 1),
                    _ => (true, (true, 0), 0),
                };
                activity(
                    0,
                    key(0),
                    &[&first, &tool],
                    "/work",
                    open,
                    status,
                    thinking,
                    &self.view,
                )
            }
            Kind::Plan => plan(
                0,
                key(0),
                &Plan {
                    title: "A long plan title that must yield to the completion count ".repeat(20),
                    goal: String::new(),
                    steps: vec![Step {
                        text: "work".into(),
                        status: STEP_DONE.into(),
                    }],
                },
                false,
                &|_, step| step.into_any_element(),
                &self.view,
            ),
            Kind::Tests => tests(
                0,
                key(0),
                &tool,
                &Tests {
                    total: 42,
                    failed: 1,
                    files: Vec::new(),
                },
                false,
                &self.view,
            ),
        };
        div()
            .w(px(self.width))
            .text_size(px(theme::SMALL))
            .debug_selector(|| "activity-card".into())
            .child(card)
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear());
}

#[ev_gui::test]
fn unified_running_header_does_not_preview_completed_tools(cx: &mut TestAppContext) {
    let view = session(cx);
    for kind in [
        Kind::ThinkingAfterTools,
        Kind::BackgroundBeforeCompletedTool,
        Kind::PendingTool,
    ] {
        let (_, cx) = cx.add_window_view(|_, _| Activity {
            view: view.clone(),
            width: 720.,
            kind,
        });
        draw(cx);
        assert_eq!(
            cx.debug_bounds("activity-command-preview").is_some(),
            matches!(kind, Kind::PendingTool),
            "{kind:?}: only a pending final tool should have an active preview"
        );
    }
}

#[ev_gui::test]
fn activity_rows_lead_with_disclosures_and_align_titles_at_both_widths(cx: &mut TestAppContext) {
    let view = session(cx);
    for width in [360., 720.] {
        let mut title_left = None;
        for kind in [
            Kind::Tool,
            Kind::Unified,
            Kind::ToolsOnly,
            Kind::Thinking,
            Kind::Plan,
            Kind::Tests,
        ] {
            let (_, cx) = cx.add_window_view(|_, _| Activity {
                view: view.clone(),
                width,
                kind,
            });
            draw(cx);
            if matches!(kind, Kind::Unified | Kind::ToolsOnly | Kind::Thinking) {
                assert!(cx.debug_bounds("activity-group-toggle").is_some());
                assert_eq!(
                    cx.debug_bounds("activity-thinking-count").is_some(),
                    matches!(kind, Kind::Unified)
                );
            }
            let card = cx.debug_bounds("activity-card").unwrap();
            let disclosure = cx.debug_bounds("activity-disclosure").unwrap();
            let title = cx.debug_bounds("activity-title").unwrap();
            assert_activity_title_fits(card, disclosure, title, kind, width);
            let left = title.left() - card.left();
            assert_eq!(
                *title_left.get_or_insert(left),
                left,
                "{kind:?}: shared title column"
            );
            if matches!(kind, Kind::Tool | Kind::Unified) {
                let timing = cx.debug_bounds("activity-timing").unwrap();
                assert!(
                    timing.left() >= title.right(),
                    "{kind:?}: timing follows title"
                );
                assert!(
                    timing.right() <= card.right(),
                    "{kind:?}: timing fits at {width}"
                );
            }
            if matches!(kind, Kind::Tool) {
                assert_failure_status_fits(cx, title, card, width);
            }
        }
    }
}

fn assert_activity_title_fits(
    card: ev_gui::Bounds<ev_gui::Pixels>,
    disclosure: ev_gui::Bounds<ev_gui::Pixels>,
    title: ev_gui::Bounds<ev_gui::Pixels>,
    kind: Kind,
    width: f32,
) {
    assert_eq!(card.size.width, px(width));
    assert_eq!(
        card.size.height,
        px(24.),
        "{kind:?} stays on one line at {width}"
    );
    assert!(disclosure.left() >= card.left());
    assert!(
        disclosure.right() <= title.left(),
        "{kind:?}: disclosure leads the title"
    );
    assert!(
        title.right() <= card.right(),
        "{kind:?}: title fits at {width}"
    );
    assert!(title.size.width > px(20.), "{kind:?}: title retains room");
}

fn assert_failure_status_fits(
    cx: &mut VisualTestContext,
    title: ev_gui::Bounds<ev_gui::Pixels>,
    card: ev_gui::Bounds<ev_gui::Pixels>,
    width: f32,
) {
    let status = cx.debug_bounds("activity-status").unwrap();
    assert!(status.left() >= title.right());
    assert!(
        status.right() <= card.right(),
        "failure status fits at {width}"
    );
}

struct Conversation(Entity<SessionView>);
impl Render for Conversation {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

fn event(
    tx: &async_channel::Sender<crate::feed::Followed>,
    seq: u64,
    mut value: serde_json::Value,
) {
    value["seq"] = seq.into();
    value["time"] = "2026-10-18T12:00:00Z".into();
    tx.try_send(crate::feed::Followed::Signal(ev_client::Signal::Event(
        Box::new(serde_json::from_value(value).unwrap()),
    )))
    .unwrap();
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx.debug_bounds(selector).expect(selector);
    cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
    cx.run_until_parked();
    draw(cx);
    cx.run_until_parked();
    draw(cx);
}

#[ev_gui::test]
fn activity_machine_raw_clicks_are_independent_per_call(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let mut panes = crate::layout::Panes::default();
        panes.inspector_open = false;
        cx.set_global(panes);
    });
    let (tx, rx) = async_channel::unbounded();
    let view = cx.new(|cx| {
        SessionView::with_feed(
            "test".into(),
            "activity".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    let raw = (0..2).fold(String::new(), |mut output, i| {
        writeln!(output, "host-{i}\n  offline").unwrap();
        output
    });
    event(
        &tx,
        1,
        json!({"type":"session","session":{"id":"activity","cwd":"/work"}}),
    );
    event(
        &tx,
        2,
        json!({"type":"turn.start","turn_start":{"id":"turn"}}),
    );
    event(
        &tx,
        3,
        json!({"type":"message","message":{"role":"assistant","tool_calls":[
            {"id":"first","name":"machines","arguments":{}},
            {"id":"second","name":"machines","arguments":{}}
        ]}}),
    );
    for (seq, id) in [(4, "first"), (5, "second")] {
        event(
            &tx,
            seq,
            json!({"type":"message","message":{"role":"tool","tool_call_id":id,"text":raw}}),
        );
    }
    event(
        &tx,
        6,
        json!({"type":"turn.end","turn_end":{"id":"turn","status":"done"}}),
    );
    event(&tx, 7, json!({"type":"live","live":{}}));
    cx.run_until_parked();
    view.update(cx, |v, cx| {
        // retain the open turn but turn off tail anchoring before measuring growth.
        v.toggle_turn(0, cx);
        v.toggle_turn(0, cx);
        v.toggle(key(0), cx);
    });
    let (_, cx) = cx.add_window_view(|_, _| Conversation(view.clone()));
    cx.simulate_resize(ev_gui::size(px(720.), px(6000.)));
    cx.run_until_parked();
    draw(cx);
    // the column-width probe notifies after the resize's first layout.
    cx.run_until_parked();
    draw(cx);
    let folded = cx.debug_bounds("activity-tool-0-1").unwrap().top();
    click(cx, "activity-raw-0-0");
    let opened = cx.debug_bounds("activity-tool-0-1").unwrap().top();
    assert!(
        opened > folded + px(50.),
        "raw click opens output independently of full: folded={folded:?}, opened={opened:?}"
    );
    let capped_growth = opened - folded;
    click(cx, "activity-raw-0-0");
    assert_eq!(
        cx.debug_bounds("activity-tool-0-1").unwrap().top(),
        folded,
        "a second click folds raw without folding the machine facts"
    );
    click(cx, "activity-tool-0-1");
    click(cx, "activity-raw-0-1");
    assert_eq!(
        cx.debug_bounds("activity-tool-0-1").unwrap().top(),
        folded,
        "opening the second raw result does not reopen the first"
    );
    click(cx, "activity-raw-0-0");
    assert_eq!(
        cx.debug_bounds("activity-tool-0-1").unwrap().top() - folded,
        capped_growth,
        "each call remembers its own raw fold, not the other call's"
    );
}

struct Commands(Entity<SessionView>);
impl Render for Commands {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(720.)).children((0..2).map(|item| {
            let command = format!("ssh -o BatchMode=yes tokyo 'printf exact-{item}'");
            let tool = call("shell", &command);
            div()
                .debug_selector(move || format!("activity-command-{item}"))
                .child(super::tool(
                    item,
                    key(item),
                    &tool,
                    (
                        &Status::Done,
                        &tools::body(&tool.call, None),
                        None,
                        Shown {
                            expanded: true,
                            full: false,
                            inline: false,
                            live: None,
                        },
                    ),
                    ("test", "/work", None),
                    &self.0,
                ))
        }))
    }
}

#[ev_gui::test]
fn activity_expanded_commands_preserve_transport_and_selections_are_independent(
    cx: &mut TestAppContext,
) {
    let view = session(cx);
    let (_, cx) = cx.add_window_view(|_, _| Commands(view));
    draw(cx);
    for item in [0, 1, 0] {
        let selector = if item == 0 {
            "activity-command-0"
        } else {
            "activity-command-1"
        };
        let card = cx.debug_bounds(selector).unwrap();
        let from = card.origin + ev_gui::point(px(47.), px(39.));
        let to = from + ev_gui::point(px(640.), px(0.));
        cx.simulate_mouse_down(from, MouseButton::Left, ev_gui::Modifiers::default());
        cx.simulate_mouse_move(to, Some(MouseButton::Left), ev_gui::Modifiers::default());
        cx.simulate_mouse_up(to, MouseButton::Left, ev_gui::Modifiers::default());
        cx.simulate_keystrokes("cmd-c");
        let command = format!("ssh -o BatchMode=yes tokyo 'printf exact-{item}'");
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some(command_text(&command))
        );
    }
}

struct RawPreview {
    view: Entity<SessionView>,
    full: bool,
}

impl Render for RawPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let tool = call("machines", "");
        let raw = (0..80).fold(String::new(), |mut output, i| {
            writeln!(output, "raw line {i}").unwrap();
            output
        });
        let machines = [tools::Machine {
            name: "host".into(),
            platform: "Linux/amd64".into(),
            summary: "offline".into(),
        }];
        div()
            .w(px(720.))
            .debug_selector(|| "activity-raw-preview".into())
            .child(super::tool(
                0,
                key(0),
                &tool,
                (
                    &Status::Done,
                    &Body::Text(raw),
                    Some(Listing::Machines {
                        rows: &machines,
                        raw: true,
                    }),
                    Shown {
                        expanded: true,
                        full: self.full,
                        inline: false,
                        live: None,
                    },
                ),
                ("test", "/work", None),
                &self.view,
            ))
    }
}

#[ev_gui::test]
fn activity_raw_true_does_not_bypass_full_false_output_cap(cx: &mut TestAppContext) {
    let view = session(cx);
    let mut heights = Vec::new();
    for full in [false, true] {
        let (_, cx) = cx.add_window_view(|_, _| RawPreview {
            view: view.clone(),
            full,
        });
        cx.simulate_resize(ev_gui::size(px(720.), px(2200.)));
        draw(cx);
        heights.push(cx.debug_bounds("activity-raw-preview").unwrap().size.height);
    }
    assert!(heights[0] < px(450.), "raw preview is compact: {heights:?}");
    assert!(
        heights[1] > heights[0] + px(500.),
        "raw still uses the standard preview until full is set: {heights:?}"
    );
}

struct MachineSelections(Entity<SessionView>);
impl Render for MachineSelections {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let machines = [
            tools::Machine {
                name: "tokyo".into(),
                platform: "Linux/amd64".into(),
                summary: "8 CPUs, 32 GiB RAM".into(),
            },
            tools::Machine {
                name: "xps".into(),
                platform: "Linux/amd64".into(),
                summary: "16 CPUs, 64 GiB RAM".into(),
            },
        ];
        let tool = call("machines", "");
        div().w(px(720.)).child(super::tool(
            0,
            key(0),
            &tool,
            (
                &Status::Done,
                &Body::Text(String::new()),
                Some(Listing::Machines {
                    rows: &machines,
                    raw: false,
                }),
                Shown {
                    expanded: true,
                    full: false,
                    inline: false,
                    live: None,
                },
            ),
            ("test", "/work", None),
            &self.0,
        ))
    }
}

#[ev_gui::test]
fn activity_machine_names_and_resources_copy_independently_across_redraws(cx: &mut TestAppContext) {
    let view = session(cx);
    let (_, cx) = cx.add_window_view(|_, _| MachineSelections(view));
    draw(cx);
    for (selector, expected) in [
        ("activity-machine-name-0", "tokyo"),
        ("activity-machine-name-1", "xps"),
        ("activity-machine-summary-0", "8 CPUs, 32 GiB RAM"),
        ("activity-machine-summary-1", "16 CPUs, 64 GiB RAM"),
        ("activity-machine-name-0", "tokyo"),
        ("activity-machine-summary-0", "8 CPUs, 32 GiB RAM"),
    ] {
        draw(cx);
        let bounds = cx.debug_bounds(selector).unwrap();
        let from = ev_gui::point(bounds.left(), bounds.center().y);
        let to = ev_gui::point(bounds.right(), bounds.center().y);
        cx.simulate_mouse_down(from, MouseButton::Left, ev_gui::Modifiers::default());
        cx.simulate_mouse_move(to, Some(MouseButton::Left), ev_gui::Modifiers::default());
        cx.simulate_mouse_up(to, MouseButton::Left, ev_gui::Modifiers::default());
        draw(cx);
        cx.simulate_keystrokes("cmd-c");
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some(expected.into()),
            "{selector}"
        );
    }
}

struct LongHost(Entity<SessionView>, String);
impl Render for LongHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let tool = call("shell", &self.1);
        div()
            .w(px(360.))
            .debug_selector(|| "activity-long-host".into())
            .child(super::tool(
                0,
                key(0),
                &tool,
                (
                    &Status::Failed("exit 1".into()),
                    &tools::body(&tool.call, None),
                    None,
                    Shown {
                        expanded: false,
                        full: false,
                        inline: false,
                        live: None,
                    },
                ),
                ("test", "/work", None),
                &self.0,
            ))
    }
}

#[ev_gui::test]
fn activity_long_host_yields_to_command_and_exit_status_at_360(cx: &mut TestAppContext) {
    let view = session(cx);
    let (_, cx) =
        cx.add_window_view(|_, _| LongHost(view, format!("ssh {} 'false'", "h".repeat(100))));
    draw(cx);
    let row = cx.debug_bounds("activity-long-host").unwrap();
    let title = cx.debug_bounds("activity-title").unwrap();
    let action = cx.debug_bounds("activity-command-preview").unwrap();
    let host = cx.debug_bounds("activity-shell-host").unwrap();
    let status = cx.debug_bounds("activity-status").unwrap();
    assert_eq!(row.size.width, px(360.));
    assert_eq!(row.size.height, px(24.));
    assert_shell_action_and_host_fit(title, action, host);
    assert!(title.right() <= status.left());
    assert!(status.size.width > px(20.), "exit 1 retains room");
    assert!(status.right() <= row.right());
    assert_within_row_height(row, &[action, host, status]);
}

fn assert_shell_action_and_host_fit(
    title: ev_gui::Bounds<ev_gui::Pixels>,
    action: ev_gui::Bounds<ev_gui::Pixels>,
    host: ev_gui::Bounds<ev_gui::Pixels>,
) {
    assert!(
        action.size.width > px(0.),
        "the command preview stays readable"
    );
    assert!(action.left() >= title.left());
    assert!(action.right() <= host.left());
    assert!(host.size.width > px(0.));
    assert!(host.left() >= title.left());
    assert!(
        host.right() <= title.right(),
        "host child fits its allocated content"
    );
}

fn assert_within_row_height(
    row: ev_gui::Bounds<ev_gui::Pixels>,
    children: &[ev_gui::Bounds<ev_gui::Pixels>],
) {
    for bounds in children {
        assert!(bounds.top() >= row.top());
        assert!(bounds.bottom() <= row.bottom());
    }
}

#[ev_gui::test]
fn activity_short_host_stays_readable_after_a_long_preview(cx: &mut TestAppContext) {
    let view = session(cx);
    let (_, cx) = cx.add_window_view(|_, _| {
        LongHost(view, format!("ssh xps 'printf {}'", "preview".repeat(30)))
    });
    draw(cx);
    let host = cx.debug_bounds("activity-shell-host").unwrap();
    assert!(host.size.width >= px(18.), "xps stays readable: {host:?}");
    let title = cx.debug_bounds("activity-title").unwrap();
    let status = cx.debug_bounds("activity-status").unwrap();
    assert!(host.right() <= title.right());
    assert!(title.right() <= status.left());
}

struct AskPreview(Entity<SessionView>, bool);
impl Render for AskPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mut ask = call("ask", "");
        ask.call.arguments = json!({"questions":[{"question":"Which layout?","hint":"A long context wraps naturally. ".repeat(100),"options":[{"title":"Quiet"}]},{"question":"When?"}]});
        ask.result.as_mut().unwrap().text = "Skipped for new input".into();
        ask.result.as_mut().unwrap().skipped = true;
        let body = tools::body(&ask.call, ask.result.as_ref());
        div()
            .w(px(420.))
            .debug_selector(|| "ask-preview".into())
            .child(super::tool(
                0,
                key(0),
                &ask,
                (
                    &Status::Skipped,
                    &body,
                    None,
                    Shown {
                        expanded: true,
                        full: self.1,
                        inline: false,
                        live: None,
                    },
                ),
                ("test", "/work", None),
                &self.0,
            ))
    }
}

#[ev_gui::test]
fn ask_prose_preview_wraps_and_respects_expansion_limit(cx: &mut TestAppContext) {
    let view = session(cx);
    let mut heights = Vec::new();
    for full in [false, true] {
        let (_, cx) = cx.add_window_view(|_, _| AskPreview(view.clone(), full));
        cx.simulate_resize(ev_gui::size(px(460.), px(2400.)));
        draw(cx);
        heights.push(cx.debug_bounds("ask-preview").unwrap().size.height);
        let title = cx.debug_bounds("activity-title").unwrap();
        let status = cx.debug_bounds("activity-status").unwrap();
        assert!(title.right() <= status.left(), "question yields to status");
    }
    assert!(
        heights[0] < px(450.),
        "compact prose stays bounded: {heights:?}"
    );
    assert!(
        heights[1] > heights[0] + px(400.),
        "full prose expands: {heights:?}"
    );
}
