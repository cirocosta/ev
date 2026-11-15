//! The palette opens with its first row selected, and keeps it there
//! while lists arrive and reorder, until the reader moves the selection.

use crate::common;

use common::{Rig, calm};
use ev_host::{Key, Modifiers, code};

#[test]
fn the_first_row_stays_selected_until_the_reader_moves() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    rig.cmd('k', code::K);
    for _ in 0..5 {
        rig.nudge();
    }
    let p = rig.desk().palette().expect("open");
    assert!(p.len() > 2, "rows");
    assert_eq!(p.selected(), Some(0), "the first row is selected");
    // a refresh that puts a different row first (the same list, asked
    // again) moves the selection with the reader's choice only
    rig.key(Key::Down, Modifiers::NONE, 0);
    assert_eq!(rig.desk().palette().expect("open").selected(), Some(1));
}
