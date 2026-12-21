//! Sessions another one started never have a row in the sidebar
//! (`docs/desk.md`, "Sidebar"): the row of the session at the top says
//! what waits below it and is the one lit for a subsession's tab. The
//! machine's assistant has no row either.

use crate::common;

use std::sync::{Arc, Mutex};

use common::{Rig, calm};
use ev_desk::app::Setup;
use ev_desk::record::Seen;
use ev_desk::sidebar::{Mark, row_id};
use ev_desk::theme::role;
use ev_draw::color::Paint;
use ev_draw::geom::Rect;
use ev_live::{DirectoryUpdate, Firehose, Params, SessionKey, SessionStatus, Source, Summary};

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

/// A window over `p` (which started `c1`, asking for an approval, and
/// `c2`; `c1` started `g`), `q`, and the machine's assistant.
fn rig() -> (Rig, Later) {
    let later = Arc::new(Mutex::new(Vec::new()));
    let mut helper = summary("helper", None, SessionStatus::Approval);
    helper.extra = Some(Arc::new(ev_live::Extra {
        assistant: true,
        ..ev_live::Extra::default()
    }));
    let source = Roster {
        first: vec![DirectoryUpdate::Listing {
            machine: "alpha".into(),
            sessions: vec![
                changed("p", None, SessionStatus::Idle, 2),
                summary("c1", Some("p"), SessionStatus::Approval),
                summary("c2", Some("p"), SessionStatus::Idle),
                summary("g", Some("c1"), SessionStatus::Idle),
                changed("q", None, SessionStatus::Idle, 1),
                helper,
            ],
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
    rig.settle("the listing", |desk| {
        desk.sidebar().snapshot().rows.len() == 6
    });
    (rig, later)
}

fn ids(rig: &mut Rig) -> Vec<String> {
    let side = rig.desk().sidebar();
    (0..side.len())
        .filter_map(|at| side.row(at))
        .map(|row| row.summary.key.id.to_string())
        .collect()
}

fn first(rig: &mut Rig) -> ev_desk::sidebar::SidebarRow {
    rig.desk().sidebar().row(0).expect("a first row")
}

/// The sidebar rows with the selected fill under them.
fn lit(rig: &Rig) -> Vec<Rect> {
    rig.script
        .handler()
        .presenter()
        .0
        .resolved()
        .map(|(instance, _)| instance)
        .filter(|i| i.fill_paint() == Paint::indexed(role::FILL_2) && i.glyph_slot().is_none())
        .map(|i| i.rect())
        .filter(|r| r.x < 16.0 && r.w >= 100.0 && (r.h - ev_desk::sidebar::CARD).abs() < 0.5)
        .collect()
}

#[test]
fn only_top_sessions_are_listed_and_not_the_assistant() {
    let (mut rig, _later) = rig();
    assert_eq!(ids(&mut rig), ["p", "q"]);
    assert_eq!(first(&mut rig).descendants.count, 3);
}

#[test]
fn a_parent_shows_its_childs_approval_and_follows_it() {
    let (mut rig, later) = rig();
    let row = first(&mut rig);
    assert_eq!(row.own_mark(), Mark::Quiet);
    assert_eq!(row.mark(), Mark::Approval, "what the child asks");
    // the approval is answered and the other child asks a question
    let say = |updates| later.lock().expect("later").push(updates);
    say(DirectoryUpdate::Changes(vec![
        ev_live::SummaryChange::Upsert(changed("c1", Some("p"), SessionStatus::Idle, 1)),
        ev_live::SummaryChange::Upsert(changed("c2", Some("p"), SessionStatus::Question, 1)),
    ]));
    rig.settle("the mark changes", |desk| {
        desk.sidebar()
            .row(0)
            .is_some_and(|r| r.mark() == Mark::Question)
    });
    say(DirectoryUpdate::Changes(vec![
        ev_live::SummaryChange::Upsert(changed("c2", Some("p"), SessionStatus::Idle, 2)),
    ]));
    rig.settle("quiet", |desk| {
        desk.sidebar()
            .row(0)
            .is_some_and(|r| r.mark() == Mark::Quiet)
    });
    assert_eq!(rig.desk().sidebar().len(), 2);
}

#[test]
fn a_click_on_a_row_opens_its_own_session() {
    let (mut rig, _later) = rig();
    let y = common::side_rows::row_y(&rig, 0);
    rig.click(30.0, y);
    rig.settle("the session opens", |desk| desk.active_key().is_some());
    assert_eq!(&*rig.desk().active_key().expect("a tab").id, "p");
}

#[test]
fn a_subsessions_tab_lights_the_row_of_the_session_at_the_top() {
    let (mut rig, _later) = rig();
    assert_eq!(lit(&rig).len(), 0);
    let top = common::side_rows::row_y(&rig, 0);
    for child in ["c1", "g"] {
        rig.desk().open_session(&SessionKey::new("alpha", child));
        rig.nudge();
        let cards = lit(&rig);
        assert_eq!(cards.len(), 1, "{child}: {cards:?}");
        assert!(
            cards[0].y < top && top < cards[0].y + cards[0].h,
            "{child}: on the parent's row: {cards:?}"
        );
        let row = first(&mut rig);
        assert!(row.lit);
        assert_eq!(
            ev_ui::surface::Row::id(&row),
            row_id(&SessionKey::new("alpha", "p"))
        );
    }
}

#[test]
fn the_selected_and_the_hovered_rows_fills_do_not_touch() {
    let (mut rig, _later) = rig();
    let y = common::side_rows::row_y(&rig, 0);
    rig.click(60.0, y);
    rig.pump();
    let next = common::side_rows::row_y(&rig, 1);
    rig.send(ev_host::Event::Pointer(ev_host::Pointer::new(
        ev_host::PointerKind::Moved,
        (60.0, next),
    )));
    rig.pump();
    let fills: Vec<Rect> = rig
        .script
        .handler()
        .presenter()
        .0
        .resolved()
        .map(|(instance, _)| instance)
        .filter(|i| {
            [role::FILL_2, ev_ui::slot::HOVER]
                .map(Paint::indexed)
                .contains(&i.fill_paint())
                && i.glyph_slot().is_none()
        })
        .map(|i| i.rect())
        .filter(|r| r.x < 16.0 && r.w >= 100.0 && (r.h - ev_desk::sidebar::CARD).abs() < 0.5)
        .collect();
    assert_eq!(fills.len(), 2, "{fills:?}");
    let gap = (fills[0].y - fills[1].y).abs() - ev_desk::sidebar::CARD;
    assert!(gap >= 2.0, "{gap} between {fills:?}");
}
