//! Tabs (`docs/ev-view/workspace.md`, "Tabs"): what the window remembers
//! of the tabs the reader closed.

use crate::common;

use common::{Rig, calm, key_of};
use ev_host::{Key, Modifiers, code};
use ev_live::SessionKey;

#[test]
fn reopening_remembers_the_last_twelve_closed_tabs_and_no_more() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let keys: Vec<SessionKey> = (0..14).map(|n| key_of(&rig, n)).collect();
    // twelve tabs, all closed, then one more opened and closed: thirteen
    // closed, of which the window keeps the newest twelve
    for key in &keys[..12] {
        rig.desk().open_session(key);
    }
    while !rig.desk().tabs().is_empty() {
        rig.cmd('w', code::W);
    }
    rig.desk().open_session(&keys[12]);
    rig.cmd('w', code::W);
    assert!(rig.desk().tabs().is_empty());
    let reopen = Modifiers::META | Modifiers::SHIFT;
    for _ in 0..12 {
        rig.key(Key::char('t'), reopen, code::T);
    }
    assert_eq!(rig.desk().tabs().len(), 12);
    assert!(
        rig.desk().tabs().find(&keys[12]).is_some(),
        "the newest closed comes back first"
    );
    // Cmd-W closes the active tab, the last opened: the first closed was
    // keys[11], and it is the one forgotten
    assert!(
        rig.desk().tabs().find(&keys[11]).is_none(),
        "the oldest of thirteen was forgotten"
    );
    assert!(rig.desk().tabs().find(&keys[0]).is_some());
    // nothing is left to reopen
    rig.key(Key::char('t'), reopen, code::T);
    assert_eq!(rig.desk().tabs().len(), 12);
}
