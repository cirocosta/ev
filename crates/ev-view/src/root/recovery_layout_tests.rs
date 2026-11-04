//! Rendered viewport and wheel regressions for the recovery panel.
use super::*;
use crate::root::recovery_tests::setup;
use ev_gui::{Bounds, Pixels, TestAppContext, VisualTestContext, point, px, size};

fn key(id: u64) -> Key {
    ("mac".into(), format!("{id:032x}"))
}

fn wheel(cx: &mut VisualTestContext, position: ev_gui::Point<Pixels>, x: f32, y: f32) {
    cx.simulate_event(ev_gui::ScrollWheelEvent {
        position,
        delta: ev_gui::ScrollDelta::Pixels(point(px(x), px(y))),
        modifiers: ev_gui::Modifiers::default(),
        touch_phase: ev_gui::TouchPhase::Moved,
    });
    cx.run_until_parked();
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing {selector}"))
}

fn reveal(cx: &mut VisualTestContext, selector: &'static str) {
    let body = bounds(cx, "recovery-body");
    let target = bounds(cx, selector);
    wheel(cx, body.center(), 0., f32::from(body.top() - target.top()));
    contains(body, bounds(cx, selector), selector);
}

fn contains(outer: Bounds<Pixels>, inner: Bounds<Pixels>, label: &str) {
    assert!(
        inner.left() >= outer.left()
            && inner.right() <= outer.right()
            && inner.top() >= outer.top()
            && inner.bottom() <= outer.bottom(),
        "{label}: {inner:?} outside {outer:?}"
    );
}

#[ev_gui::test]
fn recovery_short_viewport_keeps_title_close_and_scroll_body_inside(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    root.update(cx, |root, cx| {
        // file rows and hidden local rows must share the same bounded body.
        root.persistence.recoveries = (0..4).map(|n| format!("draft-{n}.json").into()).collect();
        for id in 10..16 {
            root.persistence
                .pending
                .insert(key(id), (LocalState::default(), "local draft".into()));
        }
        root.show_recovery_drafts(cx);
    });
    cx.simulate_resize(size(px(1000.), px(240.)));
    cx.run_until_parked();
    let viewport = Bounds::new(point(px(0.), px(0.)), size(px(1000.), px(240.)));
    contains(viewport, bounds(cx, "recovery-title"), "title");
    contains(viewport, bounds(cx, "close-recovery"), "Close");
    let body = bounds(cx, "recovery-body");
    assert!(body.size.height > px(0.));
    contains(viewport, body, "body");
    let last = "recover-local-0000000000000000000000000000000f";
    let before = bounds(cx, last);
    let background = root.read_with(cx, |root, _| root.workbench_scroll.offset());
    wheel(cx, body.center(), -200., 10000.);
    wheel(cx, body.center(), -200., -10000.);
    wheel(cx, body.center(), -200., -10000.);
    let workbench = bounds(cx, "workbench-columns");
    let background_position = workbench.origin + point(px(20.), px(80.));
    wheel(cx, point(px(10.), px(100.)), -200., 0.);
    wheel(cx, background_position, -200., 0.);
    root.read_with(cx, |root, _| {
        assert_eq!(root.workbench_scroll.offset(), background);
    });
    let after = bounds(cx, last);
    assert!(
        after.top() < before.top(),
        "real wheel must move the last row"
    );
    contains(body, after, "last local action");
    contains(
        viewport,
        bounds(cx, "close-recovery"),
        "Close after scrolling",
    );
    let close = bounds(cx, "close-recovery");
    cx.simulate_click(close.center(), ev_gui::Modifiers::default());
    root.read_with(cx, |root, _| assert!(!root.recovery_open()));
    root.update(cx, Root::show_recovery_drafts);
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    root.read_with(cx, |root, _| assert!(!root.recovery_open()));
    wheel(cx, background_position, -200., 0.);
    root.read_with(cx, |root, _| {
        assert_ne!(
            root.workbench_scroll.offset(),
            background,
            "same wheel scrolls background after Escape"
        );
    });
}

#[ev_gui::test]
fn recovery_many_rows_scroll_to_pointer_recover_without_background_scroll(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    root.update(cx, |root, cx| {
        for id in 10..45 {
            root.persistence
                .pending
                .insert(key(id), (LocalState::default(), format!("draft {id}")));
        }
        root.show_recovery_drafts(cx);
    });
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.run_until_parked();
    let body = bounds(cx, "recovery-body");
    let last = "recover-local-0000000000000000000000000000002c";
    let before = bounds(cx, last);
    let background = root.read_with(cx, |root, _| root.workbench_scroll.offset());
    wheel(cx, body.center(), -300., -10000.);
    let after = bounds(cx, last);
    assert!(after.top() < before.top());
    contains(body, after, "last action");
    wheel(cx, body.center(), -300., -10000.);
    wheel(cx, point(px(10.), px(100.)), -300., -10000.);
    wheel(cx, body.center(), -300., 10000.);
    wheel(cx, body.center(), -300., 10000.);
    root.read_with(cx, |root, _| {
        assert_eq!(root.workbench_scroll.offset(), background);
    });
    wheel(cx, body.center(), 0., -10000.);
    let target = bounds(cx, last);
    cx.simulate_click(target.center(), ev_gui::Modifiers::default());
    cx.run_until_parked();
    root.read_with(cx, |root, cx| {
        assert!(!root.recovery_open());
        assert_eq!(root.selected, Some(key(44)));
        assert_eq!(root.retained[&key(44)].read(cx).box_text(cx), "draft 44");
    });
    cx.update(|window, cx| {
        assert!(
            root.read(cx).retained[&key(44)]
                .read(cx)
                .box_focused(window, cx)
        );
    });
}

#[ev_gui::test]
fn recovery_file_actions_fit_and_discard_only_confirmed_file(cx: &mut TestAppContext) {
    let directory = std::env::temp_dir().join(format!(
        "ev-recovery-layout-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let store = Arc::new(Store::<Snapshot>::open(directory.clone()).unwrap());
    let first = directory.join("recovery/first.json");
    let second = directory.join("recovery/second.json");
    let bytes = serde_json::to_vec(&serde_json::json!({
        "session": serde_json::to_string(&key(6)).unwrap(), "text": "preserved file draft"
    }))
    .unwrap();
    std::fs::write(&first, &bytes).unwrap();
    std::fs::write(&second, &bytes).unwrap();
    let (root, cx) = setup(cx);
    root.update(cx, |root, cx| {
        root.persistence.store = Some(store.clone());
        root.persistence.recoveries = vec![first.clone(), second.clone()];
        root.show_recovery_drafts(cx);
    });
    cx.simulate_resize(size(px(1000.), px(240.)));
    cx.run_until_parked();
    let body = bounds(cx, "recovery-body");
    contains(body, bounds(cx, "recover-file-first.json"), "file Recover");
    cx.simulate_resize(size(px(200.), px(240.)));
    cx.run_until_parked();
    let viewport = Bounds::new(point(px(0.), px(0.)), size(px(200.), px(240.)));
    contains(viewport, bounds(cx, "recovery-title"), "narrow title");
    contains(viewport, bounds(cx, "close-recovery"), "narrow Close");
    let body = bounds(cx, "recovery-body");
    let recover = bounds(cx, "recover-file-first.json");
    assert!(
        recover.left() >= body.left() && recover.right() <= body.right(),
        "narrow Recover {recover:?} outside body {body:?}"
    );
    reveal(cx, "discard-file-first.json");
    let body = bounds(cx, "recovery-body");
    let discard = bounds(cx, "discard-file-first.json");
    contains(body, discard, "file Discard");
    cx.simulate_click(discard.center(), ev_gui::Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        std::fs::read(&first).unwrap(),
        bytes,
        "first click only confirms"
    );
    root.read_with(cx, |root, _| {
        assert_eq!(root.persistence.discard_recovery.as_ref(), Some(&first));
    });
    reveal(cx, "discard-file-first.json");
    let confirm = bounds(cx, "discard-file-first.json");
    contains(body, confirm, "Confirm discard");
    cx.simulate_click(confirm.center(), ev_gui::Modifiers::default());
    cx.run_until_parked();
    assert!(!first.exists());
    assert_eq!(
        std::fs::read(&second).unwrap(),
        bytes,
        "other recovery remains exact"
    );
    root.read_with(cx, |root, _| {
        assert!(root.recovery_open());
        assert_eq!(root.persistence.recoveries, vec![second.clone()]);
    });
    reveal(cx, "recover-file-second.json");
    let recover = bounds(cx, "recover-file-second.json");
    contains(bounds(cx, "recovery-body"), recover, "remaining Recover");
    cx.simulate_click(recover.center(), ev_gui::Modifiers::default());
    cx.run_until_parked();
    root.read_with(cx, |root, cx| {
        assert!(!root.recovery_open());
        assert_eq!(root.selected, Some(key(6)));
        assert!(
            root.retained[&key(6)]
                .read(cx)
                .box_text(cx)
                .contains("preserved file draft")
        );
    });
    cx.update(|window, cx| {
        assert!(
            root.read(cx).retained[&key(6)]
                .read(cx)
                .box_focused(window, cx)
        );
    });
    root.update(cx, |root, _| root.persistence.store = None);
    drop(store);
    std::fs::remove_dir_all(directory).unwrap();
}
