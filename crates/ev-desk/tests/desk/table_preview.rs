//! Exercises the normal Open Preview command and real file tab, with fake reads.

use ev_desk::file_tabs::FileMode;
use ev_host::{Key, Modifiers, code};

use super::common::Rig;
use super::md_preview::{load, with_file};

fn wait_cell(rig: &mut Rig, text: &str) {
    for _ in 0..200 {
        rig.pump();
        if rig.center_of(text).is_some() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("did not present {text:?}");
}

#[test]
fn csv_preview_round_trips_the_same_dirty_editor_and_cursor() {
    let (mut rig, _) = with_file("report.CSV", "Market,Change\nBTC,0.15\n");
    let serial = rig.desk().views().shown.unwrap();
    let count = rig.desk().views().len();
    rig.key(Key::char('i'), Modifiers::NONE, code::I);
    rig.type_text("Edited_");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    let (draft, cursor) = {
        let tab = rig.desk().views().shown_file().unwrap();
        assert!(tab.dirty());
        let doc = tab.host.editor().document();
        (doc.text(), doc.cursor())
    };

    rig.preview_shortcut();
    wait_cell(&mut rig, "Edited_Market");
    assert!(rig.center_of("CSV preview").is_some());
    assert!(rig.center_of("0.15").is_some());
    assert_eq!(rig.desk().views().shown, Some(serial));
    assert_eq!(rig.desk().views().len(), count);

    rig.preview_shortcut();
    let tab = rig.desk().views().shown_file().unwrap();
    assert_eq!(tab.mode, FileMode::Edit);
    assert!(tab.dirty());
    let doc = tab.host.editor().document();
    assert_eq!((doc.text(), doc.cursor()), (draft, cursor));
    assert_eq!(rig.desk().views().shown, Some(serial));
    assert_eq!(rig.desk().views().len(), count);
}

#[test]
fn tsv_preview_uses_the_palette_and_pages_across_wide_records() {
    let keymap =
        ev_desk::shortcuts::Keymap::decode(Some(br#"{"app.file_preview":"cmd-shift-p"}"#)).unwrap();
    let (mut rig, bus) = Rig::with_keys(
        &super::common::journal_titled("Sheet", &[("hi", "hello")]),
        ev_desk::keys::Keys::new(keymap),
    );
    rig.desk().open_file("report.tsv", 0);
    rig.settle("file was asked for", |_| bus.file_calls().len() == 1);
    let text = (0..20)
        .map(|n| format!("Col{n}"))
        .collect::<Vec<_>>()
        .join("\t");
    load(&mut rig, &bus, 0, &text);
    rig.preview_shortcut();
    assert_eq!(
        rig.desk().views().shown_file().unwrap().mode,
        FileMode::Edit
    );

    rig.cmd('k', code::K);
    rig.type_text("Open Preview");
    rig.enter(false);
    wait_cell(&mut rig, "Col0");
    assert!(rig.center_of("TSV preview").is_some());
    assert!(rig.center_of("Col19").is_none());

    for _ in 0..20 {
        if rig.center_of("Col19").is_some() {
            break;
        }
        rig.click_label("Later columns");
        rig.pump();
    }
    assert!(rig.center_of("Col19").is_some());
    assert!(rig.center_of("Col0").is_none());
    rig.click_label("Earlier columns");
    assert!(rig.center_of("Col19").is_none());

    rig.key(Key::char('p'), Modifiers::META | Modifiers::SHIFT, code::P);
    assert_eq!(
        rig.desk().views().shown_file().unwrap().mode,
        FileMode::Edit
    );
}

fn hold_table_reply(rig: &mut Rig) -> ev_desk::wiring::Mail {
    use ev_desk::wiring::Mail;
    use ev_host::{Event, KeyEvent, KeyState, Waker};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let key = KeyEvent::new(KeyState::Down, Key::char('v'))
        .with_modifiers(Modifiers::META | Modifiers::SHIFT)
        .with_code(code::V);
    rig.send(Event::Key(key));
    for _ in 0..8 {
        assert!(rig.frame_once(), "Open Preview did not request a frame");
        if rig.desk().views().shown_file().unwrap().mode == FileMode::Preview {
            break; // no second frame can drain the worker mail
        }
    }
    assert_eq!(
        rig.desk().views().shown_file().unwrap().mode,
        FileMode::Preview,
    );

    let inbox = Arc::clone(rig.desk().inbox());
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut others = Vec::new();
    let answer = loop {
        assert!(Instant::now() < deadline, "table worker did not post");
        match inbox.pop() {
            Some(mail @ Mail::TablePreview(_)) => break mail,
            Some(other) => others.push(other),
            None => std::thread::sleep(Duration::from_millis(1)),
        }
    };
    let quiet = Waker::new(Arc::default(), Arc::new(|| {}));
    for other in others {
        inbox.push(other, &quiet);
    }
    answer
}

#[test]
fn a_held_reply_survives_close_and_reopen_without_stalling_the_new_preview() {
    use ev_host::Waker;
    use std::sync::Arc;

    let (mut rig, bus) = with_file("same.csv", "retired-cell,record\n");
    let first = rig.desk().views().shown.unwrap();
    let held = hold_table_reply(&mut rig);
    assert!(rig.center_of("retired-cell").is_none());

    rig.desk().close_view(first);
    rig.nudge();
    rig.settle("original tab closed", |desk| {
        desk.views().get(first).is_none()
    });
    rig.desk().open_file("same.csv", 0);
    rig.nudge();
    rig.settle("replacement file asked for", |_| {
        bus.file_calls().len() == 2
    });
    load(&mut rig, &bus, 1, "replacement-cell,record\n");
    let second = rig.desk().views().shown.unwrap();
    assert_ne!(first, second);
    rig.key(Key::char('i'), Modifiers::NONE, code::I);
    rig.type_text("draft-");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    let (draft, cursor) = {
        let tab = rig.desk().views().shown_file().unwrap();
        assert!(tab.dirty());
        let doc = tab.host.editor().document();
        (doc.text(), doc.cursor())
    };

    rig.preview_shortcut();
    assert_eq!(
        rig.desk().views().shown_file().unwrap().mode,
        FileMode::Preview,
    );
    assert!(rig.center_of("Preparing table preview…").is_some());
    assert!(rig.center_of("draft-replacement-cell").is_none());

    let quiet = Waker::new(Arc::default(), Arc::new(|| {}));
    rig.desk().inbox().push(held, &quiet);
    rig.nudge();
    wait_cell(&mut rig, "draft-replacement-cell");
    assert!(rig.center_of("replacement-cell").is_none());
    assert!(rig.center_of("retired-cell").is_none());
    assert_eq!(rig.desk().views().shown, Some(second));
    rig.preview_shortcut();
    let tab = rig.desk().views().shown_file().unwrap();
    assert_eq!(tab.mode, FileMode::Edit);
    assert!(tab.dirty());
    let doc = tab.host.editor().document();
    assert_eq!((doc.text(), doc.cursor()), (draft, cursor));
}

#[test]
fn scrolling_a_long_table_replaces_offscreen_rows_and_keeps_column_letters() {
    use ev_host::{Event, Scroll, ScrollUnit};
    use std::fmt::Write;

    let mut text = String::new();
    for row in 0..2_000 {
        writeln!(&mut text, "entry-{row},value-{row}").unwrap();
    }
    let (mut rig, _) = with_file("long.csv", &text);
    rig.preview_shortcut();
    wait_cell(&mut rig, "entry-0");
    assert!(rig.center_of("entry-200").is_none());
    let point = rig.center_of("entry-0").unwrap();
    rig.send(Event::Scroll(
        Scroll::new((0.0, -4_800.0), ScrollUnit::Pixels).with_position((point.x, point.y)),
    ));
    wait_cell(&mut rig, "entry-200");
    assert!(rig.center_of("entry-0").is_none());
    assert!(rig.center_of("A").is_some());
}
