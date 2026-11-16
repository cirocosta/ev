//! The Changes view: a tab of the session's changed files and the picked
//! file's diff, opened by Cmd-Shift-C, `/changes` or the palette, bound
//! to its conversation.

use crate::common;

use common::changes::{journal, net};
use common::{Bus, Rig};
use ev_desk::changes::Mode;
use ev_desk::views::Body;
use ev_host::{Key, Modifiers, code};

fn rig() -> (Rig, Bus) {
    Rig::with_bus(&journal(
        "Tidy the parser",
        &[("src/parse.rs", 3), ("README.md", 2), ("src/lex.rs", 1)],
    ))
}

/// The names of the files the Changes view on screen lists, in order.
fn listed(rig: &mut Rig) -> Vec<String> {
    let view = rig
        .desk()
        .views()
        .shown_changes()
        .expect("changes on screen");
    view.snapshot()
        .files
        .iter()
        .map(|f| f.short().to_owned())
        .collect()
}

fn cmd_shift_c(rig: &mut Rig) {
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
}

fn changes_count(rig: &mut Rig) -> usize {
    rig.desk()
        .views()
        .iter()
        .filter(|v| matches!(v.body, Body::Changes(_)))
        .count()
}

#[test]
fn cmd_shift_c_opens_the_files_and_the_first_files_net_diff() {
    let (mut rig, bus) = rig();
    cmd_shift_c(&mut rig);
    rig.settle("the files are listed", |desk| {
        desk.views()
            .shown_changes()
            .is_some_and(|v| v.snapshot().ready && v.snapshot().files.len() == 3)
    });
    assert_eq!(
        listed(&mut rig),
        ["README.md", "src/lex.rs", "src/parse.rs"],
        "by directory, then by name"
    );
    let serial = rig.desk().views().shown.expect("shown");
    assert_eq!(
        rig.desk()
            .views()
            .get(serial)
            .map(ev_desk::views::View::label),
        Some("Changes")
    );
    // the first file is picked and its net diff asked of the server
    rig.settle("the server is asked", |_| !bus.changes_calls().is_empty());
    bus.answer_changes(0, Ok(vec![net("/w/README.md", "old", "new readme")]));
    rig.settle("the net diff shows", |desk| {
        desk.views()
            .shown_changes()
            .is_some_and(|v| !v.diff_rows().is_empty())
    });
    // opening again shows the same view, never a second one
    rig.desk().activate_tab(0);
    rig.pump();
    cmd_shift_c(&mut rig);
    rig.pump();
    assert_eq!(rig.desk().views().shown, Some(serial));
    assert_eq!(changes_count(&mut rig), 1);
}

#[test]
fn keys_pick_files_switch_to_steps_and_esc_returns_to_the_conversation() {
    let (mut rig, bus) = rig();
    // the window is 1200 wide: without the sidebar the list and the diff
    // stand side by side
    rig.desk().run(ev_desk::keys::Action::ToggleSidebar);
    rig.desk().show_changes();
    rig.settle("the server is asked", |_| !bus.changes_calls().is_empty());
    bus.answer_changes(
        0,
        Ok(vec![
            net("/w/README.md", "a", "b"),
            net("/w/src/lex.rs", "c", "d"),
            net("/w/src/parse.rs", "e", "f"),
        ]),
    );
    rig.settle("the net diff shows", |desk| {
        desk.views()
            .shown_changes()
            .is_some_and(|v| !v.diff_rows().is_empty())
    });
    // j picks the next file; its net diff comes from the same answer
    rig.key(Key::char('j'), Modifiers::NONE, code::J);
    rig.settle("lex.rs shows", |desk| {
        desk.views().shown_changes().is_some_and(|v| {
            v.picked().is_some_and(|f| f.short() == "src/lex.rs")
                && v.diff_path().as_deref() == Some("/w/src/lex.rs")
        })
    });
    assert_eq!(
        bus.changes_calls().len(),
        1,
        "one answer serves the session"
    );
    rig.key(Key::Up, Modifiers::NONE, code::ARROW_UP);
    rig.pump();
    assert_eq!(
        rig.desk()
            .views()
            .shown_changes()
            .and_then(|v| v.picked())
            .map(|f| f.short().to_owned()),
        Some("README.md".to_owned())
    );
    // Enter switches to the steps: the call's line, then its diff
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    rig.settle("the steps show", |desk| {
        desk.views().shown_changes().is_some_and(|v| {
            v.mode == Mode::Steps && v.diff_rows().first().is_some_and(|k| k.starts_with("Tool"))
        })
    });
    // Esc: the conversation, with the Changes tab still open
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.pump();
    assert!(rig.desk().conversation_shown());
    assert_eq!(changes_count(&mut rig), 1, "the tab stays open");
}

#[test]
fn closing_the_conversation_closes_its_changes() {
    let (mut rig, _bus) = rig();
    rig.desk().show_changes();
    rig.pump();
    assert_eq!(changes_count(&mut rig), 1);
    rig.desk().close_tab(0);
    rig.pump();
    assert_eq!(changes_count(&mut rig), 0);
}

#[test]
fn a_narrow_window_shows_the_list_then_the_diff_with_a_way_back() {
    let (mut rig, bus) = rig();
    // 928 wide beside the sidebar: narrow
    rig.desk().show_changes();
    rig.settle("the server is asked", |_| !bus.changes_calls().is_empty());
    bus.answer_changes(0, Ok(vec![net("/w/README.md", "a", "b")]));
    rig.settle("listed", |desk| {
        desk.views()
            .shown_changes()
            .is_some_and(|v| v.snapshot().files.len() == 3)
    });
    assert!(
        common::views::tree_node(&rig, "Show in transcript").is_none(),
        "the list alone"
    );
    // Return opens the picked file's diff, under "‹ 3 files"
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    rig.settle("the diff shows", |desk| {
        desk.views()
            .shown_changes()
            .is_some_and(|v| v.detail && !v.diff_rows().is_empty())
    });
    assert!(common::views::tree_node(&rig, "\u{2039} 3 files").is_some());
    assert!(common::views::tree_node(&rig, "Show in transcript").is_some());
    // Esc goes back to the list first, then to the conversation
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.pump();
    assert!(
        rig.desk()
            .views()
            .shown_changes()
            .is_some_and(|v| !v.detail)
    );
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.pump();
    assert!(rig.desk().conversation_shown());
}

#[test]
fn steps_asked_before_the_list_arrives_show_when_it_does() {
    let (mut rig, _bus) = rig();
    rig.desk().show_changes();
    rig.desk().shown_changes_mut().expect("changes").mode = Mode::Steps;
    rig.settle("the steps show", |desk| {
        desk.views().shown_changes().is_some_and(|v| {
            matches!(v.steps, ev_desk::changes::Fetch::Ready(..)) && !v.diff_rows().is_empty()
        })
    });
}

/// The Changes view on screen, its server asked and answered for every
/// file, the first file's diff shown.
fn answered(rig: &mut Rig, bus: &Bus) {
    rig.desk().show_changes();
    rig.settle("the server is asked", |_| !bus.changes_calls().is_empty());
    bus.answer_changes(
        0,
        Ok(vec![
            net("/w/README.md", "a", "b"),
            net("/w/src/lex.rs", "c", "d"),
            net("/w/src/parse.rs", "e", "f"),
        ]),
    );
    rig.settle("the net diff shows", |desk| {
        desk.views()
            .shown_changes()
            .is_some_and(|v| !v.diff_rows().is_empty())
    });
}

#[test]
fn the_tab_says_the_sessions_totals() {
    let (mut rig, bus) = rig();
    answered(&mut rig, &bus);
    // 3 + 2 + 1 lines added, one removed by each edit
    let strip = |rig: &Rig, label: &str| rig.rect_of(label).is_some_and(|(_, y, _, _)| y < 40.0);
    assert!(
        strip(&rig, "+6") && strip(&rig, "-3"),
        "the counts are in the tab"
    );
}

#[test]
fn an_answer_that_comes_while_the_view_is_hidden_shows_when_it_does() {
    let (mut rig, bus) = rig();
    rig.desk().show_changes();
    rig.settle("the server is asked", |_| !bus.changes_calls().is_empty());
    // the conversation is shown, then the server answers
    rig.desk().activate_tab(0);
    rig.pump();
    assert!(rig.desk().conversation_shown());
    let taken = rig.desk().changes_consumed();
    bus.answer_changes(0, Ok(vec![net("/w/README.md", "a", "b")]));
    rig.settle("the answer is taken", |desk| {
        desk.changes_consumed() > taken
    });
    rig.desk().show_changes();
    rig.pump();
    assert!(
        rig.desk()
            .views()
            .shown_changes()
            .is_some_and(|v| v.diff_path().as_deref() == Some("/w/README.md")),
        "the diff taken while hidden shows"
    );
    assert_eq!(bus.changes_calls().len(), 1, "nothing asked again");
}

#[test]
fn an_answer_for_a_file_no_longer_picked_is_dropped() {
    let (mut rig, bus) = rig();
    rig.desk().run(ev_desk::keys::Action::ToggleSidebar);
    rig.desk().show_changes();
    rig.settle("the server is asked", |_| !bus.changes_calls().is_empty());
    // README.md is asked; the reader moves to lex.rs before the answer
    rig.key(Key::char('j'), Modifiers::NONE, code::J);
    rig.pump();
    let taken = rig.desk().changes_consumed();
    bus.answer_changes(
        0,
        Ok(vec![
            net("/w/README.md", "a", "readme"),
            net("/w/src/lex.rs", "c", "lex"),
        ]),
    );
    // both answers come; the barrier says both were taken
    rig.settle("both answers are taken", |desk| {
        desk.changes_consumed() >= taken + 2
    });
    let view = rig.desk().views().shown_changes().expect("changes");
    assert_eq!(
        view.picked().map(|f| f.short().to_owned()).as_deref(),
        Some("src/lex.rs")
    );
    assert_eq!(view.diff_path().as_deref(), Some("/w/src/lex.rs"));
}

#[test]
fn a_refused_net_diff_says_why_and_retry_asks_again() {
    let (mut rig, bus) = rig();
    rig.desk().run(ev_desk::keys::Action::ToggleSidebar);
    rig.desk().show_changes();
    rig.settle("the server is asked", |_| !bus.changes_calls().is_empty());
    bus.answer_changes(0, Err("the journal cannot be read"));
    rig.settle("the reason shows", |desk| {
        desk.views()
            .shown_changes()
            .is_some_and(|v| matches!(v.net, ev_desk::changes::Fetch::Failed(..)))
    });
    rig.pump();
    assert!(common::views::tree_node(&rig, "No net diff: the journal cannot be read").is_some());
    rig.click_label("Retry");
    rig.settle("the server is asked again", |_| {
        bus.changes_calls().len() == 2
    });
}

#[test]
fn show_in_transcript_shows_the_conversation_and_edit_opens_the_file() {
    let (mut rig, bus) = rig();
    rig.desk().run(ev_desk::keys::Action::ToggleSidebar);
    answered(&mut rig, &bus);
    rig.click_label("Edit");
    rig.settle("the file is asked for", |_| !bus.file_calls().is_empty());
    assert_eq!(bus.file_calls()[0].0, "README.md");
    assert!(rig.desk().views().shown_file().is_some(), "in a file tab");
    // back to Changes; Show in transcript leaves it open
    rig.desk().show_changes();
    rig.nudge();
    rig.click_label("Show in transcript");
    rig.pump();
    assert!(rig.desk().conversation_shown());
    assert_eq!(changes_count(&mut rig), 1, "the Changes tab stays open");
}

#[test]
fn a_changes_tab_comes_back_with_its_conversation() {
    let dir = tempfile::tempdir().expect("dir");
    {
        let (mut rig, _bus) = Rig::with_records(
            &journal("Tidy the parser", &[("src/parse.rs", 3)]),
            dir.path(),
        );
        rig.desk().show_changes();
        rig.nudge();
        rig.desk().shutdown();
    }
    let (mut rig, _bus) = Rig::with_records(
        &journal("Tidy the parser", &[("src/parse.rs", 3)]),
        dir.path(),
    );
    rig.pump();
    assert_eq!(
        changes_count(&mut rig),
        1,
        "restored with its session's tab"
    );
    let shown = rig.desk().views().shown.expect("on screen, as it was");
    assert!(matches!(
        rig.desk().views().get(shown).map(|v| &v.body),
        Some(Body::Changes(_))
    ));
}
