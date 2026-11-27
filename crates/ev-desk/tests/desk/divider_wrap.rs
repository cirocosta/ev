//! The workbench's live clip and the transcript's shaping width are independent.
#![allow(clippy::float_cmp)] // pixel-snapped workbench geometry

use crate::common::{Rig, calm, journal};
use ev_desk::{feed::FeedTab, panes::PaneId, showcase};
use ev_draw::geom::Rect;
use ev_host::{Button, Event, Modifiers, Pointer, PointerKind, Time};
use ev_live::SessionKey;
use ev_ui::Id;
use serde_json::json;

fn nested() -> (Rig, [SessionKey; 7]) {
    let (mut setup, firehose) = showcase::setup(calm(), 7);
    firehose.pause_live();
    let keys = std::array::from_fn(|i| setup.open[i].clone());
    let tabs = keys.each_ref().map(|key| json!([key.machine, key.id]));
    let columns: Vec<_> = tabs.iter().enumerate().map(|(i, tab)| {
        json!({"id": i + 1, "tabs": [tab], "active": tab, "width": if i == 0 { 800 } else { 400 }})
    }).collect();
    setup.restored.sidebar_open = false;
    setup.restored.workbench = serde_json::from_value(json!({
        "columns": columns, "focused": tabs[0], "next_id": 8,
        "pane_topology": {"version": 1, "basis": [[1,800],[2,400],[3,400],[4,400],[5,400],[6,400],[7,400]],
            "tree": {"split": {"axis": "vertical", "children": [
                [400, {"split": {"axis":"horizontal", "children": [
                    [800,{"leaf":1}], [800,{"split":{"axis":"horizontal","children":[[400,{"leaf":2}],[400,{"leaf":3}]]}}]
                ]}}],
                [400, {"split": {"axis":"horizontal", "children": [[400,{"leaf":4}],[400,{"leaf":5}],[400,{"leaf":6}],[400,{"leaf":7}]]}}]
            ]}}
        }
    })).unwrap();
    let mut rig = Rig::with_setup(setup, firehose);
    rig.resize(1150.0, 800.0);
    rig.ready();
    (rig, keys)
}

fn feed<'a>(rig: &'a mut Rig, key: &SessionKey) -> &'a FeedTab {
    let tabs = rig.desk().tabs();
    &tabs.get(tabs.find(key).unwrap()).unwrap().data
}

fn widths(rig: &mut Rig, key: &SessionKey) -> (Rect, Rect) {
    let view = feed(rig, key).presentation();
    (view.surface().shown_viewport(), view.presented_clip())
}

pub(super) fn grip(rig: &Rig, pane: PaneId) -> (f32, f32) {
    let id = Id::within(
        Id::within(Id::new("workbench"), Id::new("divider").with(pane.serial())),
        Id::new("resize"),
    );
    let rect = rig.script.handler().geometry().rect(id).expect("divider");
    (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0)
}

pub(super) fn pointer(rig: &mut Rig, kind: PointerKind, (x, y): (f32, f32), dx: f32) {
    rig.send(Event::Pointer(Pointer {
        kind,
        position: (x + dx, y),
        button: Some(Button::Left),
        clicks: 1,
        modifiers: Modifiers::NONE,
        time: Time::default(),
    }));
    assert!(rig.script.frame(rig.window));
}

#[test]
fn first_visible_transcript_keeps_its_width_on_reentry() {
    let (mut rig, keys) = nested();
    let left = rig.desk().panes().command();
    let start = grip(&rig, left);
    let initial = widths(&mut rig, &keys[0]).0;
    assert!(widths(&mut rig, &keys[2]).0.is_empty());
    pointer(&mut rig, PointerKind::Down, start, 0.0);
    pointer(&mut rig, PointerKind::Moved, start, -140.0);
    let (first, sliver) = widths(&mut rig, &keys[2]);
    assert!(!sliver.is_empty());
    assert!(first.w > sliver.w, "shape to the full node, not the sliver");
    pointer(&mut rig, PointerKind::Moved, start, -240.0);
    let (deeper, wider) = widths(&mut rig, &keys[2]);
    assert!(wider.w > sliver.w);
    assert_eq!(grip(&rig, left).0, start.0 - 240.0);
    assert_eq!(
        deeper.w, first.w,
        "first nonempty paint must hold the wrap width"
    );
    assert_eq!(widths(&mut rig, &keys[0]).0.w, initial.w);

    let prepared = feed(&mut rig, &keys[2])
        .presentation()
        .surface()
        .stats()
        .prepares_inline;
    pointer(&mut rig, PointerKind::Moved, start, -5.0);
    assert_eq!(
        feed(&mut rig, &keys[2])
            .presentation()
            .surface()
            .stats()
            .prepares_inline,
        prepared,
        "a fully clipped transcript was not laid out"
    );
    pointer(&mut rig, PointerKind::Moved, start, -205.0);
    assert_eq!(widths(&mut rig, &keys[2]).0.w, first.w);
    pointer(&mut rig, PointerKind::Up, start, -205.0);
    rig.pump();
    let released = widths(&mut rig, &keys[2]).0.w;
    assert_ne!(released, first.w);

    let fresh = grip(&rig, left);
    pointer(&mut rig, PointerKind::Down, fresh, 0.0);
    pointer(&mut rig, PointerKind::Moved, fresh, -35.0);
    assert_eq!(widths(&mut rig, &keys[2]).0.w, released);
    rig.send(Event::Focus(false));
    rig.pump();
    assert_ne!(
        widths(&mut rig, &keys[2]).0.w,
        released,
        "focus loss clears the hold"
    );
}

fn pair(answer: &str) -> (Rig, PaneId, [SessionKey; 2]) {
    let history = journal(&[("read this", answer); 8]);
    let (mut rig, _) = Rig::with_children(&history, "", &[("neighbor", &history)]);
    let pane = rig.desk().panes().command();
    let keys = [
        SessionKey::new("alpha", "fixture"),
        SessionKey::new("alpha", "neighbor"),
    ];
    rig.resize(1500.0, 780.0);
    rig.desk().open_session_beside(pane, &keys[1]);
    rig.nudge();
    rig.settle("both split transcripts are drawn", |desk| {
        keys.iter().all(|key| {
            let tabs = desk.tabs();
            tabs.find(key).and_then(|i| tabs.get(i)).is_some_and(|tab| {
                let view = tab.data.presentation();
                !view.presented_clip().is_empty()
                    && view.layout().is_some_and(|layout| {
                        !layout.needs_frame && layout.placeholders == 0 && layout.visible_rows != 0
                    })
            })
        })
    });
    (rig, pane, keys)
}

fn painted(rig: &mut Rig, key: &SessionKey) -> (f32, Vec<Option<f32>>, ev_ui::surface::Anchor) {
    let view = feed(rig, key).presentation();
    let surface = view.surface();
    let rows = surface
        .shown_rows()
        .filter(|row| !row.rect.intersect(view.presented_clip()).is_empty())
        .map(|row| row.prepared_width)
        .collect();
    (surface.shown_viewport().w, rows, surface.anchor())
}

#[test]
fn cold_release_switches_both_transcripts_only_when_their_rows_are_ready() {
    let prose = "Prose has enough words to wrap differently after moving the divider. ".repeat(33);
    let answer = format!(
        "{prose}\n\n```mermaid\nflowchart LR\nA-->B-->C-->D\n```\n\n```text\ncopy this\n```"
    );
    let (mut rig, pane, keys) = pair(&answer);
    for key in &keys {
        let clip = widths(&mut rig, key).1;
        rig.send(Event::Scroll(
            ev_host::Scroll::new((0.0, 85.0), ev_host::ScrollUnit::Pixels)
                .with_position((clip.x + 35.0, clip.y + 90.0)),
        ));
        rig.pump();
    }
    let start = grip(&rig, pane);
    let initial = keys.each_ref().map(|key| painted(&mut rig, key));
    assert!(initial.iter().all(|(w, rows, anchor)| !rows.is_empty()
        && rows.iter().all(|r| *r == Some(*w))
        && matches!(anchor, ev_ui::surface::Anchor::Row { .. })));
    for (dx, cold) in [(0.0, false), (-85.0, true)] {
        pointer(&mut rig, PointerKind::Down, start, 0.0);
        pointer(&mut rig, PointerKind::Moved, start, -28.0);
        pointer(&mut rig, PointerKind::Up, start, dx);
        let target = [initial[0].0 + dx, initial[1].0 - dx];
        let first = keys.each_ref().map(|key| painted(&mut rig, key));
        assert_eq!(
            first, initial,
            "warm keeps the prepared rows; cold keeps the held generation"
        );
        if cold {
            // Complete one job first. No pointer input, and one pane must not
            // publish a partial generation even as the first result arrives.
            assert_eq!(rig.pool.run_pending(1), 1);
            assert!(rig.script.wake_pending());
            assert!(rig.script.frame(rig.window));
            assert_eq!(keys.each_ref().map(|key| painted(&mut rig, key)), initial);
        }
        let mut completed = false;
        for _ in 0..16 {
            rig.pool.run_pending(usize::MAX);
            rig.script.wake_pending();
            if !rig.script.frame(rig.window) {
                break;
            }
            let now = keys.each_ref().map(|key| painted(&mut rig, key));
            let size = [now[0].0, now[1].0];
            assert!(
                size == [initial[0].0, initial[1].0] || size == target,
                "mixed pane widths: {size:?}"
            );
            for ((w, rows, anchor), (_, _, old_anchor)) in now.iter().zip(&initial) {
                assert_ne!(rows.as_slice(), []);
                assert!(
                    rows.iter().all(|r| *r == Some(*w)),
                    "wrong-width chunk in a {w}-point presentation: {rows:?}"
                );
                assert_eq!(anchor, old_anchor);
            }
            completed |= size == target;
            if completed {
                assert_eq!(size, target);
            }
        }
        assert!(
            completed || !cold,
            "prepare results must publish without pointer input"
        );
    }
}

#[test]
fn narrowed_pane_keeps_its_code_copy_hit_target() {
    let answer = format!("```text\n{}\n```", "copy this ".repeat(22));
    let (mut rig, pane, keys) = pair(&answer);
    let check = |rig: &mut Rig| {
        let clip = widths(rig, &keys[0]).1;
        let geometry = rig.script.handler().geometry();
        let control = geometry
            .iter()
            .find(|node| node.label() == "Copy code" && !node.rect().intersect(clip).is_empty())
            .expect("copy control inside the narrowed feed");
        let r = control.rect();
        let hit = geometry.hit(ev_draw::geom::Point::new(r.x + r.w / 2.0, r.y + r.h / 2.0));
        assert_eq!(hit.map(|n| n.id()), Some(control.id()));
        clip.x + clip.w - r.x - r.w
    };
    let start = grip(&rig, pane);
    let gap = check(&mut rig);
    pointer(&mut rig, PointerKind::Down, start, 0.0);
    pointer(&mut rig, PointerKind::Moved, start, -115.0);
    rig.pump();
    assert_eq!(check(&mut rig), gap);
    pointer(&mut rig, PointerKind::Up, start, -115.0);
    rig.pump();
    assert!(
        (check(&mut rig) - gap).abs() < 16.0,
        "the rewrapped header keeps its regular right inset"
    );
}
