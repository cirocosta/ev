//! Home and Settings are tabs of their own, as a new tab is in a
//! browser: they open beside the conversation instead of over it, close
//! as tabs close, and a blank Home gives its place to where the reader
//! goes next.

use crate::common;

use common::{Rig, calm};
use ev_desk::keys::Action;
use ev_desk::panes::Resource;
use ev_host::code;

/// The command pane's tabs, as kinds.
fn strip(rig: &mut Rig) -> Vec<&'static str> {
    let desk = rig.desk();
    let pane = desk.panes().command();
    desk.panes()
        .pane(pane)
        .expect("command pane")
        .tabs()
        .iter()
        .map(|tab| match tab {
            Resource::Session(_) => "session",
            Resource::View(_) => "view",
            Resource::Page(_) => "page",
        })
        .collect()
}

#[test]
fn new_session_opens_a_tab_beside_the_conversation_and_closes_alone() {
    // the rig opens one conversation
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    let key = rig.desk().active_key().cloned().expect("a session");
    assert_eq!(strip(&mut rig), ["session"]);
    rig.cmd('n', code::N);
    rig.pump();
    assert_eq!(strip(&mut rig), ["session", "page"]);
    assert!(rig.desk().home_shown());
    assert!(rig.rect_of("New session").is_some(), "the tab's name");
    // Cmd-W closes Home's tab, not the conversation kept active behind it
    rig.desk().run(Action::CloseTab);
    rig.pump();
    assert_eq!(strip(&mut rig), ["session"]);
    assert_eq!(rig.desk().active_key(), Some(&key));
}

#[test]
fn settings_is_a_tab_and_switching_away_keeps_it_open() {
    // the rig opens one conversation
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    let key = rig.desk().active_key().cloned().expect("a session");
    rig.cmd(',', code::COMMA);
    rig.pump();
    assert_eq!(strip(&mut rig), ["session", "page"]);
    assert!(rig.desk().settings_open());
    assert!(
        rig.rect_of("Back to app").is_none(),
        "a tab closes as tabs do"
    );
    // opening the conversation selects it; Settings stays in the strip
    rig.desk().open_session(&key);
    rig.pump();
    assert!(!rig.desk().settings_open());
    assert_eq!(strip(&mut rig), ["session", "page"]);
    rig.cmd(',', code::COMMA);
    rig.pump();
    assert!(rig.desk().settings_open(), "the same tab again");
    assert_eq!(strip(&mut rig), ["session", "page"]);
}

#[test]
fn a_blank_home_gives_its_place_to_the_session_opened_from_it() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    // a window with nothing to open starts on Home, in a tab
    assert_eq!(strip(&mut rig), ["page"]);
    let key = rig.desk().sidebar().key_at(0).expect("a session");
    rig.desk().open_session(&key);
    rig.pump();
    assert_eq!(
        strip(&mut rig),
        ["session"],
        "Home's tab became the session"
    );
    // a Home with words in it stays beside what opens
    rig.cmd('n', code::N);
    rig.type_text("half a thought");
    rig.desk().open_session(&key);
    rig.pump();
    assert_eq!(strip(&mut rig), ["session", "page"]);
}
