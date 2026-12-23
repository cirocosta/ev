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
fn closing_a_table_draft_reveals_the_editor_and_cancels_pending_preview() {
    let (mut rig, _) = with_file("report.csv", "Market,Change\n");
    let serial = rig.desk().views().shown.unwrap();
    rig.key(Key::char('i'), Modifiers::NONE, code::I);
    rig.type_text("New");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.preview_shortcut();
    wait_cell(&mut rig, "NewMarket");
    rig.cmd('w', code::W);
    assert!(rig.center_of("Cancel").is_some());
    rig.preview_shortcut();
    rig.click_label("Cancel");
    assert!(rig.desk().views().shown_file().unwrap().dirty());

    let toggle = ev_desk::keys::Action::ToggleFilePreview.menu_id();
    rig.script.command(ev_host::Command::Menu(toggle));
    rig.desk().close_view(serial);
    rig.nudge();
    rig.click_label("Discard draft");
    assert!(rig.desk().views().get(serial).is_none());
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
fn csv_preview_keeps_its_scroll_when_reselecting_the_tab() {
    table_scroll_round_trip("long.csv", ',');
}

#[test]
fn tsv_preview_keeps_its_scroll_when_reselecting_the_tab() {
    table_scroll_round_trip("long.tsv", '\t');
}

fn table_scroll_round_trip(path: &str, separator: char) {
    use ev_host::{Event, Scroll, ScrollUnit};
    use std::fmt::Write;

    let mut text = String::new();
    for row in 0..2_000 {
        writeln!(&mut text, "entry-{row}{separator}value-{row}").unwrap();
    }
    let (mut rig, _) = with_file(path, &text);
    let serial = rig.desk().views().shown.unwrap();
    rig.preview_shortcut();
    wait_cell(&mut rig, "entry-0");
    let point = rig.center_of("entry-0").unwrap();
    rig.send(Event::Scroll(
        Scroll::new((0.0, -4_800.0), ScrollUnit::Pixels).with_position((point.x, point.y)),
    ));
    wait_cell(&mut rig, "entry-200");
    let before = rig.center_of("entry-200").unwrap();
    rig.desk().open_file("other.txt", 0);
    rig.nudge();
    assert_ne!(rig.desk().views().shown, Some(serial));
    assert!(rig.center_of("entry-200").is_none());
    let hidden = rig.frames();
    for frame in 0..12 {
        rig.resize(
            super::common::WIDTH + if frame % 2 == 0 { 1.0 } else { 0.0 },
            super::common::HEIGHT,
        );
        rig.nudge();
    }
    assert!(
        rig.frames() >= hidden + 12,
        "the preview stayed hidden past the UI state grace period"
    );

    rig.desk().show_file(serial);
    rig.nudge();
    rig.pump();
    let after = rig
        .center_of("entry-200")
        .expect("the same table cell after reselecting");
    assert!((after.y - before.y).abs() <= 1.0, "{before:?} -> {after:?}");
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

fn semantics(rig: &Rig) -> Option<&ev_host::Semantics> {
    rig.script
        .window(rig.window)?
        .semantics()
        .map(AsRef::as_ref)
}

#[test]
fn only_visible_fields_publish_their_unabridged_values_and_stable_coordinates() {
    use ev_host::{Event, Scroll, ScrollUnit, SemanticRole};

    let value = format!("a\"quote\r\n{}end", "長".repeat(180));
    let header = format!(
        "marker,,\"{}\"{}",
        value.replace('"', "\"\""),
        ",data".repeat(17)
    );
    let text = format!("{header}\nshort\n{}", "entry,second\n".repeat(500));
    let (mut rig, _) = with_file("wide.csv", &text);
    rig.preview_shortcut();
    wait_cell(&mut rig, "marker");
    let nodes = &semantics(&rig).expect("published cells").nodes;
    assert!(nodes.len() < 500);
    let first = nodes.iter().find(|n| n.label == "Row 1, column A").unwrap();
    assert_eq!(first.role, SemanticRole::StaticText);
    assert_eq!(first.actions, []);
    assert!(first.rect.width > 0.0 && first.rect.height > 0.0);
    assert_eq!(first.value, "marker");
    let key = first.key;
    assert!(
        nodes
            .iter()
            .any(|n| n.label == "Row 1, column B" && n.value.is_empty())
    );
    assert!(!nodes.iter().any(|n| n.label == "Row 2, column B"));
    assert!(
        nodes
            .iter()
            .any(|n| n.label == "Row 1, column C" && n.value == value)
    );
    let updates = rig.script.window(rig.window).unwrap().semantics_updates();
    rig.nudge();
    assert_eq!(
        rig.script.window(rig.window).unwrap().semantics_updates(),
        updates
    );
    rig.click_label("Later columns");
    let page = &semantics(&rig).expect("next page").nodes;
    assert!(page.iter().any(|n| n.value == "data"));
    assert!(page.iter().all(|n| n.key != key));
    rig.click_label("Earlier columns");
    let page = &semantics(&rig).unwrap().nodes;
    assert!(page.iter().any(|n| n.value == "marker" && n.key == key));
    let point = rig.center_of("marker").unwrap();
    rig.send(Event::Scroll(
        Scroll::new((0.0, -4_800.0), ScrollUnit::Pixels).with_position((point.x, point.y)),
    ));
    rig.pump();
    let scrolled = &semantics(&rig).unwrap().nodes;
    assert!(scrolled.iter().all(|n| n.key != key));
    assert!(
        scrolled
            .iter()
            .any(|n| n.label == "Row 201, column B" && n.value == "second")
    );
    rig.preview_shortcut();
    assert!(semantics(&rig).is_none());
}

#[test]
fn a_focused_grid_keeps_the_adjacent_home_draft_readable() {
    use ev_desk::home_semantics::{MESSAGE, base};

    let (mut rig, _) = with_file("grid.tsv", "anchor\tsecond\n");
    rig.preview_shortcut();
    wait_cell(&mut rig, "anchor");
    rig.desk().open_home();
    rig.nudge();
    rig.type_text("draft for later");
    rig.key(
        Key::Right,
        Modifiers::META | Modifiers::ALT,
        code::ARROW_RIGHT,
    );
    assert_eq!(rig.desk().panes().panes().len(), 2);
    rig.click_label("anchor");
    let nodes = &semantics(&rig).expect("grid and home").nodes;
    assert!(
        nodes
            .iter()
            .any(|n| base(n.key) == MESSAGE && n.value == "draft for later")
    );
    assert!(
        nodes
            .iter()
            .any(|n| n.label == "Row 1, column A" && n.value == "anchor")
    );
    rig.preview_shortcut();
    let nodes = &semantics(&rig).expect("home remains").nodes;
    assert!(
        nodes
            .iter()
            .any(|n| base(n.key) == MESSAGE && n.value == "draft for later")
    );
    assert!(nodes.iter().all(|n| n.value != "anchor"));
}

#[test]
fn closing_a_preview_retires_its_cells_and_keys() {
    let (mut rig, bus) = with_file("same.csv", "original\n");
    rig.preview_shortcut();
    wait_cell(&mut rig, "original");
    let first = semantics(&rig).unwrap().nodes[0].key;
    let serial = rig.desk().views().shown.unwrap();
    let updates = rig.script.window(rig.window).unwrap().semantics_updates();
    rig.send(ev_host::Event::Visibility(false));
    rig.desk().close_view(serial);
    rig.pump();
    assert_eq!(
        rig.script.window(rig.window).unwrap().semantics_updates(),
        updates
    );
    rig.nudge();
    rig.settle("file closed", |desk| desk.views().get(serial).is_none());
    assert!(semantics(&rig).is_none());
    rig.desk().open_file("same.csv", 0);
    rig.nudge();
    rig.settle("file reopened", |_| bus.file_calls().len() == 2);
    load(&mut rig, &bus, 1, "new-value\n");
    rig.preview_shortcut();
    wait_cell(&mut rig, "new-value");
    let cell = &semantics(&rig).unwrap().nodes[0];
    assert_eq!(cell.value, "new-value");
    assert_ne!(first, cell.key);
}

#[test]
fn a_scroll_keeps_each_overlapping_cell_readable_on_every_frame() {
    use ev_host::{Event, Scroll, ScrollUnit};
    use std::fmt::Write;

    let mut text = String::new();
    for row in 0..200 {
        writeln!(&mut text, "sample-{row},value-{row}").unwrap();
    }
    let (mut rig, _) = with_file("scroll.csv", &text);
    rig.preview_shortcut();
    wait_cell(&mut rig, "sample-5");
    let point = rig.center_of("sample-5").unwrap();
    let cell = |rig: &Rig| {
        semantics(rig)
            .and_then(|snapshot| snapshot.nodes.iter().find(|node| node.value == "sample-5"))
            .cloned()
            .expect("a small scroll must not retire a cell that stayed visible")
    };
    let first = cell(&rig);
    for distance in [1.0, 24.0, 0.5, -12.5] {
        rig.send(Event::Scroll(
            Scroll::new((0.0, -distance), ScrollUnit::Pixels).with_position((point.x, point.y)),
        ));
        let mut frames = 0;
        while rig.frame_once() {
            frames += 1;
            assert!(frames < 10);
            let node = cell(&rig);
            assert_eq!(node.key, first.key);
            let geometry = rig.script.handler().geometry();
            let text = geometry.iter().find(|n| n.label() == "sample-5").unwrap();
            let parent = geometry.node(text.parent().unwrap()).unwrap();
            let visible = parent.rect().intersect(parent.clip());
            assert_eq!(
                node.rect,
                ev_host::Rect {
                    x: visible.x,
                    y: visible.y,
                    width: visible.w,
                    height: visible.h,
                }
            );
        }
        assert!(frames > 0);
    }
    assert_ne!(first.rect, cell(&rig).rect);
}
