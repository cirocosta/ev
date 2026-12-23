//! A tab that is shown after its session moved on while hidden takes the
//! rows it missed from a worker (`feed::view::catch_up`): the UI thread's
//! cost does not grow with how many rows it missed, the reader's place
//! holds, and a fold made while the worker runs is kept.

use crate::common;

use std::sync::Arc;

use common::listed::{Listed, summary};
use common::{Rig, calm, journal, more_turns};
use ev_desk::app::Setup;
use ev_desk::feed::model::rows_read_here;
use ev_host::code;
use ev_live::Status;
use ev_live::{DirectoryUpdate, Firehose, Params, SessionKey, Source};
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

/// Turns `range` of a session whose answers have 30 paragraphs each:
/// about 30 rows a turn.
fn turns(range: std::ops::Range<usize>) -> Vec<(String, String)> {
    range
        .map(|n| {
            let answer: Vec<String> = (0..30)
                .map(|p| format!("Answer {n}, paragraph {p}."))
                .collect();
            (format!("Question {n}"), answer.join("\n\n"))
        })
        .collect()
}

fn refs(turns: &[(String, String)]) -> Vec<(&str, &str)> {
    turns
        .iter()
        .map(|(q, a)| (q.as_str(), a.as_str()))
        .collect()
}

/// A session's tab, scrolled into its history and then covered (the
/// settings page), while the session gains more rows than the UI thread
/// takes in one frame: the turns are appended to the journal, so nothing
/// runs on a clock. Returns the rig, the bus, the reader's row and its
/// top before the tab was covered.
fn moved_on_while_hidden() -> (Rig, common::Bus, u64, f32) {
    let first = turns(0..40);
    let (mut rig, bus) = Rig::with_bus(&journal(&refs(&first)));
    let shown = rig.desk().feed().map_or(0, |f| f.snapshot().rows.len());
    assert!(shown > 600, "{shown} rows");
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
    // covered: the tab only glances at its snapshot
    rig.desk().set_settings_open(true);
    rig.nudge();
    let more = turns(40..120);
    bus.append(&more_turns(40, &refs(&more)));
    rig.settle("the covered session moved on", |desk| {
        let rows = desk
            .tabs()
            .iter()
            .next()
            .map_or(0, |t| t.data.slot().load().rows.len());
        rows > shown + 2 * ev_desk::feed::view::CATCH_UP_ROWS
    });
    (rig, bus, id, top)
}

#[test]
fn the_reading_position_holds_when_a_tab_catches_up() {
    let (mut rig, _bus, id, top) = moved_on_while_hidden();
    rig.desk().set_settings_open(false);
    rig.nudge();
    rig.settle("the tab caught up", caught_up);
    let feed = rig.desk().feed().expect("a tab");
    assert_eq!(
        feed.view().surface().anchor(),
        Anchor::Row { id, offset: 120.0 },
        "the anchor is the reader's row"
    );
    assert_eq!(feed.view().surface().row_top(id), Some(top));
}

#[test]
fn an_older_row_build_keeps_newer_title_and_owner_facts() {
    use std::time::{Duration, Instant};

    use ev_desk::keys::{Action, PaneAction};
    use serde_json::json;

    let (mut rig, bus, _, _) = moved_on_while_hidden();
    let older = 1 + 5 * 120;
    rig.settle("all of the old journal reached the slot", |desk| {
        desk.feed().is_some_and(|f| f.slot().load().seq == older)
    });
    let feed = rig.desk().feed().expect("a tab");
    let idle_dot = feed.dot();
    let gate = feed.catch_gate();
    gate.hold();
    rig.desk().set_settings_open(false);
    rig.nudge();
    assert!(rig.desk().feed().expect("a tab").catching());

    rig.desk().open_files_view();
    rig.desk().run(Action::Pane(PaneAction::Merge));
    rig.nudge();
    let time = "2026-10-18T10:01:00Z";
    let title = json!({
        "seq": older + 1, "time": time, "type": "meta",
        "meta": {"title": "New title", "client": "test"}
    });
    let running = json!({
        "seq": older + 2, "time": time, "type": "turn.start",
        "turn_start": {"id": "running"}
    });
    bus.append(&format!("{title}\n{running}"));
    rig.settle("Files adopted newer owner facts", |desk| {
        desk.feed().is_some_and(|f| f.facts().seq == older + 2)
    });
    let feed = rig.desk().feed().expect("a tab");
    let running_dot = feed.dot();
    assert_ne!(running_dot, idle_dot);
    assert_eq!(feed.label(), "New title");

    rig.desk().activate_tab(0);
    rig.send(ev_host::Event::Visibility(true));
    gate.release();
    // sample the adoption frame, before a second frame can take new rows
    let start = Instant::now();
    loop {
        rig.pool.run_pending(usize::MAX);
        rig.script.wake_pending();
        rig.script.frame(rig.window);
        let feed = rig.desk().feed().expect("a tab");
        if feed.snapshot().seq == older {
            assert_eq!(feed.label(), "New title");
            assert_eq!(feed.dot(), running_dot);
            assert_eq!(feed.facts().seq, older + 2);
            assert_eq!(feed.facts().display_title(), "New title");
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "older rows never adopted"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn a_fold_made_while_the_worker_builds_is_kept() {
    let (mut rig, _bus, id, _) = moved_on_while_hidden();
    // the build waits at the gate until the reader has folded
    let gate = rig.desk().feed().expect("a tab").catch_gate();
    gate.hold();
    rig.desk().set_settings_open(false);
    rig.nudge();
    assert!(
        rig.desk().feed().is_some_and(|f| f.catching()),
        "the missed rows went to a worker"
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
    gate.release();
    rig.nudge();
    rig.settle("the tab caught up", caught_up);
    // the first build was dropped and another started from the new folds
    assert_eq!(gate.started(), 2, "the outdated build was built again");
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

#[test]
fn a_row_jumped_to_stays_shown_when_the_tab_catches_up() {
    let first = turns(0..40);
    let (mut rig, bus) = Rig::with_bus(&journal(&refs(&first)));
    // the answers of the middle are laid out, judged and cut
    let shown = rig.desk().feed().map_or(0, |f| f.snapshot().rows.len());
    let middle = rig
        .desk()
        .feed()
        .and_then(|f| f.row(shown / 2))
        .map(|r| r.id.0)
        .expect("a row");
    if let Some(feed) = rig.desk().feed() {
        feed.reader_scrolled();
        feed.view().surface_mut().scroll_to(Anchor::Row {
            id: middle,
            offset: 0.0,
        });
    }
    rig.nudge();
    rig.settle("the middle drawn", caught_up);
    rig.nudge();
    // a row the cut of its answer hides, and the cut row that hides it
    let (hidden, cut) = {
        let feed = rig.desk().feed().expect("a tab");
        (0..shown)
            .find_map(|at| {
                let id = feed.row(at)?.id.0;
                let cut = feed.cut_row(at)?;
                let closed = feed.fold_open(cut) == Some(false);
                let head = feed.row(cut)?.id.0;
                (closed && cut != at).then_some((id, head))
            })
            .expect("a cut answer with a hidden row")
    };
    // the details panel's jump: the row shows, its answer opens
    if let Some(feed) = rig.desk().feed() {
        feed.jump_to_row(hidden, &mut Frames);
    }
    rig.nudge();
    let open = |rig: &mut Rig| {
        let feed = rig.desk().feed().expect("a tab");
        let at = feed.view().surface().row_index(cut).expect("the cut row");
        (feed.fold_open(at), feed.view().surface().is_folded(cut))
    };
    assert_eq!(open(&mut rig), (Some(true), false), "the answer opened");
    let top = rig
        .desk()
        .feed()
        .and_then(|f| f.view().surface().row_top(hidden))
        .expect("the row is laid out");
    // the session moves on while the tab is covered; a worker builds it
    rig.desk().set_settings_open(true);
    rig.nudge();
    bus.append(&more_turns(40, &refs(&turns(40..120))));
    rig.settle("the covered session moved on", |desk| {
        let rows = desk
            .tabs()
            .iter()
            .next()
            .map_or(0, |t| t.data.slot().load().rows.len());
        rows > shown + 2 * ev_desk::feed::view::CATCH_UP_ROWS
    });
    rig.desk().set_settings_open(false);
    rig.nudge();
    rig.settle("the tab caught up", caught_up);
    assert_eq!(
        open(&mut rig),
        (Some(true), false),
        "the answer is still open"
    );
    let feed = rig.desk().feed().expect("a tab");
    assert_eq!(
        feed.view().surface().row_top(hidden),
        Some(top),
        "the row held its place"
    );
}

/// A frame request the next pump answers anyway.
struct Frames;

impl ev_ui::FrameRequest for Frames {
    fn request_frame(&mut self) {}
}

#[test]
fn a_replay_waiting_for_more_rows_diffs_once_per_publish() {
    use common::connection_display::{self as connection, Harness};
    use ev_live::{Signal, session::diffs_here};

    fn signals(lines: &str) -> impl Iterator<Item = Signal> + '_ {
        lines
            .lines()
            .map(|line| Signal::Event(Box::new(serde_json::from_str(line).expect("event"))))
    }

    // Let the first large replay prefix finish its worker build before the
    // source releases any more history. Each later batch is larger than the
    // inline threshold, but smaller than the already displayed prefix.
    let mut initial = vec![Signal::Connected];
    initial.extend(signals(&journal(&refs(&turns(0..120)))));
    let mut h = Harness::with_initial(initial, |s| s.status == Status::Replaying && s.seq == 601);
    let shown = h.rig.desk().feed().expect("feed").snapshot().clone();
    let slot = h.slot();
    for range in [120..160, 160..180] {
        let seq = 1 + 5 * range.end as u64;
        let more: Vec<_> = signals(&more_turns(range.start, &refs(&turns(range)))).collect();
        let before = slot.generation();
        h.hold(more).send(()).expect("release history prefix");
        Harness::published(&slot, before, |s| {
            s.status == Status::Replaying && s.seq == seq
        });
        let generation = slot.generation();
        let additional = slot.load().rows.len() - shown.rows.len();
        assert!(
            additional > ev_desk::feed::view::CATCH_UP_ROWS && additional < shown.rows.len(),
            "waiting-path size: {additional} more than {} shown",
            shown.rows.len()
        );

        let diffs = diffs_here();
        h.rig.send(ev_host::Event::Visibility(true));
        assert!(h.rig.frame_once(), "first frame");
        let feed = h.rig.desk().feed().expect("feed");
        assert!(feed.stale() && !feed.catching() && Arc::ptr_eq(feed.snapshot(), &shown));
        assert_eq!(
            diffs_here() - diffs,
            1,
            "the new generation was judged once"
        );

        for _ in 0..8 {
            h.rig.send(ev_host::Event::Visibility(true));
            assert!(h.rig.frame_once(), "forced frame while waiting");
            let feed = h.rig.desk().feed().expect("feed");
            assert!(feed.stale() && !feed.catching() && Arc::ptr_eq(feed.snapshot(), &shown));
            assert_eq!(slot.generation(), generation, "the source stayed held");
        }
        assert_eq!(
            diffs_here() - diffs,
            1,
            "a frame diffed again a generation it had judged"
        );
    }

    // The completion signal makes the retained short prefix eligible for
    // adoption, even though the number of remaining rows is smaller.
    h.send(vec![connection::live()], |s| s.status == Status::Live);
    h.rig.settle("all replay rows shown", |desk| {
        caught_up(desk)
            && desk
                .feed()
                .is_some_and(|f| Arc::ptr_eq(f.snapshot(), &slot.load()))
    });
    let final_snap = slot.load();
    assert_eq!(final_snap.seq, 901);
    assert_eq!(final_snap.status, Status::Live);
    assert!(final_snap.rows.len() > shown.rows.len());
}

#[test]
fn a_warm_open_shows_the_sessions_facts_while_its_rows_are_built() {
    let params = ev_live::Params {
        replay_events: 6_000,
        ..calm()
    };
    let mut rig = Rig::new_paused(params, 1);
    rig.ready();
    let key = rig.desk().active_key().cloned().expect("a session");
    rig.settle("the session is live", |desk| {
        desk.feed()
            .is_some_and(|f| matches!(f.snapshot().status, Status::Live))
    });
    // what the composer reads of the session: its model and effort
    let picked = |rig: &mut Rig| rig.desk().feed().map(|f| f.composer.picked());
    let before = picked(&mut rig);
    assert!(
        before.as_ref().is_some_and(|p| !p.1.is_empty()),
        "the session has a model"
    );
    // closed, the follow stays warm; reopened, its rows go to a worker
    rig.desk().close_tab(0);
    rig.pump();
    rig.desk().open_session(&key);
    let gate = rig.desk().feed().expect("the tab").catch_gate();
    gate.hold();
    rig.nudge();
    assert!(
        rig.desk().feed().is_some_and(|f| f.catching()),
        "a worker builds the rows"
    );
    assert_eq!(
        picked(&mut rig),
        before,
        "the composer has the session's facts"
    );
    gate.release();
    rig.settle("the tab caught up", caught_up);
    assert_eq!(picked(&mut rig), before);
}

/// Two sessions, `a` and `b`, each over a journal of its own that only
/// its own bus appends to.
struct Pair {
    a: Listed,
    b: Listed,
}

impl Pair {
    fn of(&self, session: &SessionKey) -> &Listed {
        if &*session.id == "a" {
            &self.a
        } else {
            &self.b
        }
    }
}

impl Source for Pair {
    fn follow(
        &self,
        session: SessionKey,
        after: u64,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<ev_live::Batch>,
    ) -> ev_live::BoxFuture<'static, ()> {
        self.of(&session).follow(session, after, cancel, out)
    }

    crate::common::record_bound_commands!();

    fn request(
        &self,
        session: SessionKey,
        command: ev_live::Command,
    ) -> ev_live::BoxFuture<'static, Result<(), ev_live::RequestError>> {
        self.of(&session).request(session, command)
    }

    fn watch(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<DirectoryUpdate>,
    ) -> ev_live::BoxFuture<'static, ()> {
        self.a.watch(cancel, out)
    }
}

#[test]
fn a_following_feed_still_follows_after_a_worker_built_the_rows_it_missed() {
    let (a, b) = ("a", "b");
    let sessions = vec![summary(a, None, 2), summary(b, None, 1)];
    let first = turns(0..12);
    let pair = Pair {
        a: Listed::new(sessions, &journal(&refs(&first))),
        b: Listed::new(Vec::new(), &journal(&[("hi", "hello")])),
    };
    let bus = pair.a.bus();
    let mut setup = Setup::new(Arc::new(pair));
    setup.open = vec![SessionKey::new("alpha", a), SessionKey::new("alpha", b)];
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.desk().activate_tab(0);
    rig.nudge();
    rig.settle("tab a drawn", caught_up);
    // the reader scrolls up, then sends: the feed follows the end
    rig.desk()
        .feed()
        .expect("a tab")
        .view()
        .surface_mut()
        .scroll_by(-3000.0);
    rig.nudge();
    rig.cmd('l', code::L);
    rig.type_text("hello there");
    rig.enter(false);
    rig.settle("the message went out", |_| !bus.sent().is_empty());
    rig.pump();
    let feed = rig.desk().feed().expect("a tab");
    assert!(feed.following() && !feed.end_below(), "following the end");
    let shown = feed.snapshot().rows.len();
    // the reader goes to tab b; tab a gains more rows than a frame takes
    rig.desk().activate_tab(1);
    rig.nudge();
    rig.settle("tab b drawn", caught_up);
    bus.append(&more_turns(12, &refs(&turns(12..120))));
    rig.settle("the hidden session moved on", |desk| {
        let rows = desk
            .tabs()
            .iter()
            .find(|t| &*t.key.id == a)
            .map_or(0, |t| t.data.slot().load().rows.len());
        rows > shown + 2 * ev_desk::feed::view::CATCH_UP_ROWS
    });
    // back in tab a, a worker builds the rows; the build waits at the gate
    rig.desk().activate_tab(0);
    let gate = rig.desk().feed().expect("a tab").catch_gate();
    gate.hold();
    rig.nudge();
    assert!(
        rig.desk().feed().is_some_and(|f| f.catching()),
        "the missed rows went to a worker"
    );
    gate.release();
    rig.nudge();
    rig.settle("tab a caught up", caught_up);
    let feed = rig.desk().feed().expect("a tab");
    assert!(
        feed.following(),
        "the feed still follows after the adoption"
    );
    assert!(!feed.end_below(), "the end is in view after the adoption");
    // more rows keep the end in view
    let before = feed.snapshot().rows.len();
    bus.append(&more_turns(120, &refs(&turns(120..124))));
    rig.settle("more rows arrived", |desk| {
        desk.feed()
            .is_some_and(|f| f.snapshot().rows.len() > before)
    });
    rig.settle("the new end is drawn", caught_up);
    let feed = rig.desk().feed().expect("a tab");
    assert!(
        feed.following() && !feed.end_below(),
        "the new end is in view"
    );
}
