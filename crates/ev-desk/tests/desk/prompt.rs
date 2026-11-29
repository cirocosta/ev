//! The Prompt control at the end of a turn: it opens the Prompt view with what
//! `Hub::turn_prompt` returns for that turn.

use crate::common;

use common::Rig;
use ev_desk::feed::hit::Hit;
use ev_live::RowBody;
use ev_ui::Click;
use ev_ui::surface::SurfaceHit;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");

fn journal() -> String {
    let text = std::fs::read_to_string(format!("{FIXTURES}/idle.jsonl")).expect("fixture");
    // the whole first turn: its Prompt control is on its last line
    text.lines().take(17).collect::<Vec<_>>().join("\n")
}

fn click_prompt(rig: &mut Rig) {
    // record-backed fixtures return before their journal has arrived.
    rig.settle("the Prompt control's turn end", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.snapshot()
                .rows
                .iter()
                .any(|row| matches!(&*row.body, RowBody::TurnEnd(_)))
        })
    });
    let (index, id) = {
        let feed = rig.desk().feed().expect("feed");
        let rows = feed.snapshot().rows.clone();
        let at = (0..rows.len())
            .find(|&i| {
                rows.get(i)
                    .is_some_and(|r| matches!(&*r.body, RowBody::TurnEnd(_)))
            })
            .expect("a turn end");
        (at, rows.get(at).expect("row").id.0)
    };
    let click = Click {
        hit: SurfaceHit {
            index,
            id,
            present: true,
            hit: Some(Hit::Prompt.id()),
            local: ev_draw::geom::Point::default(),
        },
        double: false,
    };
    rig.desk().feed_click(&click);
    rig.nudge();
}

/// Pumps until a node with `label` is on screen.
fn await_label(rig: &mut Rig, label: &str) {
    let started = std::time::Instant::now();
    while rig.center_of(label).is_none() {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "the window never showed {label:?}"
        );
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[test]
fn the_prompt_control_opens_the_prompt_view_with_the_turns_prompt() {
    let mut rig = Rig::with_journal(&journal());
    assert!(rig.center_of("Prompt").is_none(), "no Prompt view before");
    click_prompt(&mut rig);
    // the tab, then the blocks the data plane answered with
    await_label(&mut rig, "Prompt");
    await_label(&mut rig, "System instructions");
    await_label(&mut rig, "Instructions and skills");
    assert!(
        rig.center_of("Turn 1").is_some(),
        "the turn the page is for"
    );
}

#[test]
fn asking_again_retargets_the_one_view_and_closing_the_conversation_closes_it() {
    let mut rig = Rig::with_journal(&journal());
    click_prompt(&mut rig);
    rig.settle("the page has its blocks", |desk| desk.prompt_loaded());
    let shown = rig
        .desk()
        .views()
        .shown
        .expect("the Prompt view is on screen");
    // back to the conversation, and the control again: the same view
    rig.desk().activate_tab(0);
    rig.nudge();
    click_prompt(&mut rig);
    rig.settle("the page has its blocks again", |desk| desk.prompt_loaded());
    assert_eq!(rig.desk().views().shown, Some(shown));
    assert_eq!(rig.desk().views().len(), 1, "one Prompt view per session");
    // it is the session's own: it goes with the conversation
    rig.desk().close_tab(0);
    rig.pump();
    assert!(rig.desk().views().is_empty());
}

#[test]
fn restart_selects_the_restorable_tab_after_prompt() {
    use ev_desk::views::Body;
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, _bus) = Rig::with_records(&journal(), dir.path());
    click_prompt(&mut rig);
    let prompt = rig.desk().views().shown.unwrap();
    rig.desk().open_file("/tmp/after-prompt.txt", 0);
    rig.nudge();
    rig.desk().show_view(prompt);
    rig.nudge();
    rig.desk().shutdown();
    drop(rig);
    let (mut rig, _bus) = Rig::with_records(&journal(), dir.path());
    let desk = rig.desk();
    assert!(matches!(
        desk.views()
            .shown
            .and_then(|id| desk.views().get(id))
            .map(|view| &view.body),
        Some(Body::File(_))
    ));
    assert!(
        !desk
            .views()
            .iter()
            .any(|view| matches!(view.body, Body::Prompt(_)))
    );
    desk.shutdown();
}

#[test]
fn restart_selects_prompt_owner_when_no_restorable_tab_follows() {
    use ev_host::{Key, Modifiers, code};
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, _bus) = Rig::with_records(&journal(), dir.path());
    rig.desk().open_details_view();
    rig.nudge();
    rig.key(
        Key::Left,
        Modifiers::META | Modifiers::ALT | Modifiers::SHIFT,
        code::ARROW_LEFT,
    );
    rig.desk().activate_tab(0);
    rig.nudge();
    click_prompt(&mut rig);
    rig.desk().shutdown();
    drop(rig);
    let (mut rig, _bus) = Rig::with_records(&journal(), dir.path());
    assert!(rig.desk().views().shown.is_none());
    assert_eq!(rig.desk().tabs().len(), 1);
    rig.desk().shutdown();
}

#[test]
fn restart_of_prompt_only_pane_focuses_its_owner_without_duplicating_it() {
    use ev_host::{Key, Modifiers, code};
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, _bus) = Rig::with_records(&journal(), dir.path());
    click_prompt(&mut rig);
    rig.key(
        Key::Right,
        Modifiers::META | Modifiers::ALT,
        code::ARROW_RIGHT,
    );
    assert_eq!(rig.desk().panes().panes().len(), 2);
    rig.desk().shutdown();
    drop(rig);
    let (mut rig, _bus) = Rig::with_records(&journal(), dir.path());
    assert_eq!(rig.desk().tabs().len(), 1);
    assert!(rig.desk().views().is_empty());
    assert!(
        rig.desk()
            .panes()
            .panes()
            .iter()
            .all(|pane| pane.tabs().len() <= 1)
    );
    assert_eq!(rig.desk().panes().selected().count(), 1);
    rig.desk().shutdown();
}

#[test]
fn the_prompt_control_of_a_later_turn_opens_that_turns_prompt() {
    let text = std::fs::read_to_string(format!("{FIXTURES}/multiturn.jsonl")).expect("fixture");
    let mut rig = Rig::with_journal(&text);
    rig.settle("three turn ends", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.snapshot()
                .rows
                .iter()
                .filter(|row| matches!(&*row.body, RowBody::TurnEnd(_)))
                .count()
                == 3
        })
    });
    let (index, id, turn) = {
        let rows = rig.desk().feed().expect("feed").snapshot().rows.clone();
        let at = (0..rows.len())
            .rev()
            .find(|&i| {
                rows.get(i)
                    .is_some_and(|r| matches!(&*r.body, RowBody::TurnEnd(_)))
            })
            .expect("the last turn end");
        let RowBody::TurnEnd(end) = &*rows.get(at).expect("row").body else {
            unreachable!()
        };
        // the end names the third turn's own row, wherever it is above
        let third = rows
            .iter()
            .filter(|r| matches!(&*r.body, RowBody::Turn(_)))
            .nth(2)
            .expect("a third turn");
        assert_eq!(end.turn, third.id);
        (at, rows.get(at).expect("row").id.0, end.turn)
    };
    rig.desk().feed_click(&Click {
        hit: SurfaceHit {
            index,
            id,
            present: true,
            hit: Some(Hit::Prompt.id()),
            local: ev_draw::geom::Point::default(),
        },
        double: false,
    });
    rig.nudge();
    await_label(&mut rig, "Turn 3");
    assert!(rig.center_of("Turn 1").is_none(), "{turn:?}");
}
