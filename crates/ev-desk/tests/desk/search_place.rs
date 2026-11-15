//! A new query takes the reader to the first match from where the reader
//! is (`docs/ev-view/feed.md`, "Search"): the top of the view, wrapping to
//! the first match when none follows. Where the reader is, then, is part
//! of what a search test asserts; the rig puts the view at the end of the
//! journal and a test that wants the first match waits for it to be there.

use crate::common;

use common::{Rig, journal};
use ev_host::code;

#[test]
fn a_query_goes_to_the_first_match_from_the_top_of_the_view() {
    let turns = vec![("p", "x"); 300];
    let mut rig = Rig::with_journal(&journal(&turns));
    let top = |rig: &mut Rig| {
        rig.desk()
            .feed()
            .and_then(|f| f.view().layout().map(|l| l.rows_in_view.start))
    };
    let tail = top(&mut rig).expect("laid out");
    // the reader scrolls up from the end
    rig.desk()
        .feed()
        .expect("feed")
        .view()
        .surface_mut()
        .scroll_by(-2000.0);
    rig.nudge();
    rig.settle("the view moved", |desk| {
        desk.feed()
            .and_then(|f| f.view().layout().map(|l| l.rows_in_view.start))
            .is_some_and(|top| top < tail)
    });
    let at = top(&mut rig).expect("laid out");
    assert!(at > 0, "the reader is inside the journal, not at its start");
    rig.cmd('f', code::F);
    rig.type_text("x");
    rig.settle("the scan is done", |desk| {
        desk.feed()
            .is_some_and(|f| f.found().is_some_and(|(query, _)| query == "x"))
    });
    let search = rig.desk().feed().expect("feed").search().expect("search");
    let first = search.set().first_from(at).expect("a match after the view");
    assert!(first > 0, "not the first match of the journal");
    assert_eq!(search.current(), Some(first));
}
