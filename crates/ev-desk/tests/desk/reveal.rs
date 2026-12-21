//! Finding a session by key in the window: the search matches a
//! session's project by name, and opening a session the sidebar does not
//! list clears only the filters that hide it, as the old viewer's
//! `reveal` does.

use crate::common;

use std::sync::{Arc, Mutex};

use common::{Rig, calm};
use ev_desk::app::{Desk, Setup};
use ev_desk::record::Seen;
use ev_live::{
    DirectoryUpdate, Firehose, Params, SessionKey, SessionStatus, Source, Summary, SummaryChange,
};

/// Before the record of what was seen began: nothing is new.
const OLD: i64 = 1_700_000_000_000;
const NOW: i64 = 1_800_000_000_000;

fn summary(id: &str, parent: Option<&str>, project: Option<&str>) -> Summary {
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
        project: project.map(Into::into),
        extra: None,
    }
}

/// A source whose directory is what the test says, and can change.
struct Roster {
    first: Vec<DirectoryUpdate>,
    later: Arc<Mutex<Vec<DirectoryUpdate>>>,
}

pub(super) fn projects() -> Vec<ev_protocol::WorkProject> {
    [("p1", "Atlas"), ("p2", "Cedar")]
        .map(|(id, name)| ev_protocol::WorkProject {
            archived: false,
            id: id.into(),
            name: name.into(),
            description: None,
        })
        .into()
}

pub(super) fn projects_ready(desk: &Desk) -> bool {
    [("p1", "Atlas"), ("p2", "Cedar")]
        .into_iter()
        .all(|(id, name)| {
            desk.project_choices()
                .iter()
                .any(|(choice_id, choice_name)| choice_id == id && choice_name == name)
        })
}

impl Source for Roster {
    fn work_projects(
        &self,
        _machine: Arc<str>,
    ) -> ev_live::BoxFuture<'static, Result<Vec<ev_protocol::WorkProject>, ev_live::RequestError>>
    {
        Box::pin(async { Ok(projects()) })
    }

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
        let later = Arc::clone(&self.later);
        Box::pin(async move {
            for update in first {
                let _ = out.send(update).await;
            }
            loop {
                tokio::select! {
                    () = cancel.cancelled() => return,
                    () = tokio::time::sleep(std::time::Duration::from_millis(5)) => {}
                }
                let more: Vec<_> = std::mem::take(&mut *later.lock().expect("later"));
                for update in more {
                    let _ = out.send(update).await;
                }
            }
        })
    }
}

type Later = Arc<Mutex<Vec<DirectoryUpdate>>>;

/// A window over `sessions` of one machine.
fn rig(sessions: Vec<Summary>) -> (Rig, Later) {
    let later = Arc::new(Mutex::new(Vec::new()));
    let count = sessions.len();
    let source = Roster {
        first: vec![DirectoryUpdate::Listing {
            machine: "alpha".into(),
            sessions,
        }],
        later: Arc::clone(&later),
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
    (rig, later)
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
fn a_project_word_in_the_search_matches_the_sessions_of_that_project() {
    let (mut rig, _later) = rig(vec![
        summary("a", None, Some("p1")),
        summary("b", None, None),
        summary("c", None, Some("p2")),
    ]);
    rig.settle("all three and their project catalog", |desk| {
        desk.sidebar().len() == 3 && projects_ready(desk)
    });
    search(&mut rig, "atlas");
    rig.settle("the search keeps one", |desk| desk.sidebar().len() == 1);
    assert_eq!(ids(&mut rig), ["a"]);
    assert_eq!(rig.desk().sidebar().snapshot().filter.query, "atlas");
}

#[test]
fn a_search_result_names_the_project_of_the_parent_it_stands_on() {
    let (mut rig, later) = rig(vec![
        summary("parent", None, Some("p1")),
        summary("worker", Some("parent"), None),
    ]);
    rig.settle("the project catalog", |desk| projects_ready(desk));
    search(&mut rig, "worker");
    rig.settle("the search keeps the parent", |desk| {
        desk.sidebar().snapshot().filter.query == "worker" && desk.sidebar().len() == 1
    });
    assert_eq!(ids(&mut rig), ["parent"]);
    // the keyboard on the list holds the row order, and says the row
    rig.desk().sidebar().focus();
    rig.nudge();
    let says = |rig: &Rig, project: &str| {
        let want = format!(", alpha, {project}, ");
        rig.script
            .handler()
            .geometry()
            .iter()
            .any(|node| node.role() == ev_ui::Role::List && node.label().contains(&want))
    };
    assert!(says(&rig, "Atlas"));
    later
        .lock()
        .expect("later")
        .push(DirectoryUpdate::Changes(vec![SummaryChange::Upsert(
            summary("parent", None, Some("p2")),
        )]));
    let start = std::time::Instant::now();
    while !says(&rig, "Cedar") {
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        rig.nudge();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn opening_a_session_the_search_hides_clears_the_search_and_a_matching_one_keeps_it() {
    let (mut rig, _later) = rig(vec![summary("a", None, None), summary("b", None, None)]);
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
    let (mut rig, _later) = rig(vec![
        summary("p", None, None),
        summary("kid", Some("p"), None),
        summary("other", None, None),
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
