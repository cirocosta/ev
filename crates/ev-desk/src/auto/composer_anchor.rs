//! Native captures of composer notices and fork placement.

use super::offscreen::Window;
use crate::app::Setup;
use ev_draw::geom::Rect;
use ev_ui::Role;
use std::path::Path;
use std::time::{Duration, Instant};

const NOTICE: &str = "Could not open the file. Choose another file from the Files panel and retry.";

fn field(window: &Window) -> Rect {
    window
        .script
        .handler()
        .geometry()
        .iter()
        .find(|n| {
            n.role() == Role::TextField
                && (n.label() == crate::chrome::empty::PLACEHOLDER
                    || n.label().starts_with("Send a message")
                    || n.label().starts_with("Steer the running turn"))
        })
        .expect("visible message field")
        .rect()
}

fn shows(window: &Window, text: &str) -> bool {
    window
        .script
        .handler()
        .geometry()
        .iter()
        .any(|n| n.label() == text)
}

fn capture(width: u16, dark: bool, directory: &Path) {
    let (source, firehose, keys) = super::MESSAGES.build();
    firehose.pause_live();
    let mut setup = Setup::new(source);
    setup.open = keys;
    setup.firehose = Some(firehose);
    setup.clock = crate::showcase::clock();
    let mut window = Window::new(setup, width, 800, dark);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        window.draw();
        if window
            .desk()
            .feed()
            .is_some_and(|f| f.snapshot().events > 0)
        {
            break;
        }
        assert!(Instant::now() < deadline, "staged session ready");
        std::thread::sleep(Duration::from_millis(5));
    }
    window
        .desk()
        .feed()
        .unwrap()
        .composer
        .field
        .set_text("Keep this draft.");
    window.draw();
    let before = field(&window);
    let name = format!("composer-{width}-{}", if dark { "dark" } else { "light" });
    window.save(directory, &format!("{name}-before"));
    window.desk().notify(NOTICE.to_owned());
    window.draw();
    assert!(shows(&window, NOTICE));
    assert_eq!(field(&window), before);
    window.save(directory, &format!("{name}-during"));
    window
        .script
        .advance(crate::app::NOTICE_FOR + Duration::from_secs(1));
    window.draw();
    assert!(!shows(&window, NOTICE));
    assert_eq!(field(&window), before);
    window.save(directory, &format!("{name}-after"));

    window
        .desk()
        .feed()
        .unwrap()
        .composer
        .field
        .set_text("/fork Compare the approaches");
    window.draw();
    assert!(shows(&window, "Fork · Files stay shared"));
    window.save(directory, &format!("{name}-fork"));

    let home = format!("home-{width}-{}", if dark { "dark" } else { "light" });
    let draft = "Review the current project.";
    let failure = "The provider refused this session. Reconnect in Settings and retry.";
    window.desk().stage_home(Vec::new(), draft);
    window.draw();
    let before = field(&window);
    window.save(directory, &format!("{home}-before"));
    window.desk().stage_home_prep(Some(failure));
    window.draw();
    assert!(shows(&window, failure));
    assert_eq!(field(&window), before);
    window.save(directory, &format!("{home}-during"));
    window.desk().stage_home(Vec::new(), draft);
    window.draw();
    assert!(!shows(&window, failure));
    assert_eq!(field(&window), before);
    window.save(directory, &format!("{home}-after"));
}

#[test]
#[ignore = "explicit Metal capture; EV_COMPOSER_CAPTURE names the output directory"]
fn native_inline_draft_captures() {
    use ev_host::{Button, Event, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, code};

    let output = std::env::var_os("EV_COMPOSER_CAPTURE").expect("capture directory");
    let directory = Path::new(&output);
    std::fs::create_dir_all(directory).unwrap();
    for (width, height) in [(960, 620), (460, 300)] {
        for dark in [false, true] {
            let (source, firehose, keys) = super::CALM.build();
            firehose.pause_live();
            let mut setup = Setup::new(source);
            setup.open = keys;
            setup.firehose = Some(firehose);
            setup.clock = crate::showcase::clock();
            let mut window = Window::new(setup, width, height, dark);
            wait_for(&mut window, "the session is ready", |w| {
                w.desk().feed().is_some_and(|f| f.snapshot().events > 0)
            });
            window.desk().focus_composer();
            window
                .desk()
                .feed()
                .unwrap()
                .composer
                .field
                .set_text("Review the greeting.");
            window.draw();
            let before = field(&window);
            assert!(window.desk().keyboard_in_composer());
            let compact_id = window.desk().feed().unwrap().composer.field_id.unwrap();
            let name = format!(
                "draft-{width}x{height}-{}",
                if dark { "dark" } else { "light" }
            );
            window.save(directory, &format!("{name}-before"));
            window.send(Event::Key(
                KeyEvent::new(KeyState::Down, Key::char('g'))
                    .with_modifiers(Modifiers::CTRL)
                    .with_code(code::G),
            ));
            wait_for(&mut window, "Vim takes focus", |w| {
                w.desk().keyboard_in_draft()
            });
            let geometry = window.script.handler().geometry();
            assert!(geometry.rect(compact_id).is_none());
            let save = geometry
                .iter()
                .find(|n| n.label() == "Save and Close")
                .unwrap()
                .rect();
            window.save(directory, &format!("{name}-open"));
            for kind in [PointerKind::Down, PointerKind::Up] {
                window.send(Event::Pointer(Pointer {
                    kind,
                    position: (save.x + save.w / 2.0, save.y + save.h / 2.0),
                    button: Some(Button::Left),
                    clicks: 1,
                    modifiers: Modifiers::NONE,
                    time: ev_host::Time::default(),
                }));
                window.draw();
            }
            wait_for(&mut window, "compact takes focus", |w| {
                w.desk().keyboard_in_composer()
            });
            assert_eq!(field(&window), before);
            window.save(directory, &format!("{name}-after"));
        }
    }
}

#[test]
#[ignore = "explicit Metal capture; EV_PANE_CAPTURE names the output directory"]
fn native_mixed_pane_captures() {
    use crate::pane_ops::pane_node;
    use ev_host::{Button, Event, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, code};

    let output = std::env::var_os("EV_PANE_CAPTURE").expect("capture directory");
    let directory = Path::new(&output);
    std::fs::create_dir_all(directory).unwrap();
    for (width, height, dark) in [(1080, 640, false), (820, 500, true)] {
        let (source, firehose, keys) = super::CALM.build();
        firehose.pause_live();
        let mut setup = Setup::new(source);
        setup.open = keys[..2].to_vec();
        setup.firehose = Some(firehose);
        setup.clock = crate::showcase::clock();
        let mut window = Window::new(setup, width, height, dark);
        let left = window.desk().panes.command();
        window.desk().open_session_beside(left, &keys[2]);
        let right = window.desk().panes.command();
        window.desk().open_session(&keys[0]);
        wait_for(&mut window, "left feed ready", |w| {
            w.desk().feed().is_some_and(|f| f.snapshot().events > 0)
        });
        let serial = window.desk().tabs.active_tab().unwrap().serial;
        let title = window.desk().feed().unwrap().label().to_owned();
        window
            .desk()
            .feed()
            .unwrap()
            .composer
            .field
            .set_text("Keep this draft in the short pane.");
        window.draw();
        let geometry = window.script.handler().geometry();
        let tab = geometry
            .iter()
            .find(|n| n.role() == Role::Tab && n.label() == title)
            .unwrap()
            .rect();
        let old_left = geometry.rect(pane_node(left)).unwrap();
        let old_right = geometry.rect(pane_node(right)).unwrap();
        let prefix = format!(
            "mixed-{width}x{height}-{}",
            if dark { "dark" } else { "light" }
        );
        window.save(directory, &format!("{prefix}-before"));
        let pointer = |kind, position| {
            Event::Pointer(Pointer {
                kind,
                position,
                button: Some(Button::Left),
                clicks: 1,
                modifiers: Modifiers::NONE,
                time: ev_host::Time::default(),
            })
        };
        let drop = (
            old_left.x + old_left.w * 0.5,
            old_left.y + old_left.h - 36.0,
        );
        window.send(pointer(
            PointerKind::Down,
            (tab.x + 18.0, tab.y + tab.h * 0.5),
        ));
        window.send(pointer(PointerKind::Moved, drop));
        window.save(directory, &format!("{prefix}-cue"));
        window.send(pointer(PointerKind::Up, drop));
        window.draw();
        let bottom = window
            .desk()
            .panes
            .placement(crate::panes::Resource::Session(serial))
            .unwrap();
        assert_ne!(bottom, left);
        let geometry = window.script.handler().geometry();
        let bottom = geometry.rect(pane_node(bottom)).unwrap();
        let top = geometry.rect(pane_node(left)).unwrap();
        assert_eq!(top.y + top.h, bottom.y);
        assert_eq!(geometry.rect(pane_node(right)), Some(old_right));
        window.save(directory, &format!("{prefix}-settled"));
        window.send(Event::Key(
            KeyEvent::new(KeyState::Down, Key::char('g'))
                .with_modifiers(Modifiers::CTRL)
                .with_code(code::G),
        ));
        wait_for(&mut window, "Vim takes focus in the stack", |w| {
            w.desk().keyboard_in_draft()
        });
        assert_eq!(
            window.desk().feed().unwrap().composer.field.text(),
            "Keep this draft in the short pane."
        );
        window.save(directory, &format!("{prefix}-draft"));
    }
}

#[test]
#[ignore = "explicit Metal capture; EV_COMPOSER_CAPTURE names the output directory"]
fn native_fork_captures() {
    use crate::persist::Persist;
    use crate::record::Records;
    use ev_host::{Event, Key, KeyEvent, KeyState, code};
    use std::sync::Arc;

    let output = std::env::var_os("EV_COMPOSER_CAPTURE").expect("capture directory");
    let directory = Path::new(&output);
    std::fs::create_dir_all(directory).expect("capture directory");
    for width in [640, 1200] {
        for move_focus in [false, true] {
            let state = tempfile::tempdir_in(directory).expect("private viewer state");
            let (release, gate) = tokio::sync::watch::channel(false);
            let (staged, source, right) = crate::staged::fork_capture(gate);
            let staged = Arc::new(staged);
            let mut setup = Setup::new(staged.clone());
            let (persist, restored) = Persist::open(Records::new(state.path())).unwrap();
            setup.persist = Some(persist);
            setup.restored = restored;
            setup.open = vec![source.clone()];
            setup.clock = crate::showcase::clock();
            let mut window = Window::new(setup, width, 800, false);
            wait_for(&mut window, "recorded source", |w| {
                w.desk().feed().unwrap().facts().fork_seq().is_some()
            });
            let draft = "Keep this right-pane draft.";
            let pending = "Creating or finishing fork…";
            if move_focus {
                let origin = window.desk().panes().command();
                window.desk().open_session_beside(origin, &right);
                window.desk().open_session(&right);
                wait_for(&mut window, "recorded right pane", |w| {
                    w.desk().feed().unwrap().facts().fork_seq().is_some()
                });
                window.desk().feed().unwrap().composer.field.set_text(draft);
                window.desk().open_session(&source);
            }

            window.desk().focus_composer();
            window
                .desk()
                .feed()
                .unwrap()
                .composer
                .field
                .set_text("/fork");
            window.draw();
            let index = window.desk().tabs.find(&source).unwrap();
            let source_field = focused_composer(&window);
            window.send(Event::Key(
                KeyEvent::new(KeyState::Down, Key::Enter).with_code(code::RETURN),
            ));
            wait_for(&mut window, pending, |w| {
                shows(w, pending) && staged.capture_fork_target().is_some()
            });
            let target = staged.capture_fork_target().unwrap();
            assert_eq!(focused_composer(&window), source_field);
            let right_field = if move_focus {
                window.save(directory, &format!("fork-{width}-pending-source-focus"));
                window.desk().open_session(&right);
                window.desk().focus_composer();
                window.draw();
                assert!(shows(&window, pending));
                let right_field = focused_composer(&window);
                assert_ne!(right_field, source_field);
                assert_eq!(window.desk().active_key(), Some(&right));
                assert_eq!(window.desk().feed().unwrap().composer.field.text(), draft);
                window.save(directory, &format!("fork-{width}-pending-right-focus"));
                Some(right_field)
            } else {
                None
            };

            release.send_replace(true);
            let fork_selected = !move_focus;
            wait_for(&mut window, "fork placed and source draft cleared", |w| {
                let desk = w.desk();
                let Some(fork) = desk.tabs.find(&target).and_then(|i| desk.tabs.get(i)) else {
                    return false;
                };
                let pane = &desk.panes().panes()[1];
                let resource = crate::panes::Resource::Session(fork.serial);
                assert_eq!(desk.panes().placement(resource), Some(pane.id()));
                assert_eq!(pane.selected() == Some(resource), fork_selected);
                desk.tabs
                    .get(index)
                    .unwrap()
                    .data
                    .composer
                    .field
                    .text()
                    .is_empty()
                    && (!fork_selected || fork.data.snapshot().events > 0)
            });
            if let Some(right_field) = right_field {
                assert_eq!(window.desk().active_key(), Some(&right));
                assert_eq!(window.desk().feed().unwrap().composer.field.text(), draft);
                assert_eq!(focused_composer(&window), right_field);
                window.save(directory, &format!("fork-{width}-settled-right-draft"));
            } else {
                assert_eq!(window.desk().active_key(), Some(&target));
                assert_ne!(focused_composer(&window), source_field);
                window.save(directory, &format!("fork-{width}-completed-fork-focus"));
            }
        }
    }
}

fn focused_composer(window: &Window) -> ev_ui::Id {
    let driver = window.script.handler();
    let id = driver.focused_node_id().expect("focused node");
    assert!(driver.geometry().iter().any(|n| {
        n.id() == id
            && n.role() == Role::TextField
            && (n.label().starts_with("Send a message")
                || n.label() == "Optional first prompt for the fork")
    }));
    id
}

fn wait_for(window: &mut Window, description: &str, mut ready: impl FnMut(&mut Window) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        window.draw();
        if ready(window) {
            return;
        }
        assert!(Instant::now() < deadline, "{description}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[ignore = "explicit Metal capture; EV_COMPOSER_CAPTURE names the output directory"]
fn native_composer_notice_captures() {
    let output = std::env::var_os("EV_COMPOSER_CAPTURE").expect("capture directory");
    let directory = Path::new(&output);
    std::fs::create_dir_all(directory).expect("capture directory");
    for width in [640, 1200] {
        for dark in [false, true] {
            capture(width, dark, directory);
        }
    }
}
