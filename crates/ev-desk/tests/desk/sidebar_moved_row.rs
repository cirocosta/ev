//! A session whose row moves to the top of the sidebar and then changes
//! again where it is (a file saved twice through it, a turn that starts
//! and ends): the row paints what it is now, its age follows the clock,
//! and the window rests once the changes are drawn. Seen in the real
//! window: the row kept "now" (or "Working") for minutes while the window
//! drew every refresh, waiting for a prepare it dropped.

use crate::common;

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::listed::{Listed, summary};
use common::{Rig, calm};
use ev_desk::app::Setup;
use ev_desk::record::Seen;
use ev_desk::sidebar::row_id;
use ev_live::{DirectoryUpdate, Firehose, Params, SessionKey, Status, SummaryChange};

/// The clock of the window at the start: a whole minute.
const NOW: i64 = 1_800_000_000_000;
const MINUTE: i64 = 60_000;

struct Window {
    rig: Rig,
    later: Arc<Mutex<Vec<DirectoryUpdate>>>,
    clock: Arc<AtomicI64>,
}

/// Three idle sessions, the second of which started two more, and
/// "d" last; `open` names the session whose tab shows.
fn window(open: Option<&str>) -> Window {
    let sessions = vec![
        summary("a", None, NOW - 2 * MINUTE),
        summary("b", None, NOW - 5 * MINUTE),
        summary("c1", Some("b"), NOW - 6 * MINUTE),
        summary("c2", Some("b"), NOW - 7 * MINUTE),
        summary("d", None, NOW - 10 * MINUTE),
    ];
    let source = Listed::new(sessions, &common::journal(&[("hello", "hi")]));
    let later = Arc::clone(&source.later);
    let clock = Arc::new(AtomicI64::new(NOW));
    let mut setup = Setup::new(Arc::new(source));
    setup.restored.sidebar_open = true;
    // nothing is a new result: the rows say their ages
    setup.restored.seen =
        Seen::new(chrono::DateTime::parse_from_rfc3339("2030-01-01T00:00:00Z").expect("a date"));
    let read = Arc::clone(&clock);
    setup.clock = Arc::new(move || read.load(Ordering::SeqCst));
    setup.open = open
        .map(|id| SessionKey::new("alpha", id))
        .into_iter()
        .collect();
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("the listing, drawn", |desk| {
        desk.sidebar().len() == 3
            && desk.feed().is_none_or(|f| {
                matches!(f.snapshot().status, Status::Live)
                    && f.view()
                        .layout()
                        .is_some_and(|l| !l.rows_in_view.is_empty() && !l.needs_frame)
            })
    });
    Window { rig, later, clock }
}

impl Window {
    /// The server lists "d" as updated at `updated_ms`; waits until the
    /// sidebar shows it first with that time.
    fn update_d(&mut self, updated_ms: i64) {
        self.later
            .lock()
            .expect("later")
            .push(DirectoryUpdate::Changes(vec![SummaryChange::Upsert(
                summary("d", None, updated_ms),
            )]));
        self.rig.settle("d first, as updated", |desk| {
            desk.sidebar()
                .row(0)
                .is_some_and(|r| &*r.summary.key.id == "d" && r.summary.updated_ms == updated_ms)
        });
    }

    fn assert_rests(&mut self, after: &str) {
        common::rest::assert_rests(&mut self.rig, after);
    }

    /// The text the sidebar last painted for the row of `id`.
    fn painted(&mut self, id: &str) -> String {
        let want = row_id(&SessionKey::new("alpha", id));
        let surface = self.rig.desk().sidebar().view().surface();
        let Some(chunk) = surface
            .shown_rows()
            .find(|row| row.id == want)
            .and_then(|row| row.chunk)
        else {
            return String::new();
        };
        chunk
            .texts()
            .iter()
            .map(|text| {
                text.shaped
                    .glyphs()
                    .iter()
                    .filter_map(|g| char::from_u32(g.glyph))
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join(" | ")
    }

    /// Moves the clock of ages and the host's past the sidebar's next
    /// look at the ages, and draws what that changes.
    fn later_by(&mut self, ms: i64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
        self.rig.script.advance(Duration::from_secs(31));
        self.rig.pump();
    }
}

/// The steps of the window that kept drawing: "d" moves to the top, is
/// drawn, changes again in place; then minutes pass.
fn moved_then_changed(open: Option<&str>) {
    let mut w = window(open);
    w.assert_rests("listed");
    w.update_d(NOW);
    w.assert_rests("moved to the top");
    assert!(w.painted("d").contains("now"), "{}", w.painted("d"));
    w.update_d(NOW + 5_000);
    w.assert_rests("changed again where it is");
    w.later_by(3 * MINUTE + 5_000);
    assert!(w.painted("d").contains("3m"), "{}", w.painted("d"));
    assert!(w.painted("a").contains("5m"), "{}", w.painted("a"));
    w.assert_rests("three minutes on");
}

#[test]
fn a_row_moved_to_the_top_and_changed_again_is_drawn_and_the_window_rests() {
    moved_then_changed(None);
}

#[test]
fn the_same_with_the_moved_session_shown_in_its_tab() {
    moved_then_changed(Some("d"));
}

#[test]
fn the_same_with_another_session_shown() {
    moved_then_changed(Some("a"));
}
