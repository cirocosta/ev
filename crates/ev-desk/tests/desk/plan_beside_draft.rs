//! The Plan line and the draft editor (Ctrl-G) together: the split sits
//! between the feed and the box, so the line stays above the box under
//! it, the footer still names the mode, and a draft with unsaved text is
//! work of the reader's that implementing does not run over.

use crate::common;

use common::Rig;
use common::plan::planning;
use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, code};

/// The tops of the nodes labelled `label`.
fn tops(rig: &Rig, label: &str) -> Vec<f32> {
    let geometry = rig.script.handler().geometry();
    let mut found: Vec<f32> = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .filter(|n| n.label() == label)
        .map(|n| n.rect().y)
        .collect();
    found.sort_by(f32::total_cmp);
    found
}

fn top(rig: &Rig, label: &str) -> f32 {
    *tops(rig, label)
        .first()
        .unwrap_or_else(|| panic!("no node labelled {label:?}"))
}

fn open_draft(rig: &mut Rig) {
    rig.cmd('l', code::L);
    rig.key(Key::char('g'), Modifiers::CTRL, code::G);
    rig.settle("the draft is loaded", |desk| {
        desk.feed()
            .and_then(|f| f.composer.draft.as_ref())
            .is_some_and(|d| *d.host.phase() == ev_desk::document::Phase::Ready)
    });
    rig.pump();
}

#[test]
fn the_line_sits_between_the_split_and_the_box_and_the_footer_names_the_mode() {
    let (mut rig, bus) = Rig::with_bus(&planning(Some("v1")));
    rig.plan_is_ready(&bus, "# Plan", "v1");
    let before = top(&rig, "Implement until complete");
    open_draft(&mut rig);
    rig.until_shown("Save and Close");
    rig.until_shown("Implement until complete");
    // the split is above the line, the line above the footer
    let header = top(&rig, "Save and Close");
    let line = top(&rig, "Implement until complete");
    let modes = tops(&rig, "Plan ready");
    assert_eq!(modes.len(), 1, "the line's state: {modes:?}");
    assert!(
        header < line,
        "the split ({header}) is above the line ({line})"
    );
    assert!(
        line <= before + 1.0,
        "the box did not move down: {line} vs {before}"
    );
    rig.settle_frame("the footer names the mode", |rig| {
        tops(rig, "Plan mode").len() == 1
    });
    let footer = top(&rig, "Plan mode");
    assert!(
        line < footer,
        "the footer ({footer}) is below the line ({line})"
    );
}

#[test]
fn a_draft_with_unsaved_text_keeps_the_plan_from_being_implemented() {
    let (mut rig, bus) = Rig::with_bus(&planning(Some("v1")));
    rig.plan_is_ready(&bus, "# Plan", "v1");
    open_draft(&mut rig);
    let press = |rig: &mut Rig, c: char| {
        let event = KeyEvent::new(KeyState::Down, Key::char(c)).with_text(&c.to_string());
        rig.send(Event::Key(event));
        rig.pump();
    };
    press(&mut rig, 'i');
    rig.type_text("half a thought");
    rig.click_label("Implement until complete");
    let notice = rig
        .desk()
        .feed()
        .and_then(|f| f.composer.notice().map(str::to_owned));
    assert!(
        notice
            .as_deref()
            .is_some_and(|n| n.contains("Your work is kept")),
        "{notice:?}"
    );
    // the editor still holds what was typed
    let held = rig
        .desk()
        .feed()
        .and_then(|f| f.composer.draft.as_ref().map(|d| d.host.editor().text()));
    assert_eq!(held.as_deref(), Some("half a thought"));
    common::barrier::nothing_was_sent(&mut rig, &bus);
}
