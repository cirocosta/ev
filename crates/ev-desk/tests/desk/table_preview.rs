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

#[test]
fn switching_file_types_does_not_adopt_a_table_into_a_new_tab() {
    let (mut rig, bus) = with_file("one.csv", &"old,record\n".repeat(9_999));
    let first = rig.desk().views().shown.unwrap();
    rig.preview_shortcut();
    rig.desk().open_file("two.tsv", 0);
    rig.settle("replacement file was asked for", |_| {
        bus.file_calls().len() == 2
    });
    load(&mut rig, &bus, 1, "new\trecord\n");
    let second = rig.desk().views().shown.unwrap();
    assert_ne!(first, second);
    rig.desk().close_view(first);
    rig.preview_shortcut();
    wait_cell(&mut rig, "new");
    assert!(rig.center_of("old").is_none());
    assert_eq!(rig.desk().views().shown, Some(second));
    assert!(rig.desk().views().get(first).is_none());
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
