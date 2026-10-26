use crate::session::SessionView;
use gpui::{MouseButton, TestAppContext, VisualTestContext, point, px, size};

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
}

fn populate(view: &mut SessionView, cx: &mut gpui::Context<SessionView>) {
    let events = include_str!("../../../ev-protocol/tests/fixtures/timeline-study.jsonl")
        .lines()
        .map(|line| {
            crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(
                serde_json::from_str(line).unwrap(),
            )))
        })
        .collect();
    view.apply(events, cx);
    view.show_timeline(cx);
}

#[gpui::test]
fn brush_selects_real_time_and_survives_mode_switch(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        cx.set_global(crate::layout::Panes::default());
        let (_tx, rx) = async_channel::unbounded();
        SessionView::with_feed(
            "synthetic".into(),
            "timeline".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    cx.simulate_resize(size(px(1200.), px(1400.)));
    view.update(cx, populate);
    draw(cx);
    let overview = cx.debug_bounds("flame-surface").unwrap();
    let from = overview.origin + point(overview.size.width * 0.1, overview.size.height / 2.);
    let to = overview.origin + point(overview.size.width * 0.4, overview.size.height / 2.);
    cx.simulate_mouse_down(from, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_move(to, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(to, MouseButton::Left, gpui::Modifiers::default());
    draw(cx);
    let selected = view.read_with(cx, |v, _| v.panel.range().unwrap());
    assert!(
        selected.0 > 1_700_000_000_000,
        "selection contains timestamps, not visual axis offsets"
    );
    assert!(selected.1 > selected.0);
    let button = cx.debug_bounds("flame-graph").unwrap().center();
    cx.simulate_click(button, gpui::Modifiers::default());
    draw(cx);
    view.read_with(cx, |v, _| {
        assert!(v.panel.graph);
        assert_eq!(v.panel.range(), Some(selected));
    });
    let button = cx.debug_bounds("flame-all").unwrap().center();
    cx.simulate_click(button, gpui::Modifiers::default());
    draw(cx);
    view.read_with(cx, |v, _| assert!(v.panel.range().is_none()));
}

#[gpui::test]
fn bottom_divider_grows_panel_without_consuming_composer(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        cx.set_global(crate::layout::Panes::default());
        let (_tx, rx) = async_channel::unbounded();
        SessionView::with_feed(
            "synthetic".into(),
            "timeline".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    cx.simulate_resize(size(px(1200.), px(1400.)));
    view.update(cx, populate);
    draw(cx);
    let before = cx.debug_bounds("flame-panel").unwrap();
    let grip = cx.debug_bounds("flame-resize").unwrap().center();
    let to = grip + point(px(0.), px(140.));
    cx.simulate_mouse_down(grip, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_move(
        grip + point(px(0.), px(10.)),
        MouseButton::Left,
        gpui::Modifiers::default(),
    );
    draw(cx);
    cx.simulate_mouse_move(to, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(to, MouseButton::Left, gpui::Modifiers::default());
    draw(cx);
    let after = cx.debug_bounds("flame-panel").unwrap();
    assert!(
        after.size.height > before.size.height + px(100.),
        "before {before:?}; after {after:?}; grip {grip:?}"
    );
    assert!(after.bottom() < px(1100.));
    let grip = cx.debug_bounds("flame-resize").unwrap().center();
    cx.simulate_event(gpui::MouseDownEvent {
        button: MouseButton::Left,
        position: grip,
        click_count: 2,
        ..Default::default()
    });
    cx.simulate_mouse_up(grip, MouseButton::Left, gpui::Modifiers::default());
    draw(cx);
    assert_eq!(
        cx.debug_bounds("flame-panel").unwrap().size.height,
        before.size.height
    );

    cx.simulate_resize(size(px(620.), px(620.)));
    draw(cx);
    let panel = cx.debug_bounds("flame-panel").unwrap();
    let grip = cx.debug_bounds("flame-resize").unwrap();
    assert!(panel.right() <= px(620.));
    assert!(grip.bottom() <= panel.bottom());
    assert!(panel.bottom() < px(500.), "composer retains usable room");
}

fn setup(cx: &mut TestAppContext) -> (gpui::Entity<SessionView>, &mut VisualTestContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        cx.set_global(crate::layout::Panes::default());
        let (_tx, rx) = async_channel::unbounded();
        SessionView::with_feed(
            "synthetic".into(),
            "timeline".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    cx.simulate_resize(size(px(1200.), px(1400.)));
    view.update(cx, populate);
    draw(cx);
    (view, cx)
}

fn drag(
    cx: &mut VisualTestContext,
    from: gpui::Point<gpui::Pixels>,
    to: gpui::Point<gpui::Pixels>,
) {
    cx.simulate_mouse_down(from, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_move(to, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(to, MouseButton::Left, gpui::Modifiers::default());
    draw(cx);
}

fn button(cx: &mut VisualTestContext, selector: &'static str) {
    let at = cx.debug_bounds(selector).unwrap().center();
    cx.simulate_click(at, gpui::Modifiers::default());
    draw(cx);
}

#[gpui::test]
fn nested_reverse_brush_commits_on_release_and_back_restores_the_range(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx);
    let b = cx.debug_bounds("flame-surface").unwrap();
    let at = |fraction| b.origin + point(b.size.width * fraction, px(9.));
    assert!(cx.debug_bounds("flame-all").is_none());
    cx.simulate_mouse_down(at(0.1), MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_move(at(0.4), MouseButton::Left, gpui::Modifiers::default());
    draw(cx);
    assert!(
        view.read_with(cx, |v, _| v.panel.range()).is_none(),
        "preview does not change the viewport"
    );
    cx.simulate_mouse_up(at(0.5), MouseButton::Left, gpui::Modifiers::default());
    draw(cx);
    let first = view.read_with(cx, |v, _| v.panel.range().unwrap());
    drag(cx, at(0.8), at(0.2));
    let nested = view.read_with(cx, |v, _| v.panel.range().unwrap());
    assert!(nested.0 > first.0 && nested.1 < first.1);
    button(cx, "flame-back");
    assert_eq!(view.read_with(cx, |v, _| v.panel.range()), Some(first));
    cx.simulate_mouse_down(at(0.2), MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_move(at(0.6), MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(
        point(px(-20.), px(-20.)),
        MouseButton::Left,
        gpui::Modifiers::default(),
    );
    let released = view.read_with(cx, |v, _| v.panel.range());
    cx.simulate_mouse_move(at(0.7), MouseButton::Left, gpui::Modifiers::default());
    assert_eq!(view.read_with(cx, |v, _| v.panel.range()), released);
    button(cx, "flame-back");
    assert_eq!(
        view.read_with(cx, |v, _| v.panel.range()),
        Some(first),
        "outside release adds exactly one history entry"
    );
}

#[gpui::test]
fn durable_growth_mid_brush_does_not_change_the_gesture_clock(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx);
    let b = cx.debug_bounds("flame-surface").unwrap();
    let at = |fraction| b.origin + point(b.size.width * fraction, b.size.height / 2.);
    let model = view.read_with(cx, |v, _| v.flame_model().unwrap());
    let expected = (
        model.chart.time_at(model.chart.length * 0.1),
        model.chart.time_at(model.chart.length * 0.4),
    );
    cx.simulate_mouse_down(at(0.1), MouseButton::Left, gpui::Modifiers::default());
    view.update(cx,|v,cx| {
        let seq=v.transcript.state.last_seq;
        let values=[
            serde_json::json!({"type":"turn.start","time":"2026-11-02T10:10:00Z","turn_start":{"id":"growth"}}),
            serde_json::json!({"type":"message","time":"2026-11-02T10:10:00Z","message":{"role":"user","text":"Synthetic growth"}}),
            serde_json::json!({"type":"turn.end","time":"2026-11-02T10:10:20Z","turn_end":{"id":"growth","status":"done"}}),
        ];
        let batch=values.into_iter().enumerate().map(|(i,mut value)| {
            value["seq"]=(seq+i as u64+1).into();
            crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(serde_json::from_value(value).unwrap())))
        }).collect();
        v.apply(batch,cx);
    });
    draw(cx);
    cx.simulate_mouse_move(at(0.4), MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(at(0.4), MouseButton::Left, gpui::Modifiers::default());
    let actual = view.read_with(cx, |v, _| v.panel.range().unwrap());
    assert!(
        (actual.0 - expected.0).abs() <= 1 && (actual.1 - expected.1).abs() <= 1,
        "{actual:?} vs {expected:?}"
    );
}

#[gpui::test]
fn source_navigation_is_explicit_and_back_resets_graph_drilldown(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx);
    let model = view.read_with(cx, |v, _| v.flame_model().unwrap());
    let span = model
        .chart
        .spans
        .iter()
        .find(|s| s.label.starts_with("edit_file ./src/timeline.rs"))
        .unwrap();
    let target = span.target.unwrap();
    let b = cx.debug_bounds("flame-surface").unwrap();
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    let at = b.origin
        + point(
            b.size.width * (f64::midpoint(span.start, span.end) / model.chart.length) as f32,
            px(span.row as f32 * crate::timeline::ROW + crate::timeline::ROW / 2.),
        );
    let before = view.read_with(cx, |v, _| v.list.logical_scroll_top());
    cx.simulate_click(at, gpui::Modifiers::default());
    draw(cx);
    let after = view.read_with(cx, |v, _| v.list.logical_scroll_top());
    assert_eq!(
        (after.item_ix, after.offset_in_item),
        (before.item_ix, before.offset_in_item),
        "selection alone does not jump"
    );
    button(cx, "flame-source");
    view.read_with(cx, |v, _| {
        assert!(v.folds.open.contains(&target.0));
        assert!(!v.at_tail.get());
        assert!(v.rows.iter().any(|(row,_)|matches!(row, super::Row::Item(e,i) | super::Row::Nested(e,i) if (*e,*i)==target)),"source row is revealed; the list may clamp at its start when the whole fixture fits");
    });
    button(cx, "flame-zoom-selected");
    button(cx, "flame-graph");
    let b = cx.debug_bounds("flame-surface").unwrap();
    cx.simulate_click(
        b.origin + point(b.size.width / 2., px(30.)),
        gpui::Modifiers::default(),
    );
    draw(cx);
    button(cx, "flame-chart");
    button(cx, "flame-back");
    button(cx, "flame-graph");
    let surface = cx.debug_bounds("flame-surface").unwrap();
    cx.simulate_mouse_move(
        surface.origin + point(px(10.), px(9.)),
        None,
        gpui::Modifiers::default(),
    );
    view.read_with(cx, |v, _| {
        assert!(v.panel.range().is_none());
        let model = v.flame_model().unwrap();
        assert!(
            v.panel
                .detail(&model, |_| String::new())
                .unwrap()
                .starts_with("session ·")
        );
    });
}

#[gpui::test]
fn approval_source_button_reveals_the_recorded_wait(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx);
    view.update(cx, |v, cx| {
        v.apply(
            vec![crate::feed::Followed::Signal(ev_client::Signal::Reset)],
            cx,
        );
        let events = include_str!("../../../ev-protocol/tests/fixtures/idle.jsonl")
            .lines()
            .map(|line| {
                crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(
                    serde_json::from_str(line).unwrap(),
                )))
            })
            .collect();
        v.apply(events, cx);
        v.show_timeline(cx);
        v.at_tail.set(true);
    });
    draw(cx);
    let model = view.read_with(cx, |v, _| v.flame_model().unwrap());
    let span = model
        .chart
        .spans
        .iter()
        .find(|s| s.kind == crate::flame::Kind::Approval)
        .unwrap();
    let target = span.target.expect("approval has a recorded source");
    let b = cx.debug_bounds("flame-surface").unwrap();
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    let at = b.origin
        + point(
            b.size.width * (f64::midpoint(span.start, span.end) / model.chart.length) as f32,
            px(span.row as f32 * crate::timeline::ROW + crate::timeline::ROW / 2.),
        );
    cx.simulate_click(at, gpui::Modifiers::default());
    draw(cx);
    button(cx, "flame-source");
    view.read_with(cx, |v, _| {
        assert!(!v.at_tail.get());
        assert!(v.folds.open.contains(&target.0));
        assert!(
            v.rows
                .iter()
                .any(|(row, _)| matches!(row,super::Row::Item(e,i) if (*e,*i)==target))
        );
    });
}

#[gpui::test]
fn initially_empty_timeline_keeps_full_width_during_incremental_replay(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        cx.set_global(crate::layout::Panes::default());
        let (_tx, rx) = async_channel::unbounded();
        SessionView::with_feed(
            "synthetic".into(),
            "timeline".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    cx.simulate_resize(size(px(1120.), px(900.)));
    view.update(cx, SessionView::show_timeline);
    draw(cx);
    for line in include_str!("../../../ev-protocol/tests/fixtures/timeline-study.jsonl").lines() {
        view.update(cx, |v, cx| {
            v.apply(
                vec![crate::feed::Followed::Signal(ev_client::Signal::Event(
                    Box::new(serde_json::from_str(line).unwrap()),
                ))],
                cx,
            );
        });
        draw(cx);
        let panel = cx.debug_bounds("flame-panel").unwrap();
        let surface = cx.debug_bounds("flame-surface").unwrap();
        assert!(
            surface.size.width >= panel.size.width - px(50.),
            "surface {surface:?}, panel {panel:?}"
        );
    }
}

#[gpui::test]
fn chart_click_and_out_and_back_brush_are_distinct_transactions(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx);
    assert!(
        cx.debug_bounds("flame-popover").is_none(),
        "no reserved details in the default layout"
    );
    let b = cx.debug_bounds("flame-surface").unwrap();
    let from = b.origin + point(b.size.width * 0.1, px(9.));
    cx.simulate_mouse_down(from, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_move(
        from + point(px(2.), px(0.)),
        MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        from + point(px(2.), px(0.)),
        MouseButton::Left,
        gpui::Modifiers::default(),
    );
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.panel.range()).is_none());
    let selected = view.read_with(cx, |v, _| {
        v.panel
            .detail(&v.flame_model().unwrap(), |span| span.label.to_string())
            .unwrap()
    });
    cx.simulate_mouse_down(from, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_move(
        from + point(px(40.), px(0.)),
        MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_move(from, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(from, MouseButton::Left, gpui::Modifiers::default());
    draw(cx);
    assert!(
        view.read_with(cx, |v, _| v.panel.range()).is_some(),
        "returning to the anchor remains a brush, not a click"
    );
    assert_eq!(
        view.read_with(cx, |v, _| v
            .panel
            .detail(&v.flame_model().unwrap(), |span| span.label.to_string())
            .unwrap()),
        selected,
        "a brush does not select another operation"
    );
    button(cx, "flame-back");
    assert!(
        view.read_with(cx, |v, _| v.panel.range()).is_none(),
        "exactly one history entry was committed"
    );
    cx.simulate_event(gpui::MouseDownEvent {
        button: MouseButton::Left,
        position: from,
        click_count: 2,
        ..Default::default()
    });
    cx.simulate_mouse_up(from, MouseButton::Left, gpui::Modifiers::default());
    draw(cx);
    assert!(
        view.read_with(cx, |v, _| v.panel.range()).is_some(),
        "double click focuses the operation"
    );
}

#[gpui::test]
fn popover_stays_in_small_window_and_graph_drag_is_not_a_time_brush(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx);
    cx.simulate_resize(size(px(620.), px(620.)));
    draw(cx);
    let b = cx.debug_bounds("flame-surface").unwrap();
    cx.simulate_click(
        b.origin + point(b.size.width * 0.1, px(9.)),
        gpui::Modifiers::default(),
    );
    draw(cx);
    let popup = cx.debug_bounds("flame-popover").unwrap();
    assert!(popup.left() >= px(0.) && popup.right() <= px(620.));
    assert!(popup.top() >= px(0.) && popup.bottom() <= px(620.));
    button(cx, "flame-graph");
    let b = cx.debug_bounds("flame-surface").unwrap();
    drag(
        cx,
        b.origin + point(b.size.width * 0.2, px(9.)),
        b.origin + point(b.size.width * 0.8, px(9.)),
    );
    assert!(
        cx.debug_bounds("flame-all").is_none(),
        "aggregate geometry does not create a chronological range"
    );
}

#[gpui::test]
fn click_release_uses_the_operation_visible_before_durable_growth(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx);
    let model = view.read_with(cx, |v, _| v.flame_model().unwrap());
    let span = model
        .chart
        .spans
        .iter()
        .find(|s| s.label.starts_with("edit_file ./src/timeline.rs"))
        .unwrap();
    let expected = format!("{:?}", span.id);
    let b = cx.debug_bounds("flame-surface").unwrap();
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    let at = b.origin
        + point(
            b.size.width * (f64::midpoint(span.start, span.end) / model.chart.length) as f32,
            px(span.row as f32 * crate::timeline::ROW + 9.),
        );
    cx.simulate_mouse_down(at, MouseButton::Left, gpui::Modifiers::default());
    view.update(cx,|v,cx| {
        let seq=v.transcript.state.last_seq;
        let batch=[serde_json::json!({"type":"turn.start","time":"2026-11-02T10:10:00Z","turn_start":{"id":"growth"}}),serde_json::json!({"type":"turn.end","time":"2026-11-02T10:15:00Z","turn_end":{"id":"growth","status":"done"}})].into_iter().enumerate().map(|(i,mut value)| {
            value["seq"]=(seq+i as u64+1).into();
            crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(serde_json::from_value(value).unwrap())))
        }).collect();
        v.apply(batch,cx);
    });
    draw(cx);
    cx.simulate_mouse_up(at, MouseButton::Left, gpui::Modifiers::default());
    let actual = view.read_with(cx, |v, _| {
        v.panel
            .detail(&v.flame_model().unwrap(), |s| format!("{:?}", s.id))
    });
    assert_eq!(actual, Some(expected));
}

#[gpui::test]
fn process_heading_is_quiet_and_lifecycle_marker_zooms(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx);
    view.update(cx, |v, cx| {
        let process = v.transcript.shells.observed_backgrounds().next().unwrap();
        let id = process.id.clone();
        let origin = process.origin;
        let ev_protocol::Entry::Turn(turn) = &v.transcript.entries[origin.0] else {
            panic!()
        };
        let ev_protocol::Item::Tool(tool) = &turn.items[origin.1] else {
            panic!()
        };
        v.transcript.state.shell_processes.insert(
            id.clone(),
            ev_protocol::ShellLifetime {
                id,
                call_id: tool.call.id.clone(),
                command: "synthetic background".into(),
                cwd: "/".into(),
                pid: 1,
                started: tool.time,
                stop_requests: vec![],
                end: Some(ev_protocol::ShellEnd::Exited {
                    time: tool.time + chrono::Duration::seconds(100),
                    duration_ms: 20_000,
                    exit_code: 7,
                }),
            },
        );
        v.strip.drop_model();
        cx.notify();
    });
    draw(cx);
    let model = view.read_with(cx, |v, _| v.flame_model().unwrap());
    let b = cx.debug_bounds("flame-surface").unwrap();
    #[allow(clippy::cast_precision_loss)]
    let heading_y = model.chart.process_heading.unwrap() as f32 * crate::timeline::ROW + 9.;
    cx.simulate_click(
        b.origin + point(px(30.), px(heading_y)),
        gpui::Modifiers::default(),
    );
    draw(cx);
    view.read_with(cx, |v, _| {
        assert!(v.panel.detail(&model, |_| "span".into()).is_none());
    });
    let marker = model
        .chart
        .markers
        .iter()
        .find(|m| m.id.kind == crate::flame::Kind::ProcessExit)
        .unwrap();
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    let at = b.origin
        + point(
            b.size.width * (marker.at / model.chart.length) as f32,
            px(marker.row as f32 * crate::timeline::ROW + 9.),
        );
    cx.simulate_click(at, gpui::Modifiers::default());
    draw(cx);
    view.read_with(cx, |v, _| {
        assert!(
            v.panel
                .detail(&model, |_| "span".into())
                .unwrap()
                .contains("exit 7")
        );
    });
    button(cx, "flame-zoom-selected");
    let range = view.read_with(cx, |v, _| v.panel.range().unwrap());
    assert!(range.0 <= marker.id.start && range.1 >= marker.id.start);
    assert!(!view.read_with(cx, |v, _| v.panel.subagent_details));
    button(cx, "flame-subagent-details");
    view.read_with(cx, |v, _| {
        assert!(v.panel.subagent_details);
        assert_eq!(v.panel.range(), Some(range));
    });
}
