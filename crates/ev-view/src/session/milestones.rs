//! Exercise the real inspector renderer, expansion listener and transcript navigation.
use super::*;
use serde_json::json;

fn events() -> Vec<ev_protocol::Event> {
    let mut values = vec![
        json!({"type":"session","session":{"id":"s","cwd":"/tmp"}}),
        json!({"type":"turn.start","turn_start":{"id":"t"}}),
    ];
    for i in 0..6 {
        values.push(json!({"type":"message","message":{"role":"assistant","text":format!("Visible answer {i}")}}));
    }
    values.push(json!({"type":"turn.end","turn_end":{"id":"t","status":"done"}}));
    values.push(json!({"type":"observation","observation":{
        "companion":ev_protocol::companion_id("s"),"exchange":"fixture","base":0,"through":9,
        "label":{"title":"Fixture","summary":"Recorded progress","state":"done"},
        "milestones":(3..=8).enumerate().map(|(i,seq)| json!({"id":format!("fixture:{i}"),"seq":seq,"time":"2026-10-18T12:00:00Z","title":"A meaningful milestone with enough words to wrap cleanly","detail":"Secondary detail explains the result without overflowing the narrow inspector column."})).collect::<Vec<_>>()}}));
    values
        .into_iter()
        .enumerate()
        .map(|(i, mut v)| {
            v["seq"] = (i + 1).into();
            v["time"] = "2026-10-18T12:00:00Z".into();
            serde_json::from_value(v).unwrap()
        })
        .collect()
}

struct Timeline {
    view: Entity<SessionView>,
    width: f32,
}
impl Render for Timeline {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.view.read(cx);
        div()
            .w(px(self.width))
            .children(crate::inspector::milestones::render(
                view.label.as_ref().unwrap(),
                &view.transcript,
                view.closed_sections
                    .contains(crate::inspector::milestones::HISTORY),
                &self.view,
            ))
    }
}

#[ev_gui::test]
fn milestones_wrap_expand_and_reveal_exact_message(cx: &mut ev_gui::TestAppContext) {
    let view = cx.new(|cx| {
        let (_tx, rx) = async_channel::unbounded();
        let mut v = SessionView::with_feed(
            "test".into(),
            "s".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        );
        let batch = events()
            .into_iter()
            .map(|e| Followed::Signal(ev_client::Signal::Event(Box::new(e))))
            .collect();
        v.apply(batch, cx);
        v
    });
    let (panel, cx) = cx.add_window_view(|_, cx| {
        cx.observe(&view, |_, _, cx| cx.notify()).detach();
        Timeline {
            view: view.clone(),
            width: 220.,
        }
    });
    cx.simulate_resize(ev_gui::size(px(500.), px(1600.)));
    cx.run_until_parked();
    cx.update(|w, cx| w.draw(cx).clear());
    assert!(
        cx.debug_bounds("timeline-row-4").is_none(),
        "only four newest"
    );
    let narrow = cx.debug_bounds("timeline-row-0").unwrap();
    assert!(narrow.size.width <= px(220.));
    panel.update(cx, |p, cx| {
        p.width = 360.;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|w, cx| w.draw(cx).clear());
    let wide = cx.debug_bounds("timeline-row-0").unwrap();
    assert!(wide.size.width <= px(360.));
    assert!(
        narrow.size.height > wide.size.height,
        "text wraps at narrow width"
    );
    let expand = cx.debug_bounds("timeline-expand").unwrap();
    cx.simulate_click(expand.center(), ev_gui::Modifiers::default());
    cx.run_until_parked();
    cx.update(|w, cx| w.draw(cx).clear());
    assert!(view.read_with(cx, |v, _| {
        v.closed_sections
            .contains(crate::inspector::milestones::HISTORY)
    }));
    assert!(cx.debug_bounds("timeline-row-5").is_some());
    let collapse = cx.debug_bounds("timeline-expand").unwrap();
    cx.simulate_click(collapse.center(), ev_gui::Modifiers::default());
    cx.run_until_parked();
    cx.update(|w, cx| w.draw(cx).clear());
    assert!(!view.read_with(cx, |v, _| {
        v.closed_sections
            .contains(crate::inspector::milestones::HISTORY)
    }));
    view.update(cx, |v, _| {
        v.folds.open.clear();
    });
    let row = cx.debug_bounds("timeline-row-0").unwrap();
    cx.simulate_click(row.center(), ev_gui::Modifiers::default());
    view.read_with(cx, |v, _| {
        let key = v.transcript.source(8).unwrap();
        assert!(
            v.folds.open.contains(&key.0),
            "navigation opens collapsed turn"
        );
        assert!(
            v.rows
                .iter()
                .any(|(r, _)| matches!(*r, Row::Item(e, i) if (e,i) == key))
        );
    });
    view.update(cx, |v, cx| {
        for event in [
            json!({"seq":11,"time":"2026-10-18T12:00:00Z","type":"turn.start","turn_start":{"id":"second"}}),
            json!({"seq":12,"time":"2026-10-18T12:00:00Z","type":"observation","observation":{
                "companion":ev_protocol::companion_id("s"),"exchange":"later","base":9,"through":11,
                "label":{"title":"Fixture","summary":"Later evidence","state":"working"},
                "milestones":[{"id":"later:0","seq":11,"time":"2026-10-18T12:00:00Z","title":"Unavailable source","detail":"No fabricated link"}]}}),
        ] {
            v.apply(vec![Followed::Signal(ev_client::Signal::Event(Box::new(serde_json::from_value(event).unwrap())))], cx);
        }
        v.folds.open.clear();
    });
    cx.run_until_parked();
    cx.update(|w, cx| w.draw(cx).clear());
    let unavailable = cx
        .debug_bounds("timeline-row-0")
        .expect("live milestone is rendered");
    cx.simulate_click(unavailable.center(), ev_gui::Modifiers::default());
    view.read_with(cx, |v, _| {
        assert!(v.folds.open.is_empty(), "missing source does not navigate");
    });
}

#[ev_gui::test]
fn milestones_live_update_matches_replay_without_conversation_rows(
    cx: &mut ev_gui::TestAppContext,
) {
    cx.new(|cx| {
        let (_tx, rx) = async_channel::unbounded();
        let mut v = SessionView::with_feed(
            "test".into(),
            "s".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        );
        let mut log = events();
        let update = log.pop().unwrap();
        v.apply(
            log.iter()
                .cloned()
                .map(|e| Followed::Signal(ev_client::Signal::Event(Box::new(e))))
                .collect(),
            cx,
        );
        let rows = v.rows.clone();
        v.apply(
            vec![Followed::Signal(ev_client::Signal::Event(Box::new(
                update.clone(),
            )))],
            cx,
        );
        assert_eq!(v.rows, rows);
        log.push(update);
        let replay = Transcript::from_events(&log);
        assert_eq!(v.transcript.state.label, replay.state.label);
        for seq in 1..=10 {
            assert_eq!(v.transcript.source(seq), replay.source(seq));
        }
        v
    });
}

#[test]
fn amended_milestones_sort_by_source_and_keep_shared_source_ids() {
    let mut label = ev_client::Label {
        timeline: [("first", 7), ("second", 9), ("shared", 9)]
            .into_iter()
            .map(|(id, seq)| ev_protocol::Milestone {
                id: id.into(),
                seq,
                time: "2026-10-18T12:00:00Z".parse().unwrap(),
                title: id.into(),
                detail: String::new(),
            })
            .collect(),
        ..Default::default()
    };
    label.timeline[0].seq = 11;
    let recent = crate::inspector::recent_milestones(&label, false);
    assert_eq!(
        recent.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["first", "second", "shared"]
    );
}
