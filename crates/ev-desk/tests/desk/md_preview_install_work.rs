//! Accepting a worker's document costs the fixed viewport's rows, even
//! when every paragraph in a long file is new.

use crate::common::Rig;
use crate::md_preview::{shown, toggle, with_file};
use ev_desk::feed::model::rows_read_here;
use ev_host::{Key, KeyEvent, KeyState, TextEvent};

fn paragraphs(count: usize, prefix: &str) -> String {
    use std::fmt::Write as _;
    let mut text = String::new();
    for n in 0..count {
        writeln!(
            text,
            "{prefix} paragraph {n}. This row makes the document exceed the old size and line limits.\n"
        )
        .expect("string");
    }
    text
}

fn replace(rig: &mut Rig, text: String) {
    let doc = rig
        .desk()
        .shown_file_tab_mut()
        .expect("file")
        .host
        .editor_mut()
        .document_mut();
    let len = doc.buffer().len();
    let cx = ev_edit::doc::Cx::default();
    doc.text_event_in(
        &TextEvent::CommitReplacing {
            text,
            range: (0, len),
        },
        Some(0..len),
        &cx,
    );
    doc.key(&KeyEvent::new(KeyState::Down, Key::Escape), &cx);
    doc.goto_line(0);
}

fn accept_rows(rig: &mut Rig, count: usize) -> u64 {
    let gate = rig.desk().md_gate().clone();
    let before = gate.posted();
    gate.pass(1);
    gate.wait_posted(before);
    assert!(
        rig.desk().inbox().waiting(),
        "answer is queued before counting"
    );
    let before = rows_read_here();
    rig.pump();
    let reads = rows_read_here() - before;
    let revision = rig
        .desk()
        .shown_file_tab_mut()
        .expect("file")
        .host
        .editor()
        .document()
        .buffer()
        .revision();
    let preview = rig.desk().shown_preview().expect("preview");
    assert_eq!(preview.shown(), Some(revision), "answer was accepted");
    assert!(preview.drawn(), "visible rows finished preparing");
    assert_eq!(preview.document().rows.len(), count);
    reads
}

fn install_reads(count: usize, replacing: bool) -> u64 {
    // with_file always uses the same 1200 by 800 viewport and fixed
    // shaper; derivation is completed before the UI counter starts.
    let (mut rig, _bus) = with_file("README.md", &paragraphs(count, "before"));
    let gate = rig.desk().md_gate().clone();
    gate.hold(true);
    toggle(&mut rig);
    if replacing {
        accept_rows(&mut rig, count);
        shown(&mut rig);
        replace(&mut rig, paragraphs(count, "after"));
        rig.nudge();
        assert!(rig.desk().shown_preview().expect("preview").asking());
    }
    accept_rows(&mut rig, count)
}

fn assert_bounded(replacing: bool) {
    let small = install_reads(64, replacing);
    let large = install_reads(20_000, replacing);
    eprintln!("replacing={replacing}: 64 paragraphs={small}, 20000 paragraphs={large}");
    // 512 extra reads allow more than ten rows per viewport line for
    // normal visible preparation; the hidden paragraphs cannot each cost
    // a UI fetch to build their index.
    assert!(
        large <= small + 512,
        "UI reads grew with hidden rows: {small} -> {large}"
    );
}

#[test]
fn initial_preview_acceptance_reads_only_viewport_bounded_rows() {
    assert_bounded(false);
}

#[test]
fn broad_preview_replacement_reads_only_viewport_bounded_rows() {
    assert_bounded(true);
}
