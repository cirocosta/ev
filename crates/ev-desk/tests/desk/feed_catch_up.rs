//! A tab that is shown after its session moved on while hidden takes the
//! rows it missed from a worker (`feed::view::catch_up`): the UI thread's
//! cost does not grow with how many rows it missed, the reader's place
//! holds, and a fold made while the worker runs is kept.

use crate::common;

use common::{Rig, calm};
use ev_desk::feed::model::rows_read_here;
use ev_live::Status;
use ev_ui::surface::Anchor;

/// Whether the shown tab shows the newest snapshot with its rows in view
/// drawn.
fn caught_up(desk: &mut ev_desk::app::Desk) -> bool {
    desk.feed().is_some_and(|f| {
        !f.stale()
            && !f.catching()
            && f.view().layout().is_some_and(|l| {
                !l.rows_in_view.is_empty() && !l.needs_frame && l.placeholders == 0
            })
    })
}

/// A world of two tabs whose sessions replayed `events` events; the
/// second was never shown. Returns the rows the UI thread read from the
/// switch to the second tab until it shows them, and how many rows it
/// shows.
fn catch_up_reads(events: usize) -> (u64, usize) {
    let params = ev_live::Params {
        replay_events: events,
        ..calm()
    };
    let mut rig = Rig::new_paused(params, 2);
    rig.settle("both sessions replayed", |desk| {
        desk.tabs()
            .iter()
            .all(|t| matches!(t.data.slot().load().status, Status::Live))
    });
    rig.ready();
    let before = rows_read_here();
    rig.desk().activate_tab(1);
    rig.nudge();
    rig.settle("the second tab caught up", caught_up);
    let reads = rows_read_here() - before;
    let rows = rig.desk().feed().map_or(0, |f| f.snapshot().rows.len());
    // the reader is placed at their latest message, as on any open
    let feed = rig.desk().feed().expect("a tab");
    if let Some(latest) = feed.snapshot().latest_user_row {
        let at = feed.view().surface().row_index(latest.0);
        let shown = feed.view().layout().map(|l| l.rows_in_view.clone());
        assert!(
            at.zip(shown.clone())
                .is_some_and(|(at, shown)| shown.contains(&at)),
            "the latest message (row {at:?}) is in view ({shown:?})"
        );
    }
    (reads, rows)
}

#[test]
fn catching_up_costs_the_ui_thread_the_same_for_ten_times_the_rows() {
    let (few_reads, few) = catch_up_reads(3_000);
    let (many_reads, many) = catch_up_reads(30_000);
    assert!(
        few > ev_desk::feed::view::CATCH_UP_ROWS && many > 8 * few,
        "the worlds missed {few} and {many} rows"
    );
    // the rows the frames read are the rows near the view, which do not
    // depend on how many rows came while the tab was hidden; inserting
    // them on this thread read each missed row several times
    assert!(
        many_reads < few_reads + few_reads / 2 + 200,
        "{few} rows missed: {few_reads} read here; {many} rows: {many_reads}"
    );
    assert!(
        many_reads < u64::try_from(many / 4).expect("a count"),
        "{many_reads} reads for {many} rows"
    );
}

/// A world with one tab shown, scrolled into its history, a second tab
/// shown meanwhile, and the first session's live stream run until it
/// added more rows than the UI thread takes in one frame.
fn moved_on_while_hidden() -> (Rig, u64, f32) {
    let params = ev_live::Params {
        replay_events: 2_000,
        events_per_sec: 20_000.0,
        ..calm()
    };
    let mut rig = Rig::new_paused(params, 2);
    rig.ready();
    let shown = rig.desk().feed().map_or(0, |f| f.snapshot().rows.len());
    assert!(shown > 200, "{shown} rows");
    // the reader scrolls to a row in the middle of the history
    let id = rig
        .desk()
        .feed()
        .and_then(|f| f.row(shown / 2))
        .map(|r| r.id.0)
        .expect("a row");
    if let Some(feed) = rig.desk().feed() {
        feed.reader_scrolled();
        feed.view()
            .surface_mut()
            .scroll_to(Anchor::Row { id, offset: 120.0 });
    }
    rig.nudge();
    rig.settle("the reader's row drawn", caught_up);
    let top = rig
        .desk()
        .feed()
        .and_then(|f| f.view().surface().row_top(id))
        .expect("the row is laid out");
    rig.desk().activate_tab(1);
    rig.nudge();
    rig.firehose.resume_live();
    let first = rig
        .desk()
        .tabs()
        .iter()
        .next()
        .expect("a tab")
        .data
        .slot()
        .load()
        .rows
        .len();
    rig.settle("the hidden session moved on", |desk| {
        desk.tabs()
            .iter()
            .next()
            .expect("a tab")
            .data
            .slot()
            .load()
            .rows
            .len()
            > first + 2 * ev_desk::feed::view::CATCH_UP_ROWS
    });
    rig.firehose.pause_live();
    (rig, id, top)
}

#[test]
fn the_reading_position_holds_when_a_tab_catches_up() {
    let (mut rig, id, top) = moved_on_while_hidden();
    rig.desk().activate_tab(0);
    rig.nudge();
    rig.settle("the first tab caught up", caught_up);
    let feed = rig.desk().feed().expect("a tab");
    assert_eq!(
        feed.view().surface().anchor(),
        Anchor::Row { id, offset: 120.0 },
        "the anchor is the reader's row"
    );
    assert_eq!(feed.view().surface().row_top(id), Some(top));
}

#[test]
fn a_fold_made_while_the_worker_builds_is_kept() {
    let (mut rig, id, _) = moved_on_while_hidden();
    rig.desk().activate_tab(0);
    // one frame: it hands the missed rows to a worker and shows the rows
    // it has, whatever the worker does meanwhile
    rig.nudge();
    assert!(
        rig.desk().feed().is_some_and(|f| f.catching() || f.stale()),
        "the rows are not taken in the frame of the switch"
    );
    // the reader opens or closes the first row near theirs that folds
    let feed = rig.desk().feed().expect("a tab");
    let at = feed
        .view()
        .surface()
        .row_index(id)
        .expect("the reader's row");
    let (index, was) = (at..at + 400)
        .find_map(|k| feed.fold_open(k).map(|open| (k, open)))
        .expect("a row that folds");
    let key = feed.row(index).expect("the row").id.0;
    feed.toggle(index);
    rig.nudge();
    rig.settle("the first tab caught up", caught_up);
    let feed = rig.desk().feed().expect("a tab");
    let now = feed
        .view()
        .surface()
        .row_index(key)
        .expect("the row is kept");
    assert_eq!(feed.fold_open(now), Some(!was), "the fold the reader made");
}

#[test]
fn a_build_that_fails_leaves_the_tab_to_take_the_snapshot_itself() {
    let params = ev_live::Params {
        replay_events: 3_000,
        ..calm()
    };
    let mut rig = Rig::new_paused(params, 2);
    rig.settle("both sessions replayed", |desk| {
        desk.tabs()
            .iter()
            .all(|t| matches!(t.data.slot().load().status, Status::Live))
    });
    rig.ready();
    rig.desk().activate_tab(1);
    let gate = rig.desk().feed().expect("a tab").catch_gate();
    gate.fail_next();
    rig.nudge();
    // the worker panics; the tab is not left waiting for it
    rig.settle("the second tab shows its rows", caught_up);
    assert_eq!(
        gate.started(),
        1,
        "one build ran and failed; none was tried again"
    );
}
