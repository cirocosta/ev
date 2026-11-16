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
