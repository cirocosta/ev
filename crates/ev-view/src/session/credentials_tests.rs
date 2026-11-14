//! A turn that lacked an API key ends with the connection and its repair,
//! not a clipped error.

use super::*;
use ev_client::Signal;
use serde_json::{Value, json};

const ERROR: &str = "connection local has no API key; save one in the viewer's settings or with PUT /v1/providers/local/credentials";

/// A session on machine `mac` whose only turn ended with `end`.
fn ended(cx: &mut ev_gui::TestAppContext, end: &Value) -> Entity<SessionView> {
    replayed(
        cx,
        vec![
            json!({"type":"session","session":{"id":"s","cwd":"/tmp"}}),
            json!({"type":"turn.start","turn_start":{"id":"t"}}),
            json!({"type":"message","message":{"role":"user","text":"hello"}}),
            json!({"type":"turn.end","turn_end":end}),
        ],
    )
}

/// A session on machine `mac` that replayed `events`.
fn replayed(cx: &mut ev_gui::TestAppContext, events: Vec<Value>) -> Entity<SessionView> {
    cx.new(|cx| {
        let mut view = crate::session::closed_view("mac", "s", cx);
        let mut batch: Vec<_> = events
            .into_iter()
            .enumerate()
            .map(|(index, mut event)| {
                event["seq"] = (index as u64 + 1).into();
                event["time"] = "2026-11-13T12:00:00Z".into();
                event
            })
            .collect();
        // the replay's end opens the turns, as for a reader.
        batch.push(json!({"type":"live","live":{},"time":"2026-11-13T12:00:00Z"}));
        view.apply(
            batch
                .into_iter()
                .map(|event| {
                    Followed::Signal(Signal::Event(Box::new(
                        serde_json::from_value(event).unwrap(),
                    )))
                })
                .collect(),
            cx,
        );
        view
    })
}

struct Feed(Entity<SessionView>);

impl Render for Feed {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.0.read(cx).transcript_list(&self.0, cx))
    }
}

/// Draws the feed of `view` in a narrow window.
fn draw<'a>(
    view: &Entity<SessionView>,
    cx: &'a mut ev_gui::TestAppContext,
) -> &'a mut ev_gui::VisualTestContext {
    let view = view.clone();
    let (_, cx) = cx.add_window_view(|_, _| Feed(view));
    cx.simulate_resize(ev_gui::size(px(380.), px(700.)));
    cx.update(|window, cx| window.draw(cx).clear());
    cx
}

#[ev_gui::test]
fn a_missing_key_end_names_the_connection_and_offers_its_settings(cx: &mut ev_gui::TestAppContext) {
    let view = ended(
        cx,
        &json!({"id":"t","status":"error","reason":"credentials","connection":"local","error":ERROR}),
    );
    let cx = draw(&view, cx);
    let column = cx.debug_bounds("transcript-column").unwrap();
    // the title names the connection, whole, inside the reading column.
    let title = cx
        .debug_bounds("missing-key-local")
        .expect("the end names the connection");
    assert!(title.size.height > px(0.) && title.right() <= column.right());
    let action = cx
        .debug_bounds("open-connection-settings")
        .expect("the end offers the settings");
    assert!(action.right() <= column.right());
    // the row above says it: no clipped copy of the error follows.
    assert!(cx.debug_bounds("turn-end-error").is_none());
}

#[ev_gui::test]
fn other_failed_ends_keep_their_error_line(cx: &mut ev_gui::TestAppContext) {
    for end in [
        json!({"id":"t","status":"error","error":"provider is logged out; select credentials"}),
        // a reason without its connection has nothing to open.
        json!({"id":"t","status":"error","reason":"credentials","error":ERROR}),
    ] {
        let view = ended(cx, &end);
        let cx = draw(&view, cx);
        assert!(cx.debug_bounds("turn-end-error").is_some());
        assert!(cx.debug_bounds("open-connection-settings").is_none());
    }
}

#[ev_gui::test]
fn the_action_asks_for_the_settings_of_that_connection(cx: &mut ev_gui::TestAppContext) {
    let view = ended(
        cx,
        &json!({"id":"t","status":"error","reason":"credentials","connection":"local","error":ERROR}),
    );
    let asked = Rc::new(RefCell::new(Vec::new()));
    cx.update(|cx| {
        let asked = asked.clone();
        cx.subscribe(&view, move |_, request: &OpenConnectionSettings, _| {
            asked.borrow_mut().push(request.clone());
        })
        .detach();
    });
    let cx = draw(&view, cx);
    let action = cx.debug_bounds("open-connection-settings").unwrap();
    cx.simulate_click(action.center(), ev_gui::Modifiers::default());
    cx.run_until_parked();
    // the session's machine, since each machine has its own connections.
    assert_eq!(
        *asked.borrow(),
        [OpenConnectionSettings {
            machine: "mac".into(),
            connection: "local".into(),
        }]
    );
}

/// `/compact` makes its provider first, so it meets the missing key too.
#[ev_gui::test]
fn a_compact_request_without_a_key_offers_the_settings(cx: &mut ev_gui::TestAppContext) {
    let view = replayed(
        cx,
        vec![
            json!({"type":"session","session":{"id":"s","cwd":"/tmp"}}),
            json!({"type":"input","input":{"id":"c","mode":"queue","compact":true}}),
            json!({"type":"turn.start","turn_start":{"id":"t"}}),
            json!({"type":"discard","discard":{"input":"c","reason":ev_protocol::COMPACT_REQUESTED}}),
            json!({"type":"turn.end","turn_end":{"id":"t","status":"error","reason":"credentials","connection":"local","error":ERROR}}),
        ],
    );
    let asked = Rc::new(RefCell::new(Vec::new()));
    cx.update(|cx| {
        let asked = asked.clone();
        cx.subscribe(&view, move |_, request: &OpenConnectionSettings, _| {
            asked.borrow_mut().push(request.clone());
        })
        .detach();
    });
    let cx = draw(&view, cx);
    assert!(cx.debug_bounds("compact-requested").is_some());
    // no compaction ran, so none failed: the end is the missing key's.
    assert!(cx.debug_bounds("compaction-error").is_none());
    assert!(cx.debug_bounds("missing-key-local").is_some());
    let action = cx
        .debug_bounds("open-connection-settings")
        .expect("the end offers the settings");
    cx.simulate_click(action.center(), ev_gui::Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        *asked.borrow(),
        [OpenConnectionSettings {
            machine: "mac".into(),
            connection: "local".into(),
        }]
    );
    view.read_with(cx, |view, _| {
        let Some(ev_protocol::Entry::Turn(turn)) = view.transcript.entries.last() else {
            panic!("the turn of the request");
        };
        assert_eq!(view.compaction_failure_shape(turn), 0);
    });
}
