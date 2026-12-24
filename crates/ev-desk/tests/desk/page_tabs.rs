//! Home and Settings are tabs of their own, as a new tab is in a
//! browser: they open beside the conversation instead of over it, close
//! as tabs close, and a blank Home gives its place to where the reader
//! goes next.

use crate::common;

use common::{Rig, calm};
use ev_desk::keys::Action;
use ev_desk::panes::Resource;
use ev_draw::geom::Point;
use ev_host::code;
use ev_ui::Role;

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

/// The middle of the Settings tab, not of the sidebar's "Settings".
fn settings_tab(rig: &Rig) -> Point {
    let geometry = rig.script.handler().geometry();
    let tab = (0..geometry.len())
        .filter_map(|at| geometry.node(at))
        .find(|node| node.role() == Role::Tab && node.label() == "Settings")
        .expect("Settings tab");
    let rect = tab.rect();
    Point::new(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0)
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
    // Clicking the conversation selects it; Settings stays in the strip.
    let label = rig
        .desk()
        .tabs()
        .get(0)
        .expect("session tab")
        .data
        .label()
        .to_owned();
    rig.click_label(&label);
    assert_eq!(rig.desk().active_key(), Some(&key));
    assert!(!rig.desk().settings_open());
    assert_eq!(strip(&mut rig), ["session", "page"]);
    rig.cmd(',', code::COMMA);
    rig.pump();
    assert!(rig.desk().settings_open(), "the same tab again");
    assert_eq!(strip(&mut rig), ["session", "page"]);
}

#[test]
fn closing_inactive_settings_keeps_the_selected_tab() {
    let mut rig = Rig::new(calm(), 2);
    rig.ready();
    let key = rig.desk().tabs().get(0).expect("first session").key.clone();
    rig.cmd(',', code::COMMA);
    rig.desk().open_session(&key);
    rig.pump();
    assert_eq!(strip(&mut rig), ["session", "session", "page"]);
    let at = settings_tab(&rig);
    rig.middle_click(at.x, at.y);
    assert_eq!(strip(&mut rig), ["session", "session"]);
    assert_eq!(rig.desk().active_key(), Some(&key));
}

#[test]
fn selecting_settings_from_archives_shows_settings() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    rig.cmd(',', code::COMMA);
    rig.desk().open_archives();
    rig.pump();
    assert!(rig.desk().archives_open());
    let at = settings_tab(&rig);
    rig.click(at.x, at.y);
    assert!(!rig.desk().archives_open());
    assert!(rig.rect_of("General").is_some());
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

#[test]
fn a_home_with_only_an_image_or_a_directory_path_is_not_blank() {
    use ev_desk::chrome::attach::State;
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let key = rig.desk().sidebar().key_at(0).expect("a session");
    rig.desk().open_session(&key);
    rig.pump();
    // an image and no words: Home stays beside the session
    rig.cmd('n', code::N);
    rig.script.host_mut().clipboard_image = Some(common::png(320, 160));
    rig.cmd('v', code::V);
    rig.settle("the image is on Home", |d| {
        d.home_chips()
            .first()
            .is_some_and(|c| c.state == State::Local)
    });
    let other = rig.desk().sidebar().key_at(1).expect("a second session");
    rig.desk().open_session(&other);
    rig.pump();
    assert!(strip(&mut rig).contains(&"page"), "{:?}", strip(&mut rig));
    // the directory page with a typed path stays too
    rig.desk().run(Action::CloseTab);
    rig.pump();
    let shifted = ev_host::Key::Char {
        typed: 'N',
        base: 'n',
    };
    rig.key(
        shifted,
        ev_host::Modifiers::META | ev_host::Modifiers::SHIFT,
        code::N,
    );
    assert_eq!(rig.desk().start_page(), Some("directory"));
    rig.type_text("~/src/app");
    rig.desk().open_session(&key);
    rig.pump();
    assert!(strip(&mut rig).contains(&"page"), "{:?}", strip(&mut rig));
}
