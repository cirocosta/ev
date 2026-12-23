//! Finding a session by key in the window: opening a session the sidebar
//! does not list clears only the filters that hide it, as the old
//! viewer's `reveal` does.

use crate::common;

use std::sync::Arc;

use common::{Rig, calm};
use ev_desk::app::Setup;
use ev_desk::record::Seen;
use ev_live::{DirectoryUpdate, Firehose, Params, SessionKey, SessionStatus, Source, Summary};

/// Before the record of what was seen began: nothing is new.
const OLD: i64 = 1_700_000_000_000;
const NOW: i64 = 1_800_000_000_000;

fn summary(id: &str, parent: Option<&str>) -> Summary {
    Summary {
        key: SessionKey::new("alpha", id),
        title: format!("title of {id}").into(),
        status: SessionStatus::Idle,
        updated_ms: OLD,
        parent: parent.map(|p| SessionKey::new("alpha", p)),
        depth: 0,
        cwd: "".into(),
        activity: "".into(),
        last_turn: None,
        extra: None,
    }
}

/// A source whose directory is what the test says.
struct Roster {
    first: Vec<DirectoryUpdate>,
}

impl Source for Roster {
    fn follow(
        &self,
        _session: SessionKey,
        _after: u64,
        cancel: tokio_util::sync::CancellationToken,
        _out: tokio::sync::mpsc::Sender<ev_live::Batch>,
    ) -> ev_live::BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }

    fn watch(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<DirectoryUpdate>,
    ) -> ev_live::BoxFuture<'static, ()> {
        let first = self.first.clone();
        Box::pin(async move {
            for update in first {
                let _ = out.send(update).await;
            }
            cancel.cancelled().await;
        })
    }
}

/// A window over `sessions` of one machine.
fn rig(sessions: Vec<Summary>) -> Rig {
    let count = sessions.len();
    let source = Roster {
        first: vec![DirectoryUpdate::Listing {
            machine: "alpha".into(),
            sessions,
        }],
    };
    let mut setup = Setup::new(Arc::new(source));
    setup.restored.sidebar_open = true;
    setup.clock = Arc::new(|| NOW);
    setup.restored.seen =
        Seen::new(chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z").expect("a date"));
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("the listing", |desk| desk.sidebar().len() >= count.min(1));
    rig
}

/// The ids of the rows the sidebar shows.
fn ids(rig: &mut Rig) -> Vec<String> {
    let side = rig.desk().sidebar();
    (0..side.len())
        .filter_map(|at| side.row(at))
        .map(|row| row.summary.key.id.to_string())
        .collect()
}

fn search(rig: &mut Rig, text: &str) {
    rig.click_label("Search sessions");
    rig.type_text(text);
}

#[test]
fn opening_a_session_the_search_hides_clears_the_search_and_a_matching_one_keeps_it() {
    let mut rig = rig(vec![summary("a", None), summary("b", None)]);
    rig.settle("both", |desk| desk.sidebar().len() == 2);
    // "b" is in no machine name: only the title of `b` has it
    search(&mut rig, "of b");
    rig.settle("one row", |desk| desk.sidebar().len() == 1);
    // `b` matches: opening it leaves the search as it is
    rig.desk().open_session(&SessionKey::new("alpha", "b"));
    rig.nudge();
    assert_eq!(ids(&mut rig), ["b"]);
    assert_eq!(rig.desk().sidebar().snapshot().filter.query, "of b");
    // `a` does not: the search goes and both rows are back
    rig.desk().open_session(&SessionKey::new("alpha", "a"));
    // a change made outside a frame needs one to be seen
    rig.nudge();
    rig.settle("the search is cleared", |desk| desk.sidebar().len() == 2);
    assert_eq!(rig.desk().sidebar().snapshot().filter.query, "");
    assert_eq!(&*rig.desk().active_key().expect("a tab").id, "a");
}

#[test]
fn opening_a_subsession_clears_only_a_search_that_hides_its_parent() {
    let mut rig = rig(vec![
        summary("p", None),
        summary("kid", Some("p")),
        summary("other", None),
    ]);
    rig.settle("both parents", |desk| desk.sidebar().len() == 2);
    search(&mut rig, "of kid");
    rig.settle("the parent of the match", |desk| desk.sidebar().len() == 1);
    // its parent is listed: nothing to clear
    rig.desk().open_session(&SessionKey::new("alpha", "kid"));
    rig.nudge();
    assert_eq!(ids(&mut rig), ["p"]);
    assert_eq!(rig.desk().sidebar().snapshot().filter.query, "of kid");
    rig.click_label("Close search");
    rig.settle("cleared", |desk| desk.sidebar().len() == 2);
    search(&mut rig, "of other");
    rig.settle("the other alone", |desk| desk.sidebar().len() == 1);
    rig.desk().open_session(&SessionKey::new("alpha", "p"));
    rig.nudge();
    rig.settle("the search is cleared", |desk| desk.sidebar().len() == 2);
    rig.desk().open_session(&SessionKey::new("alpha", "other"));
    rig.nudge();
    search(&mut rig, "of other");
    rig.settle("the other alone again", |desk| desk.sidebar().len() == 1);
    rig.desk().open_session(&SessionKey::new("alpha", "kid"));
    rig.nudge();
    rig.settle("its parent is listed again", |desk| {
        desk.sidebar().len() == 2
    });
}
