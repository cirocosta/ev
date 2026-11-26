//! Finding a session by key in the window: the search matches a
//! session's project by name, and opening a session the sidebar does not
//! list clears only the filters that hide it, as the old viewer's
//! `reveal` does.

use crate::common;

use std::sync::{Arc, Mutex};

use common::{Rig, calm};
use ev_desk::app::{Desk, Setup};
use ev_desk::record::Seen;
use ev_host::{Event, Pointer, PointerKind};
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
        .filter(|row| row.more.is_none())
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
fn a_search_result_shows_the_project_of_its_hidden_parent() {
    let (mut rig, later) = rig(vec![
        summary("parent", None, Some("p1")),
        summary("worker", Some("parent"), None),
    ]);
    rig.settle("the project catalog", |desk| projects_ready(desk));
    search(&mut rig, "worker");

    let worker = ev_desk::sidebar::row_id(&SessionKey::new("alpha", "worker"));
    let painted = |desk: &mut Desk| {
        let row = desk
            .sidebar()
            .view()
            .surface()
            .shown_rows()
            .find(|row| row.id == worker)?;
        let detail = row
            .chunk?
            .texts()
            .last()?
            .shaped
            .glyphs()
            .iter()
            .filter_map(|glyph| char::from_u32(glyph.glyph))
            .collect::<String>();
        Some((row.rect, detail))
    };
    rig.settle("only the worker paints", |desk| {
        let sidebar = desk.sidebar();
        sidebar.snapshot().filter.query == "worker"
            && sidebar.len() == 1
            && painted(desk).is_some_and(|(_, detail)| detail == "Atlas \u{b7} alpha")
    });
    let (row, detail) = painted(rig.desk()).expect("worker row");
    assert_eq!(detail, "Atlas \u{b7} alpha");

    // hovering holds the row order while the parent changes projects.
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (row.x + row.w / 2.0, row.y + row.h / 2.0),
    )));
    rig.pump();
    later
        .lock()
        .expect("later")
        .push(DirectoryUpdate::Changes(vec![SummaryChange::Upsert(
            summary("parent", None, Some("p2")),
        )]));
    rig.settle("the worker label follows its parent's project", |desk| {
        painted(desk).is_some_and(|(_, detail)| detail == "Cedar \u{b7} alpha")
    });
    assert_eq!(ids(&mut rig), ["worker"]);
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
fn opening_a_session_past_the_preview_or_under_a_fold_lists_it() {
    let mut all = vec![summary("p", None, None)];
    all.extend(["c1", "c2", "c3", "c4"].map(|id| summary(id, Some("p"), None)));
    let (mut rig, _later) = rig(all);
    rig.settle("the preview", |desk| desk.sidebar().len() == 5);
    let hidden = SessionKey::new("alpha", "c4");
    assert!(
        !ids(&mut rig).contains(&"c4".to_owned()),
        "past the preview"
    );
    rig.desk().open_session(&hidden);
    rig.nudge();
    rig.settle("the branch opens", |desk| {
        desk.sidebar()
            .snapshot()
            .find(&hidden)
            .is_some_and(|f| f.shown.is_some())
    });
    // folded: the same
    let parent = SessionKey::new("alpha", "p");
    rig.desk().hub().fold_children(&parent, true);
    rig.settle("folded", |desk| desk.sidebar().len() == 1);
    rig.desk().open_session(&hidden);
    rig.nudge();
    rig.settle("unfolded", |desk| {
        desk.sidebar()
            .snapshot()
            .find(&hidden)
            .is_some_and(|f| f.shown.is_some())
    });
}
