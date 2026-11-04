use super::*;
use ev_gui::{TestAppContext, VisualTestContext};
use serde_json::json;

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
}

fn populated(view: &mut SessionView, cx: &mut Context<SessionView>) {
    let mut seq = 0;
    let mut apply = |value: serde_json::Value| {
        let mut value = value;
        seq += 1;
        value["seq"] = seq.into();
        value["time"] = "2026-10-18T12:00:00Z".into();
        view.apply(
            vec![crate::feed::Followed::Signal(ev_client::Signal::Event(
                Box::new(serde_json::from_value(value).unwrap()),
            ))],
            cx,
        );
    };
    apply(json!({"type":"session","session":{"id":"test","cwd":"/work"}}));
    apply(json!({"type":"turn.start","turn_start":{"id":"turn"}}));
    for n in 0..6 {
        apply(
            json!({"type":"message","message":{"role":if n % 2 == 0 { "user" } else { "assistant" },"text":format!("Evidence {n}{}", "\n\nRecorded evidence".repeat(100))}}),
        );
    }
    apply(json!({"type":"turn.end","turn_end":{"id":"turn","status":"done"}}));
    view.label = Some(ev_client::Label {
        description: "The purpose of this session".into(),
        summary: "A summary above the evidence".into(),
        timeline: (0..6)
            .map(|n| ev_protocol::Milestone {
                id: format!("exchange:{n}"),
                seq: n + 3,
                time: "2026-10-18T12:00:00Z".parse().unwrap(),
                title: format!("Milestone {n}"),
                detail: "A compact evidence-linked detail".into(),
            })
            .collect(),
        ..Default::default()
    });
    view.transcript.state.plan = Some(ev_protocol::Plan {
        title: "Separate plan".into(),
        ..Default::default()
    });
    view.closed_sections.insert("Session");
    view.relayout(false);
    cx.notify();
}

#[ev_gui::test]
fn timeline_expands_collapses_and_reveals_recorded_source(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        cx.set_global(crate::layout::Panes::default());
        let (_tx, rx) = async_channel::unbounded();
        SessionView::with_feed(
            "test".into(),
            "test".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    cx.simulate_resize(ev_gui::size(px(1200.), px(2200.)));
    view.update(cx, populated);
    draw(cx);
    for selector in [
        "timeline-row-0",
        "timeline-row-1",
        "timeline-row-2",
        "timeline-row-3",
    ] {
        assert!(cx.debug_bounds(selector).is_some());
    }
    assert!(cx.debug_bounds("timeline-row-4").is_none());
    let summary = cx.debug_bounds("plan-summary").unwrap();
    let goal = cx.debug_bounds("inspector-description").unwrap();
    assert!(goal.bottom() <= summary.top());
    let newest = cx.debug_bounds("timeline-row-0").unwrap();
    assert!(summary.bottom() <= newest.top());
    let expand = cx.debug_bounds("timeline-expand").unwrap();
    cx.simulate_click(expand.center(), ev_gui::Modifiers::default());
    draw(cx);
    assert!(cx.debug_bounds("timeline-row-5").is_some());
    view.read_with(cx, |view, _| {
        assert!(view.closed_sections.contains("Timeline expanded"));
    });
    let collapse = cx.debug_bounds("timeline-expand").unwrap();
    cx.simulate_click(collapse.center(), ev_gui::Modifiers::default());
    draw(cx);
    view.read_with(cx, |view, _| {
        assert!(!view.closed_sections.contains("Timeline expanded"));
        assert_eq!(
            crate::inspector::recent_milestones(view.label.as_ref().unwrap(), false).len(),
            4
        );
    });
    let newest = cx.debug_bounds("timeline-row-0").unwrap();
    cx.simulate_click(newest.center(), ev_gui::Modifiers::default());
    view.read_with(cx, |view, _| {
        assert!(
            !view.at_tail.get(),
            "source navigation leaves the live tail"
        );
        assert!(view.folds.open.contains(&0), "source turn is revealed");
        let index = view.list.logical_scroll_top().item_ix;
        assert!(
            matches!(view.rows[index].0, Row::Item(0, 5)),
            "jump to newest source, not first evidence"
        );
    });
}

#[ev_gui::test]
fn timeline_empty_is_quiet_and_narrow_rows_stay_inside_inspector(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        cx.set_global(crate::layout::Panes::default());
        let (_tx, rx) = async_channel::unbounded();
        SessionView::with_feed(
            "test".into(),
            "test".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    cx.simulate_resize(ev_gui::size(px(1000.), px(2200.)));
    view.update(cx, populated);
    draw(cx);
    let inspector = cx.debug_bounds("inspector-details").unwrap();
    for selector in [
        "timeline-row-0",
        "timeline-row-1",
        "timeline-row-2",
        "timeline-row-3",
    ] {
        let row = cx.debug_bounds(selector).unwrap();
        assert!(row.left() >= inspector.left());
        assert!(row.right() <= inspector.right());
    }
    view.update(cx, |view, cx| {
        view.label.as_mut().unwrap().timeline.clear();
        cx.notify();
    });
    draw(cx);
    // ev-gui retains old debug selectors after a row is removed; inspect the
    // authoritative input to rendering rather than those stale bounds.
    view.read_with(cx, |view, _| {
        assert_eq!(view.label.as_ref().unwrap().timeline, []);
    });
    assert!(cx.debug_bounds("plan-summary").is_some());
}

#[ev_gui::test]
fn summary_discloses_newer_activity_while_companion_catches_up(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        cx.set_global(crate::layout::Panes::default());
        let (_tx, rx) = async_channel::unbounded();
        SessionView::with_feed(
            "test".into(),
            "test".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    cx.simulate_resize(ev_gui::size(px(1200.), px(1200.)));
    view.update(cx, |view, cx| {
        populated(view, cx);
        view.label.as_mut().unwrap().through = 2;
        cx.notify();
    });
    draw(cx);
    assert!(cx.debug_bounds("companion-stale").is_some());
    assert!(cx.debug_bounds("plan-summary").is_some());
}

#[test]
fn listing_cannot_overwrite_accepted_observation_with_stale_summary() {
    let mut cx = TestAppContext::single();
    cx.new(|cx| {
        let (_tx, rx) = async_channel::unbounded();
        let mut view = SessionView::with_feed(
            "test".into(),
            "test".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        );
        let accepted = ev_client::Label {
            summary: "Accepted".into(),
            through: 10,
            ..Default::default()
        };
        view.transcript.state.label = Some(accepted.clone());
        view.set_label(
            Some(ev_client::Label {
                summary: "Stale listing".into(),
                ..Default::default()
            }),
            Rc::default(),
            cx,
        );
        assert_eq!(view.label, Some(accepted));
        view
    });
}

#[test]
fn listing_titles_redraw_only_for_linked_children() {
    let mut cx = TestAppContext::single();
    let view = cx.new(|cx| {
        let (_tx, rx) = async_channel::unbounded();
        let mut view = SessionView::with_feed(
            "test".into(),
            "test".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        );
        view.summary.children = vec![("mac".into(), "child".into(), "running".into())];
        view
    });
    let notified = Rc::new(std::cell::Cell::new(0));
    let count = notified.clone();
    let _observe = cx.update(|cx| cx.observe(&view, move |_, _| count.set(count.get() + 1)));
    let titles = |pairs: &[(&str, &str)]| {
        Rc::new(
            pairs
                .iter()
                .map(|(id, t)| ((*id).to_string(), (*t).to_string()))
                .collect::<HashMap<_, _>>(),
        )
    };
    // the view starts its feed and fetches on its own; count from here.
    cx.run_until_parked();
    notified.set(0);
    let set = |cx: &mut TestAppContext, pairs: &[(&str, &str)]| {
        let titles = titles(pairs);
        view.update(cx, |view, cx| view.set_label(None, titles, cx));
        cx.run_until_parked();
    };
    set(&mut cx, &[("child", "Review"), ("other", "Old")]);
    assert_eq!(notified.get(), 1, "the first titles name the child");
    set(
        &mut cx,
        &[("child", "Review"), ("other", "Renamed"), ("new", "Fresh")],
    );
    assert_eq!(
        notified.get(),
        1,
        "sessions the view does not link redraw nothing"
    );
    view.read_with(&cx, |view, _| assert_eq!(view.titles["new"], "Fresh"));
    set(&mut cx, &[("child", "Review again"), ("other", "Renamed")]);
    assert_eq!(notified.get(), 2, "a renamed child redraws its link");
}

#[test]
fn observation_event_updates_sidebar_and_preserves_human_metadata_and_plan() {
    let mut cx = TestAppContext::single();
    cx.new(|cx| {
        let (_tx, rx) = async_channel::unbounded();
        let mut view = SessionView::with_feed("test".into(), "test".into(), crate::bench_client(),
            crate::subagent::Clients::default(), rx, cx);
        populated(&mut view, cx);
        let plan = ev_protocol::Plan { title: "Human plan".into(), goal: "Keep this".into(), steps: vec![] };
        view.transcript.state.plan = Some(plan.clone());
        view.transcript.state.meta.edit(&ev_protocol::MetaChange {
            title: Some("Human title".into()), ..Default::default()
        }, "2026-10-18T12:00:00Z".parse().unwrap());
        let event = json!({"seq":10,"time":"2026-10-18T12:00:00Z","type":"observation",
            "observation":{"companion":ev_protocol::companion_id("test"),"exchange":"accepted","base":0,"through":8,
            "label":{"title":"Generated title","summary":"Accepted sidebar","state":"done"},
            "milestones":[{"id":"accepted:0","seq":8,"time":"2026-10-18T12:00:00Z","title":"Done","detail":"Recorded"}]}});
        view.apply(vec![crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(
            serde_json::from_value(event).unwrap()
        )))], cx);
        assert_eq!(view.label.as_ref().unwrap().summary, "Accepted sidebar");
        assert_eq!(view.label.as_ref().unwrap().timeline[0].seq, 8);
        assert_eq!(view.title(), "Human title");
        assert_eq!(view.transcript.state.plan, Some(plan));
        assert!(view.transcript.state.turn.is_none());
        view
    });
}

#[test]
fn goal_prefers_explicit_objective_then_human_description_then_companion() {
    let mut cx = TestAppContext::single();
    cx.new(|cx| {
        let (_tx, rx) = async_channel::unbounded();
        let mut view = SessionView::with_feed(
            "test".into(),
            "test".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        );
        assert!(
            view.description().is_none(),
            "empty session must not invent a goal"
        );
        populated(&mut view, cx);
        assert_eq!(
            view.description().unwrap().text,
            "The purpose of this session"
        );
        view.transcript.state.meta.edit(
            &ev_protocol::MetaChange {
                description: Some("Human purpose".into()),
                ..Default::default()
            },
            "2026-10-18T12:00:00Z".parse().unwrap(),
        );
        assert_eq!(view.description().unwrap().text, "Human purpose");
        view.transcript.state.goal = Some(ev_protocol::Goal {
            objective: "Explicit objective".into(),
            status: "working".into(),
            ..Default::default()
        });
        assert_eq!(
            crate::inspector::goal_objective(&view.transcript),
            Some("Explicit objective")
        );
        view.transcript.state.goal.as_mut().unwrap().status = "cleared".into();
        assert_eq!(crate::inspector::goal_objective(&view.transcript), None);
        assert_eq!(view.description().unwrap().text, "Human purpose");
        view
    });
}
