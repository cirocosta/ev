//! Tab strip evidence from the production Metal renderer and synthetic sessions.

use super::offscreen::Window;

#[test]
#[ignore = "explicit offscreen capture; EV_TAB_STRIP_CAPTURE names the output directory"]
fn tab_strip_captures() {
    let directory = std::path::PathBuf::from(
        std::env::var_os("EV_TAB_STRIP_CAPTURE").expect("capture directory"),
    );
    std::fs::create_dir_all(&directory).expect("capture directory");
    for (name, width, count) in [("wide", 1000, 3), ("narrow", 640, 8)] {
        let (setup, _firehose) = crate::showcase::setup(
            ev_live::Params {
                sessions: count,
                summary_changes_per_sec: 0.0,
                events_per_sec: 0.0,
                replay_events: 0,
                ..ev_live::Params::default()
            },
            count,
        );
        let mut window = Window::new(setup, width, 440, false);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            window.draw();
            if window.desk().tabs().iter().count() == count {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "synthetic tabs ready");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        window.save(&directory, name);
        if name == "narrow" {
            capture_reorder(&mut window, &directory);
        }
    }
}

fn capture_reorder(window: &mut Window, directory: &std::path::Path) {
    use ev_host::{Button, Event, Pointer, PointerKind};

    let pane = window.desk().panes().command();
    let order = window.desk().panes().pane(pane).unwrap().tabs().to_vec();
    let (first, viewport) = {
        let geometry = window.script.handler().geometry();
        let node = geometry
            .iter()
            .find(|node| node.role() == ev_ui::Role::Tab)
            .unwrap();
        (node.rect(), node.clip())
    };
    let send = |window: &mut Window, kind, x| {
        let mut pointer = Pointer::new(kind, (x, first.y + first.h / 2.0));
        pointer.button = Some(Button::Left);
        window.send(Event::Pointer(pointer));
    };
    let start = first.x + 24.0;
    let edge = viewport.max().x - 4.0;
    window.save(directory, "drag-00");
    send(window, PointerKind::Down, start);
    for step in 1..=5 {
        let x = start + (edge - start) * f32::from(step) / 5.0;
        send(window, PointerKind::Moved, x);
        save_drag_frame(window, directory, step);
    }
    for step in 6..=20 {
        save_drag_frame(window, directory, step);
    }
    assert_eq!(window.desk().panes().pane(pane).unwrap().tabs(), order);
    send(window, PointerKind::Up, edge);
    save_drag_frame(window, directory, 21);
    let tabs = window.desk().panes().pane(pane).unwrap().tabs();
    assert_eq!(tabs.last(), order.first());
    assert_eq!(&tabs[..tabs.len() - 1], &order[1..]);
}

fn save_drag_frame(window: &mut Window, directory: &std::path::Path, step: u8) {
    window.script.advance(std::time::Duration::from_millis(50));
    window.save(directory, &format!("drag-{step:02}"));
}

/// Where keys are written: the view menu, the palette, the shortcuts
/// page and the canvas's help line.
#[test]
#[ignore = "explicit offscreen capture; EV_SHORTCUT_CAPTURE names the output directory"]
fn shortcut_captures() {
    use crate::palette::Scope;
    use crate::settings::Tab;

    let directory = std::path::PathBuf::from(
        std::env::var_os("EV_SHORTCUT_CAPTURE").expect("capture directory"),
    );
    std::fs::create_dir_all(&directory).expect("capture directory");
    for (ink, dark) in [("light", false), ("dark", true)] {
        let (setup, _firehose) = crate::showcase::setup(
            ev_live::Params {
                sessions: 3,
                summary_changes_per_sec: 0.0,
                events_per_sec: 0.0,
                ..ev_live::Params::default()
            },
            1,
        );
        let mut window = Window::new(setup, 1000, 720, dark);
        let mut pose = |name: &str, set: &dyn Fn(&mut crate::app::Desk)| {
            // the rows come from workers: give them a moment
            for step in 0..60 {
                if step == 10 {
                    set(window.desk());
                }
                window.draw();
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            window.save(&directory, &format!("{name}-{ink}"));
        };
        pose("view-menu", &|desk| desk.stage_view_menu(1));
        pose("palette", &|desk| {
            desk.view_menu = None;
            desk.toggle_palette(Scope::Actions);
        });
        pose("palette-move", &|desk| {
            if let Some(palette) = desk.palette_mut() {
                palette.query.set_text("cmd-alt");
                palette.filter("cmd-alt");
            }
        });
        pose("canvas-help", &|desk| {
            desk.toggle_palette(Scope::Actions);
            if let Some(at) = desk.tabs.active() {
                desk.begin_canvas(at);
            }
        });
        pose("settings-shortcuts", &|desk| {
            desk.canvas = None;
            desk.pose_settings(Tab::Shortcuts, false);
        });
        pose("settings-recording", &|desk| {
            desk.pose_settings(Tab::Shortcuts, true);
        });
    }
}
