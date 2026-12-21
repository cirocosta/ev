//! Offscreen pictures of the Transcript page: both lists, wide and narrow,
//! light and dark.
use super::offscreen::Window;
use crate::app::Setup;
use ev_host::{Button, Event, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, code};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn wait(window: &mut Window, mut until: impl FnMut(&mut Window) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !until(window) {
        assert!(Instant::now() < deadline, "the page is not as expected");
        window.draw();
        std::thread::sleep(Duration::from_millis(5));
    }
    window.draw();
    window.draw();
}

fn click(window: &mut Window, label: &str) {
    let rect = window
        .script
        .handler()
        .geometry()
        .iter()
        .find(|node| node.label() == label)
        .unwrap_or_else(|| panic!("no {label:?}"))
        .rect();
    for kind in [PointerKind::Down, PointerKind::Up] {
        window.send(Event::Pointer(Pointer {
            kind,
            position: (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0),
            button: Some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: ev_host::Time::default(),
        }));
        window.draw();
    }
    window.draw();
}

fn press(window: &mut Window, key: Key, physical: u16) {
    for state in [KeyState::Down, KeyState::Up] {
        window.send(Event::Key(KeyEvent {
            state,
            key,
            code: physical,
            text: None,
            modifiers: Modifiers::NONE,
            repeat: false,
            time: ev_host::Time::default(),
        }));
        window.draw();
    }
    window.draw();
}

fn command_f(window: &mut Window) {
    window.send(Event::Key(KeyEvent {
        state: KeyState::Down,
        key: Key::char('f'),
        code: code::F,
        text: None,
        modifiers: Modifiers::META,
        repeat: false,
        time: ev_host::Time::default(),
    }));
    window.draw();
    window.draw();
    window.draw();
}

fn type_text(window: &mut Window, text: &str) {
    window.send(Event::Text(
        ev_host::TextEvent::Commit(text.to_owned()),
        ev_host::Time::default(),
    ));
    window.draw();
    window.draw();
    window.draw();
}

fn hover(window: &mut Window, starting: &str) {
    let rect = window
        .script
        .handler()
        .geometry()
        .iter()
        .find(|node| node.label().starts_with(starting))
        .unwrap_or_else(|| panic!("no {starting:?}"))
        .rect();
    window.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0),
    )));
    window.draw();
    window.draw();
    window.draw();
}

#[test]
#[ignore = "explicit offscreen Metal capture; EV_TRANSCRIPT_CAPTURE names the output directory"]
fn transcript_captures() {
    let output = std::env::var_os("EV_TRANSCRIPT_CAPTURE").expect("capture directory");
    let output = Path::new(&output);
    std::fs::create_dir_all(output).unwrap();
    for (size, width, height) in [("wide", 1180, 720), ("narrow", 620, 720)] {
        for (ink, dark) in [("light", false), ("dark", true)] {
            let (source, key) = crate::staged::prompted();
            let mut window = Window::new(Setup::new(Arc::new(source)), width, height, dark);
            window.desk().open_session(&key);
            wait(&mut window, |w| {
                w.desk()
                    .feed()
                    .is_some_and(|feed| feed.snapshot().rows.len() > 10)
            });
            let save = |window: &mut Window, name: &str| {
                window.save(output, &format!("{size}-{ink}-{name}"));
            };
            window.desk().open_transcript(&key, Some(1));
            wait(&mut window, |w| w.desk().transcript_loaded());
            save(&mut window, "1-context-first");
            press(&mut window, Key::Right, code::ARROW_RIGHT);
            press(&mut window, Key::Right, code::ARROW_RIGHT);
            save(&mut window, "2-context-third");
            click(&mut window, "You");
            for _ in 0..3 {
                press(&mut window, Key::Down, code::ARROW_DOWN);
            }
            save(&mut window, "3-context-result");
            click(&mut window, "Journal");
            save(&mut window, "4-journal");
            click(&mut window, "Not sent");
            save(&mut window, "5-journal-not-sent");
            click(&mut window, "JSON");
            save(&mut window, "6-json");
            click(&mut window, "Readable");
            click(&mut window, "All");
            command_f(&mut window);
            type_text(&mut window, "previous_image");
            save(&mut window, "7-find");
            type_text(&mut window, " nowhere");
            save(&mut window, "8-find-none");
            press(&mut window, Key::Escape, code::ESCAPE);
            press(&mut window, Key::Escape, code::ESCAPE);
            hover(&mut window, "Request 5, ");
            save(&mut window, "9-bar-tip");
        }
    }
}
