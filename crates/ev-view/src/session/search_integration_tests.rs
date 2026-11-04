use super::*;
use ev_gui::{TestAppContext, VisualTestContext};
use serde_json::{Value, json};
use std::time::Duration;

struct Host(Entity<SessionView>, Option<Pixels>);
impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .on_action(cx.listener(|host, action: &FindFeed, window, cx| {
                host.0
                    .update(cx, |view, cx| view.find_feed(action, window, cx));
            }))
            .size_full()
            .when_some(self.1, ev_gui::Styled::h)
            .overflow_hidden()
            .child(self.0.clone())
    }
}

fn apply(view: &mut SessionView, cx: &mut Context<SessionView>, mut value: Value) {
    value["seq"] = (view.transcript.state.last_seq + 1).into();
    value["time"] = "2026-10-23T10:00:00Z".into();
    view.apply(
        vec![Followed::Signal(ev_client::Signal::Event(Box::new(
            serde_json::from_value(value).unwrap(),
        )))],
        cx,
    );
}

fn session(cx: &mut TestAppContext) -> (Entity<SessionView>, &mut VisualTestContext) {
    session_sized(cx, None)
}

fn session_sized(
    cx: &mut TestAppContext,
    height: Option<Pixels>,
) -> (Entity<SessionView>, &mut VisualTestContext) {
    cx.update(|cx| {
        cx.bind_keys(crate::editor::bindings());
        cx.bind_keys(search_bindings());
    });
    let view = cx.new(|cx| {
        let (_, rx) = async_channel::unbounded();
        let mut view = SessionView::with_feed("machine".into(), "search".into(), crate::bench_client(), crate::subagent::Clients::default(), rx, cx);
        for event in [
            json!({"type":"session","session":{"id":"search","cwd":"/w","settings":{"model":"m","permissions":"full-access"}}}),
            json!({"type":"turn.start","turn_start":{"id":"t1"}}),
            json!({"type":"message","message":{"role":"user","text":"Check the frame costs."}}),
            json!({"type":"message","message":{"role":"assistant","text":"Keep **allocations** out of ordinary frames."}}),
            json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"c1","name":"shell","arguments":{"command":"make view-perf","action":"run"}}]}}),
            json!({"type":"message","message":{"role":"tool","tool_call_id":"c1","text":"allocations: 250 per frame, unchanged"}}),
            json!({"type":"turn.end","turn_end":{"id":"t1","status":"done"}}),
            json!({"type":"turn.start","turn_start":{"id":"t2"}}),
            json!({"type":"message","message":{"role":"user","text":"Did allocations change?"}}),
            json!({"type":"message","message":{"role":"assistant","text":"The counters match the base."}}),
            json!({"type":"turn.end","turn_end":{"id":"t2","status":"done"}}),
            json!({"type":"live","live":{}}),
        ] { apply(&mut view, cx, event); }
        view.editor.update(cx, |editor, cx| editor.set_text("Draft first line\nsecond line", cx));
        view.at_tail.set(false);
        view.list.scroll_to(ev_gui::ListOffset::default());
        view
    });
    let (_, cx) = cx.add_window_view(|_, _| Host(view.clone(), height));
    cx.simulate_resize(ev_gui::size(px(1000.), px(700.)));
    cx.update(|window, cx| view.read(cx).focus_box(window, cx));
    frame(cx);
    (view, cx)
}

fn frame(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(16));
    cx.update(|window, cx| window.draw(cx).clear());
    cx.run_until_parked();
}

fn settle(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    for _ in 0..1000 {
        frame(cx);
        let ready = view.read_with(cx, |view, _| {
            view.feed_search.as_ref().is_none_or(|state| {
                state.results.as_ref().is_some_and(|results| {
                    results.accepts(view.search_generation, state.sources.revision())
                })
            })
        });
        if ready {
            for _ in 0..6 {
                frame(cx);
            }
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("search did not settle");
}

fn find(view: &Entity<SessionView>, cx: &mut VisualTestContext, query: &str) {
    cx.simulate_keystrokes("cmd-f");
    cx.simulate_input(query);
    settle(view, cx);
}

#[ev_gui::test]
fn deferred_search_reveal_yields_to_new_scroll_intent(cx: &mut TestAppContext) {
    let (view, cx) = session(cx);
    find(&view, cx, "allocations");
    let before = view.read_with(cx, |view, _| view.list.logical_scroll_top());
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let mut bounds = view.list.viewport_bounds();
            bounds.origin.y += px(500.);
            let state = view.feed_search.as_mut().unwrap();
            state.reveal.set(Some(bounds));
            state.pending_reveal = true;
            view.search_reveal_attempts = 0;
            view.prepare_search_reveal(window, cx);
            // manual input can arrive before the deferred reveal runs.
            view.scroll_intent_generation
                .set(view.scroll_intent_generation.get().wrapping_add(1));
        });
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        let after = view.list.logical_scroll_top();
        assert_eq!(
            (after.item_ix, after.offset_in_item),
            (before.item_ix, before.offset_in_item)
        );
        assert_eq!(view.search_reveal_attempts, 0, "stale reveal must not run");
        assert!(!view.feed_search.as_ref().unwrap().pending_reveal);
    });
}

#[ev_gui::test]
fn feed_search_native_navigation_reveals_folded_tool_and_preserves_draft(cx: &mut TestAppContext) {
    let (view, cx) = session(cx);
    let original = view.read_with(cx, |view, _| view.editor.entity_id());
    find(&view, cx, "allocations");
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.feed_search
                .as_ref()
                .unwrap()
                .results
                .as_ref()
                .unwrap()
                .hits
                .len(),
            3
        );
        assert_eq!(
            view.search_hit().unwrap().document.kind,
            search::Kind::Assistant
        );
    });
    cx.simulate_keystrokes("enter");
    settle(&view, cx);
    cx.simulate_keystrokes("n");
    settle(&view, cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.search_hit().unwrap().document.kind, search::Kind::Tool);
        assert_eq!(view.editor.entity_id(), original);
        assert_eq!(view.editor.read(cx).text(), "Draft first line\nsecond line");
        assert_eq!(view.sending, [] as [ev_protocol::Input; 0]);
        assert!(!view.at_tail.get());
    });
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    assert!(cx.debug_bounds("search-tool-window").is_some());
    cx.simulate_keystrokes("n n");
    settle(&view, cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.feed_search.as_ref().unwrap().active, Some(0));
    });
    cx.simulate_keystrokes("shift-n");
    settle(&view, cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.feed_search.as_ref().unwrap().active, Some(2));
    });
}

#[ev_gui::test]
fn feed_search_cancel_edit_restores_decorated_committed_match(cx: &mut TestAppContext) {
    let (view, cx) = session(cx);
    find(&view, cx, "allocations");
    cx.simulate_keystrokes("enter n");
    settle(&view, cx);
    cx.simulate_keystrokes("/");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("absent");
    settle(&view, cx);
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.feed_search
                .as_ref()
                .unwrap()
                .results
                .as_ref()
                .unwrap()
                .hits
                .len(),
            0
        );
    });
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    assert!(
        cx.debug_bounds("search-tool-window").is_some(),
        "unmatched preview keeps the original tool context"
    );
    cx.simulate_keystrokes("escape");
    settle(&view, cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.search_hit().unwrap().document.kind, search::Kind::Tool);
        assert_eq!(view.feed_search.as_ref().unwrap().active, Some(1));
    });
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    assert!(cx.debug_bounds("search-tool-window").is_some());
}

#[ev_gui::test]
fn feed_search_exit_restores_folds_and_does_not_capture_temporary_reading(cx: &mut TestAppContext) {
    let (view, cx) = session(cx);
    let before = view.read_with(cx, |view, _| {
        (view.folds.clone(), view.list.logical_scroll_top())
    });
    find(&view, cx, "allocations");
    cx.simulate_keystrokes("enter n");
    settle(&view, cx);
    view.read_with(cx, |view, cx| {
        let (local, draft) = view.capture_local(cx);
        assert_eq!(local.folds, before.0);
        assert_eq!(local.row, before.1.item_ix);
        assert_eq!(draft, "Draft first line\nsecond line");
    });
    cx.simulate_keystrokes("escape");
    settle(&view, cx);
    for _ in 0..6 {
        frame(cx);
    }
    view.read_with(cx, |view, cx| {
        assert!(view.feed_search.is_none());
        assert_eq!(view.folds, before.0);
        assert_eq!(view.list.logical_scroll_top().item_ix, before.1.item_ix);
        assert_eq!(
            view.list.logical_scroll_top().offset_in_item,
            before.1.offset_in_item
        );
        assert_eq!(view.editor.read(cx).text(), "Draft first line\nsecond line");
    });
}

#[ev_gui::test]
fn feed_search_live_append_keeps_the_reading_position_and_match(cx: &mut TestAppContext) {
    let (view, cx) = session(cx);
    find(&view, cx, "allocations");
    cx.simulate_keystrokes("enter n");
    settle(&view, cx);
    let before = view.read_with(cx, |view, _| {
        (view.list.logical_scroll_top(), view.search_hit().cloned())
    });
    view.update(cx, |view, cx| {
        apply(
            view,
            cx,
            json!({"type":"turn.start","turn_start":{"id":"t3"}}),
        );
        apply(
            view,
            cx,
            json!({"type":"message","message":{"role":"user","text":"A newly appended message."}}),
        );
        apply(
            view,
            cx,
            json!({"type":"message","message":{"role":"assistant","text":"New content arrived."}}),
        );
        apply(
            view,
            cx,
            json!({"type":"turn.end","turn_end":{"id":"t3","status":"done"}}),
        );
    });
    settle(&view, cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.list.logical_scroll_top().item_ix, before.0.item_ix);
        assert_eq!(
            view.list.logical_scroll_top().offset_in_item,
            before.0.offset_in_item
        );
        assert_eq!(view.search_hit(), before.1.as_ref());
        assert!(!view.at_tail.get());
    });
}

#[ev_gui::test]
fn feed_search_ordinary_composer_focus_does_not_pause_following(cx: &mut TestAppContext) {
    let (view, cx) = session(cx);
    view.update(cx, |view, cx| {
        view.at_tail.set(true);
        view.leave_feed_search(cx);
        assert!(view.at_tail.get());
    });
}

#[test]
fn feed_search_stream_identity_survives_final_message() {
    let document = search::DocumentId {
        entry: 4,
        item: 2,
        kind: search::Kind::Stream,
    };
    let active = search::Hit {
        document,
        leaf: 2,
        block: 2,
        range: 12..18,
    };
    let mut replacement = active.clone();
    replacement.document.kind = search::Kind::Assistant;
    let results = search::Results {
        generation: 2,
        revision: 3,
        query: search::Query::new("needle"),
        hits: vec![
            search::Hit {
                document: search::DocumentId {
                    entry: 0,
                    item: 0,
                    kind: search::Kind::User,
                },
                leaf: 0,
                block: 0,
                range: 0..6,
            },
            replacement,
        ],
        capped: false,
    };
    assert_eq!(results.retain_active(Some(&active)), Some(1));
}

#[test]
fn feed_search_generated_continuation_payload_is_not_visible_prose() {
    let source = format!("{}invisible-protocol-text", crate::jev::RESUME);
    assert_eq!(
        search_text::parse(search::Kind::User, &source),
        [] as [search::Leaf; 0]
    );
}

#[ev_gui::test]
fn feed_search_reveals_a_deep_warmed_answer_block(cx: &mut TestAppContext) {
    let (view, cx) = session(cx);
    let source = format!(
        "{}\n```rust\nlet deep_target = 42;\n```\n\n{}",
        "A paragraph before the target.\n\n".repeat(350),
        "A paragraph after the target.\n\n".repeat(100)
    );
    view.update(cx, |view, cx| {
        apply(
            view,
            cx,
            json!({"type":"turn.start","turn_start":{"id":"long"}}),
        );
        apply(
            view,
            cx,
            json!({"type":"message","message":{"role":"user","text":"Inspect a long answer."}}),
        );
        apply(
            view,
            cx,
            json!({"type":"message","message":{"role":"assistant","text":source}}),
        );
        apply(
            view,
            cx,
            json!({"type":"turn.end","turn_end":{"id":"long","status":"done"}}),
        );
        view.reveal((2, 1), cx);
    });
    for _ in 0..8 {
        frame(cx);
    }
    find(&view, cx, "deep_target");
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    view.read_with(cx, |view, _| {
        let state = view.feed_search.as_ref().unwrap();
        assert_eq!(state.results.as_ref().unwrap().hits.len(), 1);
        assert!(view.search_hit().unwrap().block >= 350);
        let bounds = state.reveal.get().expect("active text received layout");
        assert!(
            bounds.top() >= px(0.) && bounds.bottom() <= px(580.),
            "{bounds:?}"
        );
    });
}

#[ev_gui::test]
fn feed_search_reveals_original_tool_text_past_normal_caps(cx: &mut TestAppContext) {
    let (view, cx) = session(cx);
    let source = format!(
        "{} distant-世界-target {}",
        "x".repeat(80_000),
        "z".repeat(50_000)
    );
    view.update(cx, |view, cx| {
        apply(view, cx, json!({"type":"turn.start","turn_start":{"id":"raw"}}));
        apply(view, cx, json!({"type":"message","message":{"role":"user","text":"Inspect the long raw output."}}));
        apply(view, cx, json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"raw-call","name":"shell","arguments":{"command":"bounded fixture","action":"run"}}]}}));
        apply(view, cx, json!({"type":"message","message":{"role":"tool","tool_call_id":"raw-call","text":source}}));
        apply(view, cx, json!({"type":"turn.end","turn_end":{"id":"raw","status":"done"}}));
    });
    find(&view, cx, "distant-世界-target");
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    view.read_with(cx, |view, _| {
        let state = view.feed_search.as_ref().unwrap();
        let hit = view.search_hit().unwrap();
        assert!(hit.range.start > 80_000);
        let bounds = state.reveal.get().expect("raw match received layout");
        assert!(
            bounds.top() >= px(0.) && bounds.bottom() <= px(580.),
            "{bounds:?}"
        );
        let texts = crate::selection::drawn(&crate::cards::hashed(
            "search-tool-output",
            Key::top(hit.document.entry, hit.document.item),
        ))
        .unwrap();
        assert!(texts.iter().map(|(text, _)| text.len()).sum::<usize>() <= search::EXCERPT_BYTES);
        assert!(
            texts
                .iter()
                .any(|(text, _)| text.contains("distant-世界-target"))
        );
    });
}

#[ev_gui::test]
fn feed_search_keeps_a_stream_occurrence_when_the_message_lands(cx: &mut TestAppContext) {
    let (view, cx) = session(cx);
    let text = "Streaming allocations one.\n\nAnother allocations two.";
    view.update(cx, |view, cx| {
        apply(
            view,
            cx,
            json!({"type":"turn.start","turn_start":{"id":"stream"}}),
        );
        apply(
            view,
            cx,
            json!({"type":"message","message":{"role":"user","text":"Trace the running answer."}}),
        );
        apply(
            view,
            cx,
            json!({"type":"text","text":{"turn":"stream","offset":0,"delta":text}}),
        );
    });
    find(&view, cx, "allocations");
    cx.simulate_keystrokes("enter");
    settle(&view, cx);
    cx.simulate_keystrokes("n n n n");
    settle(&view, cx);
    let before = view.read_with(cx, |view, _| view.search_hit().cloned().unwrap());
    assert_eq!(before.document.kind, search::Kind::Stream);
    view.update(cx, |view, cx| {
        apply(
            view,
            cx,
            json!({"type":"message","message":{"role":"assistant","text":text}}),
        );
        apply(
            view,
            cx,
            json!({"type":"turn.end","turn_end":{"id":"stream","status":"done"}}),
        );
    });
    settle(&view, cx);
    view.read_with(cx, |view, _| {
        let hit = view.search_hit().unwrap();
        assert_eq!(hit.document.kind, search::Kind::Assistant);
        assert_eq!(
            (hit.document.entry, hit.document.item, hit.leaf, &hit.range),
            (
                before.document.entry,
                before.document.item,
                before.leaf,
                &before.range
            )
        );
    });
}

#[ev_gui::test]
fn feed_search_caps_query_input_before_layout(cx: &mut TestAppContext) {
    let (view, cx) = session(cx);
    find(&view, cx, &"x".repeat(5000));
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.feed_search
                .as_ref()
                .unwrap()
                .editor
                .read(cx)
                .text()
                .len(),
            search::QUERY_BYTES
        );
        assert_eq!(view.editor.read(cx).text(), "Draft first line\nsecond line");
    });
}

#[ev_gui::test]
fn feed_search_live_updates_do_not_cancel_a_pending_reading_restore(cx: &mut TestAppContext) {
    let (view, cx) = session(cx);
    find(&view, cx, "allocations");
    cx.simulate_keystrokes("enter n");
    settle(&view, cx);
    let before = view.read_with(cx, |view, _| {
        (view.folds.clone(), view.list.logical_scroll_top())
    });
    cx.simulate_keystrokes("cmd-f cmd-a");
    cx.simulate_input("counters");
    settle(&view, cx);
    cx.update(|window, cx| view.update(cx, |view, cx| {
        view.cancel_feed_search(cx);
        assert!(view.search_restore.is_some());
        apply(view, cx, json!({"type":"turn.start","turn_start":{"id":"restore-race"}}));
        assert!(view.search_restore.is_some());
        view.prepare_search(window, cx);
        apply(view, cx, json!({"type":"message","message":{"role":"user","text":"Concurrent appended content."}}));
    }));
    settle(&view, cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.folds, before.0);
        assert_eq!(view.list.logical_scroll_top().item_ix, before.1.item_ix);
        assert_eq!(
            view.list.logical_scroll_top().offset_in_item,
            before.1.offset_in_item
        );
        assert_eq!(view.search_hit().unwrap().document.kind, search::Kind::Tool);
    });
}

#[ev_gui::test]
fn feed_search_review_payload_keeps_literal_backticks_and_reveals_the_hit(cx: &mut TestAppContext) {
    let (view, cx) = session(cx);
    let text = format!(
        "{}Literal `review_target` in the text sent.",
        "Review context.\n".repeat(80)
    );
    view.update(cx, |view, cx| {
        apply(view, cx, json!({"type":"input","input":{"id":"review","text":text,"mode":"queue","review":{"summary":"Inspect a review.","comments":[{"kind":"prompt","anchor":"p0","quote":"Check","comment":"Inspect."}]}}}));
        apply(view, cx, json!({"type":"turn.start","turn_start":{"id":"review-turn"}}));
        apply(view, cx, json!({"type":"message","message":{"role":"user","input":"review","text":text}}));
        apply(view, cx, json!({"type":"turn.end","turn_end":{"id":"review-turn","status":"done"}}));
    });
    find(&view, cx, "`review_target`");
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.search_hit().unwrap().document.kind,
            search::Kind::Review
        );
        let bounds = view.feed_search.as_ref().unwrap().reveal.get().unwrap();
        assert!(
            bounds.top() >= px(0.) && bounds.bottom() <= px(580.),
            "{bounds:?}"
        );
    });
}

#[ev_gui::test]
fn feed_search_warmed_diagram_source_keeps_leaf_ids_and_restores_copy(cx: &mut TestAppContext) {
    let (view, cx) = session(cx);
    let source = format!(
        "```mermaid\nflowchart LR\nA-->B\n```\n\n{}diagram_target\n\n{}",
        "Context paragraph.\n\n".repeat(80),
        "Following paragraph.\n\n".repeat(40)
    );
    let key = Key {
        entry: 2,
        item: 1,
        call: None,
    };
    let blocks = crate::markdown::parse(&source);
    let crate::markdown::Block::Diagram { hash, .. } = blocks[0] else {
        panic!("fixture must start with a diagram");
    };
    view.update(cx, |view, cx| {
        apply(view, cx, json!({"type":"turn.start","turn_start":{"id":"diagram-copy"}}));
        apply(view, cx, json!({"type":"message","message":{"role":"user","text":"Inspect a diagram and a long answer."}}));
        apply(view, cx, json!({"type":"message","message":{"role":"assistant","text":source}}));
        apply(view, cx, json!({"type":"turn.end","turn_end":{"id":"diagram-copy","status":"done"}}));
        view.folds.open.insert(2); view.folds.sources.insert((key, hash)); view.relayout(false);
        let row = view.rows.iter().position(|(row, _)| *row == super::Row::Item(2,1)).unwrap();
        view.list.scroll_to(ev_gui::ListOffset { item_ix: row, offset_in_item: px(0.) }); cx.notify();
    });
    settle(&view, cx);
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    let id = crate::cards::hashed("answer-selection", key);
    let before = crate::selection::drawn(&id).unwrap();
    assert!(
        before
            .iter()
            .any(|(text, _)| text.as_ref().contains("flowchart LR"))
    );
    find(&view, cx, "diagram_target");
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    let leaf = view.read_with(cx, |view, _| view.search_hit().unwrap().leaf);
    let during = crate::selection::drawn(&id).unwrap();
    assert_eq!(during[leaf].0.as_ref(), "diagram_target");
    cx.simulate_keystrokes("escape");
    settle(&view, cx);
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    assert_eq!(crate::selection::drawn(&id).unwrap(), before);
}

#[ev_gui::test]
fn feed_search_centers_in_the_pane_not_the_whole_window(cx: &mut TestAppContext) {
    let (view, cx) = session_sized(cx, Some(px(320.)));
    let source = format!(
        "{}split_target\n\n{}",
        "Before the target.\n\n".repeat(70),
        "After the target.\n\n".repeat(30)
    );
    view.update(cx, |view, cx| {
        apply(view, cx, json!({"type":"turn.start","turn_start":{"id":"split"}}));
        apply(view, cx, json!({"type":"message","message":{"role":"user","text":"Inspect a long answer in a short pane."}}));
        apply(view, cx, json!({"type":"message","message":{"role":"assistant","text":source}}));
        apply(view, cx, json!({"type":"turn.end","turn_end":{"id":"split","status":"done"}}));
    });
    find(&view, cx, "split_target");
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    view.read_with(cx, |view, _| {
        let viewport = view.list.viewport_bounds();
        let bounds = view
            .feed_search
            .as_ref()
            .unwrap()
            .reveal
            .get()
            .expect("target has layout");
        assert!(viewport.size.height < px(320.));
        assert!(
            bounds.top() >= viewport.top() && bounds.bottom() <= viewport.bottom(),
            "hit {bounds:?}, pane {viewport:?}"
        );
    });
}

#[ev_gui::test]
fn files_shortcut_leaves_search_before_toggling_files(cx: &mut TestAppContext) {
    let (view, cx) = session(cx);
    cx.update(|_, cx| crate::shortcuts::init(cx));
    frame(cx);
    let original = view.read_with(cx, |view, cx| view.editor.read(cx).text().to_owned());
    for confirmed in [false, true] {
        find(&view, cx, "allocations");
        if confirmed {
            cx.simulate_keystrokes("enter");
            frame(cx);
        }
        let before = cx.update(|_, cx| crate::layout::Panes::of(cx).inspector_open);
        cx.simulate_keystrokes("cmd-e");
        frame(cx);
        cx.update(|window, cx| {
            let view = view.read(cx);
            assert!(view.feed_search.is_none(), "Cmd-E must leave search");
            assert_eq!(view.editor.read(cx).text(), original);
            assert!(ev_gui::Focusable::focus_handle(&view.editor, cx).is_focused(window));
            assert_eq!(crate::layout::Panes::of(cx).inspector_open, before);
        });
    }
    cx.simulate_keystrokes("cmd-e");
    frame(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.exploring.files);
        assert!(crate::layout::Panes::of(cx).inspector_open);
    });
}
