//! Folding a branch in the sidebar and the mark of what it hides
//! (`docs/ev-view/workspace.md`, "Sidebar"): the fold control is a hit
//! region of the row, the hub drops the children's rows, and the parent's
//! mark is its own and the most pressing one of the rows it left out.

use crate::common;

use std::sync::{Arc, Mutex};

use common::{Rig, calm};
use ev_desk::app::Setup;
use ev_desk::record::Seen;
use ev_desk::sidebar::{FOLD, Fold, Mark};
use ev_host::{Event, Pointer, PointerKind};
use ev_live::{
    DirectoryUpdate, Firehose, Params, ProjectFilter, SessionKey, SessionStatus, Source, Summary,
};

/// Before the record of what was seen began: nothing is new.
const OLD: i64 = 1_700_000_000_000;
const NOW: i64 = 1_800_000_000_000;

fn summary(id: &str, parent: Option<&str>, status: SessionStatus) -> Summary {
    changed(id, parent, status, 0)
}

/// The summary of a session that changed `later` milliseconds after the
/// listing: the directory keeps the newest.
fn changed(id: &str, parent: Option<&str>, status: SessionStatus, later: i64) -> Summary {
    Summary {
        key: SessionKey::new("alpha", id),
        title: format!("title of {id}").into(),
        status,
        updated_ms: OLD + later,
        parent: parent.map(|p| SessionKey::new("alpha", p)),
        depth: 0,
        cwd: "".into(),
        activity: "".into(),
        last_turn: None,
        project: None,
        extra: None,
    }
}

/// A source whose directory is what the test says, and can change.
struct Roster {
    first: Vec<DirectoryUpdate>,
    later: Arc<Mutex<Vec<DirectoryUpdate>>>,
}

impl Source for Roster {
    fn work_projects(
        &self,
        _machine: Arc<str>,
    ) -> ev_live::BoxFuture<'static, Result<Vec<ev_protocol::WorkProject>, ev_live::RequestError>>
    {
        Box::pin(async { Ok(crate::reveal::projects()) })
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

/// A window over a parent `p` with two children, the first asking for an
/// approval; the reader has seen everything.
fn rig() -> (Rig, Later) {
    rig_with(
        vec![
            summary("p", None, SessionStatus::Idle),
            summary("c1", Some("p"), SessionStatus::Approval),
            summary("c2", Some("p"), SessionStatus::Idle),
        ],
        3,
    )
}

fn rig_with(sessions: Vec<Summary>, shown: usize) -> (Rig, Later) {
    let later = Arc::new(Mutex::new(Vec::new()));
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
    rig.settle("the listing", |desk| desk.sidebar().len() == shown);
    (rig, later)
}

fn move_to(rig: &mut Rig, x: f32, y: f32) {
    rig.send(Event::Pointer(Pointer::new(PointerKind::Moved, (x, y))));
    rig.pump();
}

/// The point on the first row where the pointer is over its fold control,
/// found by moving along the row: the control sits after the title, where
/// the shaper puts it.
fn fold_point(rig: &mut Rig) -> (f32, f32) {
    // the first row is 154 to 207 and its title line the top 21 points of it
    // after 6 of padding
    let y = 170.0;
    for x in (20u16..270).step_by(2) {
        let x = f32::from(x);
        move_to(rig, x, y);
        let hit = rig.desk().sidebar().view().hover().cloned();
        if hit.is_some_and(|h| h.index == 0 && h.hit == Some(FOLD)) {
            return (x, y);
        }
    }
    panic!("no fold control on the first row");
}

fn first(rig: &mut Rig) -> ev_desk::sidebar::SidebarRow {
    rig.desk().sidebar().row(0).expect("a first row")
}

#[test]
fn the_fold_control_hides_the_children_and_the_parent_carries_their_mark() {
    let (mut rig, _later) = rig();
    let row = first(&mut rig);
    assert_eq!(&*row.summary.key.id, "p");
    assert_eq!((row.fold, row.descendants), (Fold::Open, 2));
    assert_eq!(row.mark(), Mark::Quiet, "nothing is hidden");
    let (x, y) = fold_point(&mut rig);
    rig.click(x, y);
    rig.settle("the children fold away", |desk| desk.sidebar().len() == 1);
    let row = first(&mut rig);
    assert_eq!(row.fold, Fold::Folded);
    assert_eq!(row.hidden.count, 2);
    assert_eq!(row.own_mark(), Mark::Quiet);
    assert_eq!(row.mark(), Mark::Approval, "what the children ask");
    assert!(
        rig.desk().active_key().is_none(),
        "the control does not open the session"
    );
    // the control again shows the children
    let (x, y) = fold_point(&mut rig);
    rig.click(x, y);
    rig.settle("the children are back", |desk| desk.sidebar().len() == 3);
    let row = first(&mut rig);
    assert_eq!((row.fold, row.mark()), (Fold::Open, Mark::Quiet));
}

#[test]
fn a_click_beside_the_control_opens_the_session() {
    let (mut rig, _later) = rig();
    let y = common::side_rows::row_line_y(&rig, 0, 1);
    rig.click(30.0, y); // the row's second line
    rig.settle("the session opens", |desk| desk.active_key().is_some());
    assert_eq!(&*rig.desk().active_key().expect("a tab").id, "p");
}

#[test]
fn the_mark_follows_the_hidden_children_as_they_change() {
    let (mut rig, later) = rig();
    let (x, y) = fold_point(&mut rig);
    rig.click(x, y);
    rig.settle("folded", |desk| desk.sidebar().len() == 1);
    assert_eq!(first(&mut rig).mark(), Mark::Approval);
    // the order holds still while the pointer is on the sidebar or the list
    // has the keyboard: a click on the empty page takes both away
    rig.click(900.0, 300.0);
    // the approval is answered and the other child asks a question: the
    // parent's row, not a child's, says so
    later
        .lock()
        .expect("later")
        .push(DirectoryUpdate::Changes(vec![
            ev_live::SummaryChange::Upsert(changed("c1", Some("p"), SessionStatus::Idle, 1)),
            ev_live::SummaryChange::Upsert(changed("c2", Some("p"), SessionStatus::Question, 1)),
        ]));
    rig.settle("the mark changes", |desk| {
        desk.sidebar()
            .row(0)
            .is_some_and(|r| r.mark() == Mark::Question)
    });
    assert_eq!(rig.desk().sidebar().len(), 1, "still folded");
    // and when nothing presses, the parent is quiet again
    later
        .lock()
        .expect("later")
        .push(DirectoryUpdate::Changes(vec![
            ev_live::SummaryChange::Upsert(changed("c2", Some("p"), SessionStatus::Idle, 2)),
        ]));
    rig.settle("quiet", |desk| {
        desk.sidebar()
            .row(0)
            .is_some_and(|r| r.mark() == Mark::Quiet)
    });
}

#[test]
fn project_filter_keeps_fold_controls_and_search_only_temporarily_opens_the_branch() {
    let mut parent = summary("p", None, SessionStatus::Idle);
    parent.project = Some("p1".into());
    let mut sessions = vec![parent];
    sessions.extend((1..=5).map(|n| changed(&format!("c{n}"), Some("p"), SessionStatus::Idle, -n)));
    let (mut rig, _later) = rig_with(sessions, 5);
    rig.settle("the project catalog", |desk| {
        crate::reveal::projects_ready(desk)
    });

    let (x, y) = fold_point(&mut rig);
    rig.click(x, y);
    rig.settle("folded before filtering", |desk| desk.sidebar().len() == 1);
    let atlas = ProjectFilter::Id("p1".into());
    rig.click_label("All projects");
    rig.click_label("Atlas");
    rig.settle("Atlas applied", |desk| {
        desk.sidebar().snapshot().filter.project == atlas
    });
    assert_eq!(first(&mut rig).fold, Fold::Folded);

    let (x, y) = fold_point(&mut rig);
    rig.click(x, y);
    rig.settle("the three-child preview", |desk| desk.sidebar().len() == 5);
    let more = rig.desk().sidebar().row(4).unwrap().more.unwrap();
    assert_eq!(more.label(), "View more (2)");
    let y = common::side_rows::row_line_y(&rig, 4, 0);
    rig.click(80.0, y);
    rig.settle("all children after View more", |desk| {
        desk.sidebar().len() == 7
    });

    let (x, y) = fold_point(&mut rig);
    rig.click(x, y);
    rig.settle("folded within Atlas", |desk| desk.sidebar().len() == 1);
    rig.click_label("Atlas");
    rig.click_label("All projects");
    rig.settle("project cleared", |desk| {
        desk.sidebar().snapshot().filter.project == ProjectFilter::Any
    });
    assert_eq!(first(&mut rig).fold, Fold::Folded);
    rig.click_label("All projects");
    rig.click_label("Atlas");
    rig.settle("Atlas reapplied", |desk| {
        desk.sidebar().snapshot().filter.project == atlas
    });
    assert_eq!(first(&mut rig).fold, Fold::Folded);

    rig.click_label("Search sessions");
    rig.type_text("c5");
    rig.settle("search reveals the hidden match", |desk| {
        desk.sidebar()
            .row(0)
            .is_some_and(|row| &*row.summary.key.id == "c5")
    });
    assert_eq!(rig.desk().sidebar().len(), 1);
    assert_eq!(first(&mut rig).fold, Fold::None);
    rig.click_label("Clear search");
    rig.settle("search cleared", |desk| {
        desk.sidebar().snapshot().filter.query.is_empty()
    });
    assert_eq!(first(&mut rig).fold, Fold::Folded);
    assert_eq!(rig.desk().sidebar().len(), 1);
    assert!(rig.desk().active_key().is_none());
}

#[test]
fn a_search_opens_every_branch_and_offers_no_fold() {
    let (mut rig, _later) = rig();
    let (x, y) = fold_point(&mut rig);
    rig.click(x, y);
    rig.settle("folded", |desk| desk.sidebar().len() == 1);
    rig.click_label("Search sessions");
    rig.type_text("title");
    rig.settle("the branch opens", |desk| desk.sidebar().len() == 3);
    let row = first(&mut rig);
    assert_eq!(row.fold, Fold::None);
    assert_eq!(row.mark(), Mark::Quiet, "nothing is left out");
}
