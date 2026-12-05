use super::*;
use ev_host::{Pointer, Script};
use ev_ui::{Geometry, Role};

thread_local! {
    static MOVES: RefCell<Vec<ScreenPoint>> = const { RefCell::new(Vec::new()) };
    static SHOT: RefCell<Option<std::path::PathBuf>> = const { RefCell::new(None) };
}

pub(super) fn capture_frame(ui: &mut Ui) {
    if SHOT.with_borrow(Option::is_some) {
        ui.capture(0);
    }
}

pub(super) fn save_frame(capture: &Capture) {
    if let Some(path) = SHOT.with_borrow_mut(Option::take) {
        super::super::write_png(&path, capture).expect("Metal gesture capture");
    }
}

fn shot(script: &mut Script<Windows>, id: WindowId, name: &str) {
    let Some(dir) = std::env::var_os("EV_SATELLITE_CAPTURE") else {
        return;
    };
    let path = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&path).unwrap();
    SHOT.with_borrow_mut(|shot| *shot = Some(path.join(format!("{name}.png"))));
    script.host_mut().window(id).unwrap().request_frame();
    script.frame(id);
    assert!(SHOT.with_borrow(Option::is_none));
}

fn tab_center(geometry: Geometry<'_>) -> (f32, f32) {
    let rect = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|node| node.role() == Role::Tab && node.interactive())
        .expect("presented session tab")
        .rect();
    (rect.x + rect.w / 3.0, rect.y + rect.h / 2.0)
}

fn pointer(script: &mut Script<Windows>, id: WindowId, kind: PointerKind, point: (f32, f32)) {
    script.send(
        id,
        Event::Pointer(
            Pointer::new(kind, point)
                .with_button(Button::Left)
                .with_clicks(1),
        ),
    );
    script.frame(id);
}

#[test]
fn source_capture_moves_one_live_tab_between_windows() {
    let (setup, _firehose) = crate::showcase::setup(
        ev_live::Params {
            sessions: 2,
            summary_changes_per_sec: 0.0,
            events_per_sec: 0.0,
            replay_events: 0,
            ..ev_live::Params::default()
        },
        2,
    );
    let [key, other] = setup.open.as_slice() else {
        panic!("expected two sessions");
    };
    let (key, other) = (key.clone(), other.clone());
    let mut windows = Windows::new(
        setup,
        None,
        Some(Box::new(|_, capture| save_frame(capture))),
    );
    windows.position = Position {
        to_screen: |window, (x, y)| {
            let origin = if window.size() == (720.0, 620.0) {
                MOVES.with_borrow(|moves| moves.last().copied()).unwrap()
            } else {
                ScreenPoint { x: 0.0, y: 0.0 }
            };
            Some(ScreenPoint {
                x: origin.x + f64::from(x),
                y: origin.y - f64::from(y),
            })
        },
        #[allow(clippy::cast_possible_truncation)]
        from_screen: |_, point| Some((point.x as f32, -point.y as f32)),
        move_canvas: |_, origin| {
            MOVES.with_borrow_mut(|moves| moves.push(origin));
            true
        },
    };
    let mut script = Script::new(windows);
    let main = script.handler().main.as_ref().expect("Metal stack");
    let id = main.window_id().unwrap();
    let owner = Rc::clone(&main.app().0);
    let (resource, home) = {
        let mut desk = owner.borrow_mut();
        let other_at = desk.tabs.find(&other).unwrap();
        desk.tabs
            .get_mut(other_at)
            .unwrap()
            .data
            .composer
            .set_box("main window draft");
        let tab = desk.tabs.active_tab_mut().unwrap();
        assert_eq!(tab.key, key);
        tab.data.composer.set_box("unsent across windows");
        (Resource::Session(tab.serial), desk.panes.command())
    };
    let assert_live = |expected: &str| {
        let desk = owner.borrow();
        assert_eq!(desk.tabs.len(), 2);
        let other_tab = desk.tabs.get(desk.tabs.find(&other).unwrap()).unwrap();
        assert_eq!(other_tab.data.composer.field.text(), "main window draft");
        assert!(
            desk.panes
                .placement(Resource::Session(other_tab.serial))
                .is_some()
        );
        let tab = desk.tabs.get(desk.tabs.find(&key).unwrap()).unwrap();
        assert_eq!(Resource::Session(tab.serial), resource);
        assert_eq!(tab.key, key);
        assert_eq!(tab.data.composer.field.text(), expected);
    };
    script.frame(id);
    let height = script.window(id).unwrap().size().1;
    let start = tab_center(script.handler().main.as_ref().unwrap().geometry());

    pointer(&mut script, id, PointerKind::Down, start);
    pointer(&mut script, id, PointerKind::Moved, (450.0, height + 40.0));
    assert_eq!(script.windows().len(), 2);
    pointer(&mut script, id, PointerKind::Moved, (530.0, height + 60.0));
    MOVES.with_borrow(|moves| {
        assert_eq!(moves.len(), 2);
        assert_ne!(moves[0], moves[1]);
    });
    assert_eq!(owner.borrow().panes.placement(resource), Some(home));
    assert_live("unsent across windows");
    script.send(id, Event::Focus(false));
    assert_eq!(script.windows(), vec![id]);
    assert_eq!(owner.borrow().panes.placement(resource), Some(home));
    script.send(id, Event::Focus(true));
    script.frame(id);

    for close in [false, true] {
        let start = tab_center(script.handler().main.as_ref().unwrap().geometry());
        pointer(&mut script, id, PointerKind::Down, start);
        let outside = (500.0, height + 55.0);
        pointer(&mut script, id, PointerKind::Moved, outside);
        let peer = script.handler().peer.as_ref().unwrap().window_id().unwrap();
        script.frame(peer);
        assert!(script.handler().peer.as_ref().unwrap().app().provisional);
        assert!(script.window(id).unwrap().is_focused());
        assert!(!script.window(peer).unwrap().is_focused());
        if !close {
            shot(&mut script, peer, "provisional");
        }
        script.send(
            id,
            Event::Pointer(Pointer::new(PointerKind::Up, outside).with_button(Button::Left)),
        );
        // A focus event after mouse-up cannot retroactively cancel the drop.
        script.send(id, Event::Focus(false));
        script.frame(id);
        assert!(owner.borrow().panes.placement(resource).is_none());
        assert!(!script.window(id).unwrap().is_focused());
        assert!(script.window(peer).unwrap().is_focused());
        assert!(
            script
                .handler()
                .peer
                .as_ref()
                .unwrap()
                .app()
                .presentation
                .panes
                .placement(resource)
                .is_some()
        );
        script.frame(id);
        script.frame(peer);
        assert_live("unsent across windows");
        assert!(
            owner
                .borrow_mut()
                .tabs
                .iter()
                .next()
                .unwrap()
                .data
                .watched()
        );
        if !close {
            shot(&mut script, peer, "detached");
        }
        if close {
            // Type without clicking or manually assigning composer focus.
            let focused: Vec<_> = script
                .windows()
                .into_iter()
                .filter(|id| script.window(*id).unwrap().is_focused())
                .collect();
            assert_eq!(focused, [peer]);
            script.send(
                focused[0],
                Event::Text(
                    ev_host::TextEvent::Commit("!".into()),
                    ev_host::Time::default(),
                ),
            );
            assert_live("unsent across windows");
            script.send(peer, Event::CloseRequested);
        } else {
            let at = tab_center(script.handler().peer.as_ref().unwrap().geometry());
            pointer(&mut script, peer, PointerKind::Down, at);
            assert!(
                script.handler().peer.as_ref().unwrap().app().drag(),
                "peer captured at {at:?}"
            );
            let origin = MOVES.with_borrow(|moves| *moves.last().unwrap());
            let main = script.handler().main.as_ref().unwrap();
            assert!(
                owner
                    .borrow()
                    .rejoin_slot(main.geometry(), Point::new(start.0, start.1), resource)
                    .is_some()
            );
            #[allow(clippy::cast_possible_truncation)]
            let drop_at = (start.0 - origin.x as f32, start.1 + origin.y as f32);
            pointer(&mut script, peer, PointerKind::Moved, drop_at);
            assert!(
                script.handler().peer.as_ref().unwrap().app().drag(),
                "peer still holds capture"
            );
            pointer(&mut script, peer, PointerKind::Up, drop_at);
        }
        assert_eq!(script.windows(), vec![id]);
        assert_eq!(owner.borrow().panes.placement(resource), Some(home));
        assert_live(if close {
            "unsent across windows!"
        } else {
            "unsent across windows"
        });
        script.frame(id);
        if !close {
            shot(&mut script, id, "rejoined");
        }
    }
}
