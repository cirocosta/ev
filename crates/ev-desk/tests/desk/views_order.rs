//! Where the views sit in the strip, and what closing their conversation
//! does to them.

use crate::common;

use std::sync::Arc;

use common::{Rig, calm, digit, key_of};
use ev_desk::showcase;
use ev_desk::views::{Entry, strip};
use ev_host::{Key, Modifiers, code};
use ev_live::SyntheticTerminals;
use ev_live::terminal::Status;

fn rig() -> (Rig, Arc<SyntheticTerminals>) {
    let (mut setup, firehose) = showcase::setup(calm(), 0);
    let source = SyntheticTerminals::new();
    setup.terminals = Some(source.clone());
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    (rig, source)
}

fn order(rig: &mut Rig) -> Vec<Entry> {
    let desk = rig.desk();
    strip(desk.tabs(), desk.views()).collect()
}

fn live(rig: &mut Rig) {
    rig.settle("the shell is live", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|tab| tab.snapshot().status == Status::Live)
    });
}

#[test]
fn a_view_sits_after_its_conversation_and_a_live_shell_blocks_its_close() {
    let (mut rig, _source) = rig();
    let (one, two) = (key_of(&rig, 0), key_of(&rig, 1));
    rig.desk().open_session(&one);
    rig.desk().new_terminal();
    live(&mut rig);
    let first = rig.desk().terms().shown.expect("a terminal");
    rig.desk().open_session(&two);
    rig.desk().new_terminal();
    live(&mut rig);
    let second = rig.desk().terms().shown.expect("a terminal");
    // the terminal of the first conversation was opened first, and still
    // sits under it, not at the end
    rig.desk().open_session(&one);
    rig.desk().new_terminal();
    live(&mut rig);
    let third = rig.desk().terms().shown.expect("a terminal");
    assert_eq!(
        order(&mut rig),
        [
            Entry::Tab(0),
            Entry::View(first),
            Entry::View(third),
            Entry::Tab(1),
            Entry::View(second),
        ]
    );

    // a live shell refuses the close of its conversation, shows itself
    // and says why
    rig.desk().close_tab(0);
    rig.pump();
    assert_eq!(rig.desk().tabs().len(), 2, "the conversation stays");
    assert_eq!(
        rig.desk().terms().shown,
        Some(first),
        "the oldest live shell"
    );
    assert_eq!(rig.desk().notice(), Some(ev_desk::ops::CLOSE_BLOCKED));
}

#[test]
fn the_tab_keys_walk_the_strip_views_included() {
    use ev_desk::keys::{Action, PaneAction};

    let (mut rig, _source) = rig();
    let (one, two) = (key_of(&rig, 0), key_of(&rig, 1));
    rig.desk().open_session(&one);
    rig.desk().new_terminal();
    live(&mut rig);
    let term = rig.desk().terms().shown.expect("a terminal");
    rig.desk().run(Action::Pane(PaneAction::Merge));
    rig.desk().open_session(&two);
    // strip: conversation one, its terminal, conversation two (active)
    let shown = |rig: &mut Rig| match rig.desk().views().shown {
        Some(serial) => Entry::View(serial),
        None => Entry::Tab(rig.desk().tabs().active().expect("active")),
    };
    let next = Modifiers::META | Modifiers::SHIFT;
    rig.key(Key::char(']'), next, code::RIGHT_BRACKET);
    assert_eq!(shown(&mut rig), Entry::Tab(0), "next wraps to the first");
    rig.key(Key::char(']'), next, code::RIGHT_BRACKET);
    assert_eq!(shown(&mut rig), Entry::View(term), "then the view");
    rig.key(Key::char(']'), next, code::RIGHT_BRACKET);
    assert_eq!(shown(&mut rig), Entry::Tab(1));
    rig.key(Key::char('['), next, code::LEFT_BRACKET);
    assert_eq!(shown(&mut rig), Entry::View(term), "previous steps back");

    // Cmd-1 to Cmd-9 count the strip, and 9 is the last place
    let (c, hw) = digit(1);
    rig.cmd(c, hw);
    assert_eq!(shown(&mut rig), Entry::Tab(0));
    let (c, hw) = digit(2);
    rig.cmd(c, hw);
    assert_eq!(shown(&mut rig), Entry::View(term));
    let (c, hw) = digit(9);
    rig.cmd(c, hw);
    assert_eq!(shown(&mut rig), Entry::Tab(1));
}

#[test]
fn a_view_tab_carries_the_icon_of_its_kind() {
    use ev_desk::icons::Icon;
    let (mut rig, _source) = rig();
    let one = key_of(&rig, 0);
    rig.desk().open_session(&one);
    // opened outside a frame: ask for one, as the host's events would
    rig.nudge();
    let count =
        |rig: &mut Rig, icon: Icon| rig.desk().icons_declared().filter(|i| *i == icon).count();
    let terminals = count(&mut rig, Icon::Terminal);
    rig.desk().new_terminal();
    live(&mut rig);
    rig.nudge();
    assert_eq!(
        count(&mut rig, Icon::Terminal),
        terminals + 1,
        "a terminal's icon"
    );
    let files = count(&mut rig, Icon::FileText);
    rig.desk().open_file("notes.txt", 0);
    // the tab is in the strip at once, and nothing asks for the frame that
    // draws its icon: without a nudge the pump drew none when no answer
    // happened to be on its way
    rig.nudge();
    assert_eq!(count(&mut rig, Icon::FileText), files + 1, "a file's icon");
}

#[test]
fn split_panes_keep_a_selected_details_owner_while_other_tabs_are_evicted() {
    use ev_desk::panes::Resource;
    let mut rig = Rig::new_paused(calm(), 0);
    rig.ready();
    let keys: Vec<_> = (0..16).map(|at| key_of(&rig, at)).collect();
    rig.desk().open_session(&keys[0]);
    rig.nudge();
    rig.ready();
    let owner = rig.desk().tabs().get(0).unwrap().serial;
    rig.desk().open_details_view();
    rig.nudge();
    let details = rig.desk().views().shown.unwrap();
    // replace the conversation's selection while Details remains visible
    rig.desk().activate_tab(0);
    rig.desk().open_session(&keys[1]);
    rig.nudge();
    rig.ready();
    for key in &keys[2..] {
        rig.desk().open_session(key);
        rig.nudge();
    }
    let desk = rig.desk();
    let at = desk
        .tabs()
        .find(&keys[0])
        .expect("the selected Details owner stays followed");
    let tab = desk.tabs().get(at).unwrap();
    assert_eq!(tab.serial, owner);
    assert!(tab.data.watched());
    assert!(
        desk.panes()
            .selected()
            .any(|resource| resource == Resource::View(details))
    );
    assert!(
        desk.tabs().find(&keys[1]).is_none(),
        "an unselected owner was evicted instead"
    );
    assert_eq!(desk.tabs().len(), 12);
}
