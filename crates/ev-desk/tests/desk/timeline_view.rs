//! The Timeline view: a tab of where the session's time went, opened by
//! `/timeline`, Toggle Timeline (the palette), or the view menu, bound to
//! its conversation and restored with it.

use crate::common;

use common::{Bus, Rig};
use ev_desk::views::Body;
use ev_host::{Key, Modifiers, code};
use ev_live::timeline::Kind;

/// The subagent the fixture's session starts.
pub const CHILD: &str = "3101c761a308c47148089703573fe786";

/// A fixture journal of `ev-protocol`.
pub fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("fixture")
}

/// A finished session that runs three shell commands and a subagent,
/// whose child the source serves too.
pub fn rig() -> (Rig, Bus) {
    Rig::with_children(&fixture("timed"), "", &[(CHILD, &fixture("timed-child"))])
}

fn timelines(rig: &mut Rig) -> usize {
    rig.desk()
        .views()
        .iter()
        .filter(|v| matches!(v.body, Body::Timeline(_)))
        .count()
}

/// Waits until the Timeline on screen shows the session's spans.
pub fn laid_out(rig: &mut Rig) {
    rig.settle("the spans are laid out", |desk| {
        desk.shown_timeline_mut()
            .is_some_and(|v| v.snapshot().ready && v.snapshot().spans > 0)
    });
}

#[test]
fn slash_timeline_opens_the_sessions_spans_and_toggles_back() {
    let (mut rig, _bus) = rig();
    rig.desk().focus_composer();
    rig.nudge();
    rig.type_text("/timeline");
    rig.enter(false);
    laid_out(&mut rig);
    let serial = rig.desk().views().shown.expect("shown");
    assert_eq!(
        rig.desk()
            .views()
            .get(serial)
            .map(ev_desk::views::View::label),
        Some("Timeline")
    );
    let view = rig.desk().shown_timeline_mut().expect("on screen");
    let snap = view.snapshot().clone();
    let top: Vec<Kind> = snap.rows[0].iter().map(|s| s.kind).collect();
    assert_eq!(top, [Kind::Turn], "the turn on the first row");
    let kinds: Vec<Kind> = snap
        .rows
        .iter()
        .flat_map(|r| r.iter().map(|s| s.kind))
        .collect();
    assert!(kinds.contains(&Kind::Shell) && kinds.contains(&Kind::Subagent));
    assert!(
        snap.rows.iter().flat_map(|r| r.iter()).all(|s| !s.nested),
        "a subagent call is one span"
    );
    // the view has the keyboard; Toggle Timeline shows the conversation,
    // and again the same view
    rig.desk().run(ev_desk::keys::Action::ToggleTimeline);
    rig.pump();
    assert!(rig.desk().conversation_shown());
    rig.desk().run(ev_desk::keys::Action::ToggleTimeline);
    rig.pump();
    assert_eq!(rig.desk().views().shown, Some(serial));
    assert_eq!(timelines(&mut rig), 1);
}

#[test]
fn the_view_menu_and_the_palette_open_it() {
    let (mut rig, _bus) = rig();
    rig.click_label("Open view");
    rig.pump();
    rig.click_label("Timeline");
    laid_out(&mut rig);
    assert_eq!(timelines(&mut rig), 1);
    rig.desk().run(ev_desk::keys::Action::ToggleTimeline);
    rig.pump();
    assert!(rig.desk().conversation_shown());
    rig.cmd('k', code::K);
    rig.type_text("toggle timeline");
    let first = rig
        .desk()
        .palette()
        .and_then(|p| p.row(0).map(|r| r.label.clone()));
    assert_eq!(first.as_deref(), Some("Toggle Timeline"));
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    rig.pump();
    assert!(rig.desk().shown_timeline_mut().is_some(), "Enter shows it");
    assert_eq!(timelines(&mut rig), 1, "the same one");
}

#[test]
fn closing_the_conversation_closes_its_timeline_and_cmd_w_closes_the_tab() {
    let (mut rig, _bus) = rig();
    rig.desk().open_timeline_view();
    rig.pump();
    rig.cmd('w', code::W);
    rig.pump();
    assert_eq!(timelines(&mut rig), 0);
    assert!(rig.desk().conversation_shown(), "its conversation shows");
    rig.desk().open_timeline_view();
    rig.pump();
    assert_eq!(timelines(&mut rig), 1);
    rig.desk().close_tab(0);
    rig.pump();
    assert_eq!(timelines(&mut rig), 0);
}

#[test]
fn a_timeline_tab_comes_back_with_its_conversation() {
    let dir = tempfile::tempdir().expect("dir");
    {
        let (mut rig, _bus) = Rig::with_records(&fixture("timed"), dir.path());
        rig.pump();
        rig.desk().open_timeline_view();
        rig.nudge();
        rig.desk().shutdown();
    }
    let (mut rig, _bus) = Rig::with_records(&fixture("timed"), dir.path());
    rig.pump();
    assert_eq!(timelines(&mut rig), 1, "restored with its session's tab");
    let shown = rig.desk().views().shown.expect("on screen, as it was");
    assert!(matches!(
        rig.desk().views().get(shown).map(|v| &v.body),
        Some(Body::Timeline(_))
    ));
}
