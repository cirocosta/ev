//! The sidebar's marks, order and keyboard (`docs/ev-view/workspace.md`,
//! "Sidebar"), over a source that lists a few sessions by hand.

use crate::common;

use std::sync::{Arc, Mutex};

use common::{Rig, calm};
use ev_desk::app::Setup;
use ev_desk::record::Seen;
use ev_desk::sidebar::Mark;
use ev_host::{Event, Key, Modifiers, Pointer, PointerKind, code};
use ev_live::{
    DirectoryUpdate, Firehose, MachineStatus, Params, SessionKey, SessionStatus, Source, Summary,
};

/// 2026-06-01 and 2026-09-01, in milliseconds.
const JUNE: i64 = 1_780_272_000_000;
const SEPTEMBER: i64 = 1_788_220_800_000;
/// The clock of the window: after both.
const NOW: i64 = 1_800_000_000_000;

fn summary(machine: &str, id: &str, status: SessionStatus, updated_ms: i64) -> Summary {
    Summary {
        key: SessionKey::new(machine, id),
        title: format!("title of {id}").into(),
        status,
        updated_ms,
        parent: None,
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
    /// The catalog of projects, when the source has one.
    catalog: Option<Arc<Catalog>>,
}

/// A catalog of projects that is not answered while it is held.
#[derive(Default)]
struct Catalog {
    held: std::sync::atomic::AtomicBool,
    projects: Mutex<Vec<ev_protocol::WorkProject>>,
}

impl Source for Roster {
    fn work_projects(
        &self,
        _machine: Arc<str>,
    ) -> ev_live::BoxFuture<'static, Result<Vec<ev_protocol::WorkProject>, ev_live::RequestError>>
    {
        let catalog = self.catalog.clone();
        Box::pin(async move {
            let Some(catalog) = catalog else {
                return Err(ev_live::RequestError::new("this source has no projects"));
            };
            while catalog.held.load(std::sync::atomic::Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
            Ok(catalog.projects.lock().expect("projects").clone())
        })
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

fn listing(machine: &str, sessions: Vec<Summary>) -> DirectoryUpdate {
    DirectoryUpdate::Listing {
        machine: machine.into(),
        sessions,
    }
}

/// A window over `first`, the reader having seen nothing since the start
/// of 2026.
fn rig(first: Vec<DirectoryUpdate>) -> (Rig, Arc<Mutex<Vec<DirectoryUpdate>>>) {
    rig_with(first, None)
}

/// [`rig`] over a source with `catalog`.
fn rig_with(
    first: Vec<DirectoryUpdate>,
    catalog: Option<Arc<Catalog>>,
) -> (Rig, Arc<Mutex<Vec<DirectoryUpdate>>>) {
    let later = Arc::new(Mutex::new(Vec::new()));
    let source = Roster {
        first,
        later: Arc::clone(&later),
        catalog,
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
    // the rows of the window's own filter, not the hub's first listing:
    // until they are in, the window takes each new directory whole even
    // while the order holds, so a hold would not examine it
    rig.settle("the listing, under the window's filter", |desk| {
        let sent = desk.sidebar_filter().filter();
        !desk.sidebar().is_empty() && *desk.sidebar().snapshot().filter == sent
    });
    (rig, later)
}

fn marks(rig: &mut Rig) -> Vec<(String, Mark)> {
    let side = rig.desk().sidebar();
    (0..side.len())
        .filter_map(|at| side.row(at))
        .map(|row| (row.summary.key.id.to_string(), row.mark()))
        .collect()
}

fn mark_of(rig: &mut Rig, id: &str) -> Mark {
    marks(rig)
        .into_iter()
        .find(|(name, _)| name == id)
        .unwrap_or_else(|| panic!("a row for {id}"))
        .1
}

#[test]
fn a_machine_that_cannot_be_listed_marks_its_rows_offline() {
    let (mut rig, later) = rig(vec![
        listing(
            "alpha",
            vec![summary("alpha", "a1", SessionStatus::Idle, JUNE)],
        ),
        listing(
            "beta",
            vec![summary("beta", "b1", SessionStatus::Idle, JUNE)],
        ),
    ]);
    assert_eq!(mark_of(&mut rig, "b1"), Mark::NewResult);
    later.lock().expect("later").push(DirectoryUpdate::Machine {
        machine: "beta".into(),
        status: MachineStatus::Lost("unreachable".into()),
    });
    rig.settle("beta is offline", |desk| {
        desk.sidebar()
            .row(0)
            .into_iter()
            .chain(desk.sidebar().row(1))
            .any(|r| r.mark() == Mark::Offline)
    });
    assert_eq!(mark_of(&mut rig, "b1"), Mark::Offline);
    assert_eq!(
        mark_of(&mut rig, "a1"),
        Mark::NewResult,
        "alpha is reachable"
    );
}

#[test]
fn a_finished_turn_is_a_new_result_until_the_reader_opens_the_session() {
    let (mut rig, _later) = rig(vec![listing(
        "alpha",
        vec![
            summary("alpha", "idle", SessionStatus::Idle, JUNE),
            summary("alpha", "old", SessionStatus::Idle, 1_700_000_000_000),
            summary("alpha", "run", SessionStatus::Running, SEPTEMBER),
            summary("alpha", "ask", SessionStatus::Approval, SEPTEMBER),
        ],
    )]);
    assert_eq!(mark_of(&mut rig, "idle"), Mark::NewResult);
    assert_eq!(
        mark_of(&mut rig, "old"),
        Mark::Quiet,
        "before the record began"
    );
    assert_eq!(mark_of(&mut rig, "run"), Mark::Working);
    assert_eq!(mark_of(&mut rig, "ask"), Mark::Approval);
    // opening the session is looking at it
    let key = SessionKey::new("alpha", "idle");
    rig.desk().open_session(&key);
    rig.nudge();
    assert_eq!(mark_of(&mut rig, "idle"), Mark::Quiet);
}

#[test]
fn a_subagents_result_is_never_new() {
    let mut child = summary("alpha", "child", SessionStatus::Idle, JUNE);
    child.parent = Some(SessionKey::new("alpha", "parent"));
    let (mut rig, _later) = rig(vec![listing(
        "alpha",
        vec![
            summary("alpha", "parent", SessionStatus::Running, SEPTEMBER),
            child,
        ],
    )]);
    assert_eq!(mark_of(&mut rig, "child"), Mark::Quiet);
}

fn pointer(rig: &mut Rig, x: f32, y: f32) {
    rig.send(Event::Pointer(Pointer::new(PointerKind::Moved, (x, y))));
    rig.pump();
}

#[test]
fn the_order_holds_still_while_the_pointer_is_over_the_sidebar() {
    let (mut rig, later) = rig(vec![listing(
        "alpha",
        vec![
            summary("alpha", "a", SessionStatus::Idle, SEPTEMBER),
            summary("alpha", "b", SessionStatus::Idle, JUNE),
            summary("alpha", "c", SessionStatus::Idle, JUNE - 1000),
        ],
    )]);
    let first = |rig: &mut Rig| {
        rig.desk()
            .sidebar()
            .row(0)
            .expect("a row")
            .summary
            .key
            .id
            .to_string()
    };
    assert_eq!(first(&mut rig), "a");
    // the pointer is on the sidebar when "c" starts running, which sorts it first
    pointer(&mut rig, 120.0, 300.0);
    later
        .lock()
        .expect("later")
        .push(DirectoryUpdate::Changes(vec![
            ev_live::SummaryChange::Upsert(summary(
                "alpha",
                "c",
                SessionStatus::Running,
                SEPTEMBER + 1,
            )),
        ]));
    let moved = rig.desk().sidebar().snapshot().generation;
    rig.settle("the directory moved on", |desk| {
        desk.hub().directory().generation() > moved
    });
    pointer(&mut rig, 130.0, 310.0);
    assert_eq!(
        first(&mut rig),
        "a",
        "the rows did not move under the pointer"
    );
    // the pointer leaves: the order is the directory's
    pointer(&mut rig, 900.0, 300.0);
    rig.settle("the order follows", |desk| {
        desk.sidebar()
            .row(0)
            .is_some_and(|r| &*r.summary.key.id == "c")
    });
}

#[test]
fn up_and_down_move_enter_opens_and_escape_returns_the_keyboard() {
    let (mut rig, _later) = rig(vec![listing(
        "alpha",
        vec![
            summary("alpha", "a", SessionStatus::Idle, SEPTEMBER),
            summary("alpha", "b", SessionStatus::Idle, JUNE),
            summary("alpha", "c", SessionStatus::Idle, JUNE - 1000),
        ],
    )]);
    rig.desk().sidebar().focus();
    rig.nudge();
    assert_eq!(
        rig.desk().sidebar().cursor(),
        Some(0),
        "the cursor starts at the top"
    );
    rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
    rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
    assert_eq!(rig.desk().sidebar().cursor(), Some(2));
    rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
    assert_eq!(
        rig.desk().sidebar().cursor(),
        Some(2),
        "it stops at the last row"
    );
    rig.key(Key::Up, Modifiers::NONE, code::ARROW_UP);
    assert_eq!(rig.desk().sidebar().cursor(), Some(1));
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    assert_eq!(
        rig.desk().active_key(),
        Some(&SessionKey::new("alpha", "b"))
    );
    // Esc gives the keyboard back to the window
    rig.desk().sidebar().focus();
    rig.nudge();
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert_eq!(rig.desk().sidebar().cursor(), None);
}

#[test]
fn a_restarted_window_takes_the_new_worlds_directory_whose_generation_repeats_the_old() {
    let (first, key) = ev_desk::staged::messages();
    let mut setup = Setup::new(Arc::new(first));
    setup.open = vec![key];
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 1,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("the first world lists its sessions", |desk| {
        !desk.sidebar().snapshot().rows.is_empty()
    });
    // the next world starts its directory at the same generation
    for _ in 0..2 {
        let (next, key) = ev_desk::staged::messages();
        let idle = Arc::new(Firehose::new(Params {
            sessions: 1,
            ..calm()
        }));
        rig.desk().restart(Arc::new(next), idle, &[key]);
        rig.settle("the new world lists its sessions", |desk| {
            !desk.sidebar().snapshot().rows.is_empty()
        });
    }
}

fn child_of(parent: &str, id: &str, updated_ms: i64) -> Summary {
    let mut child = summary("alpha", id, SessionStatus::Idle, updated_ms);
    child.parent = Some(SessionKey::new("alpha", parent));
    child
}

fn ids(rig: &mut Rig) -> Vec<String> {
    let side = rig.desk().sidebar();
    (0..side.len())
        .filter_map(|at| side.row(at))
        .map(|row| match &row.more {
            Some(more) => more.label(),
            None => format!("{}@{}", row.summary.key.id, row.depth),
        })
        .collect()
}

#[test]
fn a_closed_session_and_what_it_started_are_not_listed() {
    let mut shut_child = child_of("shut", "orphan", SEPTEMBER - 10);
    shut_child.status = SessionStatus::Idle;
    let (mut rig, _later) = rig(vec![listing(
        "alpha",
        vec![
            summary("alpha", "open", SessionStatus::Idle, SEPTEMBER),
            child_of("open", "kid", SEPTEMBER - 1),
            summary("alpha", "shut", SessionStatus::Closed, SEPTEMBER - 5),
            shut_child,
        ],
    )]);
    // the old sidebar archives a closed session with its subagents
    rig.settle("the listing", |desk| !desk.sidebar().is_empty());
    assert_eq!(ids(&mut rig), ["open@0", "kid@1"]);
    // the full list still holds all four: only the shown rows are filtered
    assert_eq!(rig.desk().sidebar().snapshot().rows.len(), 4);
}

#[test]
fn children_nest_three_deep_with_a_view_more_row_that_the_keyboard_opens() {
    let mut sessions = vec![summary("alpha", "p", SessionStatus::Idle, SEPTEMBER)];
    for n in 1..=5 {
        sessions.push(child_of("p", &format!("k{n}"), SEPTEMBER - n));
    }
    sessions.push(failed_child("k4", "grandchild"));
    let (mut rig, later) = rig(vec![listing("alpha", sessions)]);
    assert_eq!(
        ids(&mut rig),
        ["p@0", "k1@1", "k2@1", "k3@1", "View more (2)"]
    );
    assert!(
        sidebar_ink(&mut rig, 0)
            .iter()
            .any(|(text, _)| text == "1 child failed")
    );
    // Down to the "View more" row and Enter: the hub shows the rest
    rig.desk().sidebar().focus();
    rig.nudge();
    for _ in 0..4 {
        rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
    }
    assert_eq!(rig.desk().sidebar().cursor(), Some(4));
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    rig.settle("the rest of the children", |desk| desk.sidebar().len() == 8);
    assert_eq!(
        ids(&mut rig),
        [
            "p@0",
            "k1@1",
            "k2@1",
            "k3@1",
            "k4@1",
            "grandchild@2",
            "k5@1",
            "View less"
        ]
    );
    assert_eq!(rig.desk().active_key(), None, "it opened no session");
    assert_eq!(mark_of(&mut rig, "grandchild"), Mark::Failed);
    assert!(
        !sidebar_ink(&mut rig, 0)
            .iter()
            .any(|(text, _)| text.contains("failed"))
    );
    let mut retried = failed_child("k4", "grandchild");
    retried.last_turn.as_mut().expect("turn").end = ev_live::TurnEnd::Done;
    retried.updated_ms += 1;
    upsert(&later, retried);
    rig.settle("successful retry", |desk| {
        desk.sidebar()
            .row(5)
            .is_some_and(|row| row.mark() == Mark::Quiet)
    });
    // and the same row folds them again
    for _ in 0..3 {
        rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
    }
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    rig.settle("the preview again", |desk| desk.sidebar().len() == 5);
}

fn failed_child(parent: &str, id: &str) -> Summary {
    let mut child = child_of(parent, id, SEPTEMBER - 10);
    child.last_turn = Some(ev_live::LastTurn {
        time_ms: child.updated_ms,
        end: ev_live::TurnEnd::Failed,
        error: None,
    });
    child
}

fn sidebar_ink(rig: &mut Rig, index: usize) -> Vec<(String, Option<u8>)> {
    rig.desk()
        .sidebar()
        .view()
        .surface()
        .shown_rows()
        .find(|row| row.index == index)
        .and_then(|row| row.chunk)
        .expect("prepared sidebar row")
        .texts()
        .iter()
        .map(|text| {
            let glyphs = text.shaped.glyphs();
            let ink = glyphs
                .first()
                .and_then(|g| match text.shaped.style(g.run).paint {
                    ev_draw::color::Paint::Indexed { index, .. } => Some(index.0),
                    ev_draw::color::Paint::Literal(_) => None,
                });
            (
                glyphs
                    .iter()
                    .filter_map(|g| char::from_u32(g.glyph))
                    .collect(),
                ink,
            )
        })
        .collect()
}

fn click_fold(rig: &mut Rig) {
    click_fold_at(rig, 0);
}

fn click_fold_at(rig: &mut Rig, index: usize) {
    let row = rig
        .desk()
        .sidebar()
        .view()
        .surface()
        .shown_rows()
        .find(|row| row.index == index)
        .expect("parent");
    let hit = row
        .chunk
        .expect("prepared parent")
        .hit_rect(ev_desk::sidebar::FOLD)
        .expect("fold control");
    let (x, y) = (
        row.rect.x + hit.x + hit.w / 2.0,
        row.rect.y + hit.y + hit.h / 2.0,
    );
    rig.click(x, y);
}

#[test]
fn a_folded_failure_is_muted_and_only_the_revealed_child_is_red() {
    let mut parent = summary("alpha", "p", SessionStatus::Idle, 0);
    parent.title = "".into();
    parent.last_turn = Some(ev_live::LastTurn {
        time_ms: 0,
        end: ev_live::TurnEnd::Done,
        error: None,
    });
    let (mut rig, _) = rig(vec![listing(
        "alpha",
        vec![parent, failed_child("p", "bad")],
    )]);
    rig.desk().set_sidebar_width(200.0);
    rig.nudge();
    click_fold(&mut rig);
    rig.settle("folded", |desk| desk.sidebar().len() == 1);
    let danger = Some(ev_desk::theme::role::DANGER);
    let painted = sidebar_ink(&mut rig, 0);
    assert!(painted.iter().all(|(_, ink)| *ink != danger), "{painted:?}");
    assert_eq!(mark_of(&mut rig, "p"), Mark::Quiet);
    assert!(
        painted.contains(&(
            "1 child failed".to_owned(),
            Some(ev_desk::theme::role::TEXT_2)
        )),
        "{painted:?}"
    );
    rig.desk().sidebar().focus();
    rig.nudge();
    rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
    let geometry = rig.script.handler().geometry();
    assert!(
        geometry.iter().any(|node| node.role() == ev_ui::Role::List
            && node.label() == "No input yet: 1 child failed")
    );
    click_fold(&mut rig);
    rig.settle("unfolded", |desk| desk.sidebar().len() == 2);
    assert!(
        !sidebar_ink(&mut rig, 0)
            .iter()
            .any(|(text, _)| text.contains("failed"))
    );
    assert!(sidebar_ink(&mut rig, 1).contains(&("Failed".to_owned(), danger)));
}

#[test]
fn a_deep_fold_keeps_both_title_and_plural_failure_cue_at_minimum_width() {
    for count in [2, 99] {
        let mut sessions = vec![summary("alpha", "root", SessionStatus::Idle, SEPTEMBER)];
        let mut parent = "root".to_owned();
        for depth in 1..=6 {
            let id = format!("depth-{depth}");
            let mut child = child_of(&parent, &id, SEPTEMBER);
            child.title = "Fix".into();
            sessions.push(child);
            parent = id;
        }
        sessions.extend((0..count).map(|i| failed_child(&parent, &format!("bad-{i}"))));
        let (mut rig, _) = rig(vec![listing("alpha", sessions)]);
        rig.desk().set_sidebar_width(200.0);
        rig.nudge();
        click_fold_at(&mut rig, 6);
        rig.settle("deep fold", |desk| desk.sidebar().len() == 7);
        assert_eq!(rig.desk().sidebar().row(6).unwrap().hidden.failed, count);
        let row = rig
            .desk()
            .sidebar()
            .view()
            .surface()
            .shown_rows()
            .find(|r| r.index == 6)
            .unwrap();
        let fold = row
            .chunk
            .as_ref()
            .unwrap()
            .hit_rect(ev_desk::sidebar::FOLD)
            .unwrap();
        assert_eq!(row.rect.w, 200.0);
        let texts = row
            .chunk
            .unwrap()
            .texts()
            .iter()
            .map(|t| {
                let word: String = t
                    .shaped
                    .glyphs()
                    .iter()
                    .filter_map(|g| char::from_u32(g.glyph))
                    .collect();
                (word, t.origin, t.shaped.width())
            })
            .collect::<Vec<_>>();
        let (title_at, title_w) = texts.iter().find(|(s, _, _)| s == "Fix").map_or_else(
            || panic!("owning title missing: {texts:?}"),
            |(_, at, w)| (*at, *w),
        );
        assert!(
            title_at.x >= ev_desk::sidebar::card_left(6, row.rect.w)
                && title_at.x + title_w <= fold.x
        );
        let (cue_at, cue_w) = texts
            .iter()
            .find(|(s, _, _)| s.starts_with(&count.to_string()) && s.ends_with("failed"))
            .map_or_else(
                || panic!("failure cue missing: {texts:?}"),
                |(_, at, w)| (*at, *w),
            );
        assert!(cue_at.x >= 0.0 && cue_at.x + cue_w <= row.rect.w);
        assert!(cue_at.y > title_at.y + 10.0 || cue_at.x >= title_at.x + title_w);
    }
}

#[test]
fn large_folded_counts_stay_inside_their_lanes() {
    for failures in [998, 999, 9_999, 10_000] {
        let updated = NOW - 19 * 7 * 24 * 60 * 60 * 1000;
        let mut sessions = vec![summary("alpha", "root", SessionStatus::Idle, updated)];
        let mut parent = "root".to_owned();
        for depth in 1..=6 {
            let id = format!("depth-{depth}");
            let mut child = child_of(&parent, &id, updated);
            child.title = "Fix".into();
            sessions.push(child);
            parent = id;
        }
        sessions.last_mut().unwrap().last_turn = failed_child("unused", "bad").last_turn;
        let mut ask = child_of(&parent, "ask", updated);
        ask.status = SessionStatus::Approval;
        sessions.push(ask);
        sessions.extend((0..failures).map(|i| failed_child(&parent, &format!("bad-{i}"))));
        let (mut rig, _) = rig(vec![listing("alpha", sessions)]);
        rig.desk().set_sidebar_width(200.0);
        rig.nudge();
        click_fold_at(&mut rig, 6);
        rig.settle("deep fold", |desk| desk.sidebar().len() == 7);
        assert_eq!(rig.desk().sidebar().row(6).unwrap().hidden.failed, failures);
        for width in [200.0, 205.0, 240.0] {
            rig.desk().set_sidebar_width(width);
            rig.nudge();
            let row = rig
                .desk()
                .sidebar()
                .view()
                .surface()
                .shown_rows()
                .find(|row| row.index == 6)
                .unwrap();
            let chunk = row.chunk.unwrap();
            let texts: Vec<_> = chunk
                .texts()
                .iter()
                .map(|t| {
                    let text: String = t
                        .shaped
                        .glyphs()
                        .iter()
                        .filter_map(|g| char::from_u32(g.glyph))
                        .collect();
                    (text, t.origin.x, t.origin.x + t.shaped.width())
                })
                .collect();
            let find = |pick: &dyn Fn(&str) -> bool| {
                texts
                    .iter()
                    .find(|(s, _, _)| pick(s))
                    .unwrap_or_else(|| panic!("{texts:?}"))
            };
            let age = find(&|s| s == "19w");
            let count = find(&|s| s == (failures + 1).to_string());
            let cue = find(&|s| s.ends_with("failed") && s != "failed");
            assert!(count.1 >= 0.0 && count.2 <= age.1, "{width}: {texts:?}");
            assert!(cue.1 >= 0.0 && cue.2 <= width, "{width}: {texts:?}");
        }
    }
}

#[test]
fn a_failed_parent_still_shows_its_own_failure_with_a_hidden_approval() {
    let mut parent = failed_child("unused", "p");
    parent.parent = None;
    let mut ask = child_of("p", "ask", SEPTEMBER - 1);
    ask.status = SessionStatus::Approval;
    let (mut rig, _) = rig(vec![listing("alpha", vec![parent, ask])]);
    rig.desk().set_sidebar_width(200.0);
    rig.nudge();
    click_fold(&mut rig);
    rig.settle("folded", |desk| desk.sidebar().len() == 1);
    let ink = sidebar_ink(&mut rig, 0);
    assert!(
        ink.contains(&("Approval".into(), Some(ev_desk::theme::role::ACCENT))),
        "{ink:?}"
    );
    assert!(
        ink.contains(&("Failed".into(), Some(ev_desk::theme::role::DANGER))),
        "{ink:?}"
    );
}

#[test]
fn a_hidden_retry_invalidates_the_parent_chunk_without_changing_its_id() {
    use ev_ui::surface::Row;
    let parent = summary("alpha", "p", SessionStatus::Idle, SEPTEMBER);
    let mut ask = child_of("p", "ask", SEPTEMBER - 1);
    ask.status = SessionStatus::Approval;
    let mut failed = failed_child("p", "bad");
    let other = summary("alpha", "other", SessionStatus::Idle, SEPTEMBER - 20);
    let (mut rig, later) = rig(vec![listing(
        "alpha",
        vec![parent, ask, failed.clone(), other],
    )]);
    click_fold(&mut rig);
    rig.settle("folded", |desk| desk.sidebar().len() == 2);
    // keep both pointer and keyboard in the list while the update arrives
    let before = rig.desk().sidebar().row(0).expect("parent");
    let old_paint = sidebar_ink(&mut rig, 0);
    assert!(
        old_paint.iter().any(|(text, _)| text == "1 child failed"),
        "{old_paint:?}"
    );
    assert_eq!(before.mark(), Mark::Approval);
    failed.last_turn.as_mut().expect("turn").end = ev_live::TurnEnd::Done;
    failed.updated_ms += 1;
    let generation = rig.desk().sidebar().snapshot().generation;
    upsert(&later, failed);
    upsert(
        &later,
        summary("alpha", "other", SessionStatus::Approval, SEPTEMBER + 1),
    );
    rig.settle("retry published with order still held", |desk| {
        let published = desk.hub().directory().load().generation;
        published > generation && desk.held_directory_seen() >= desk.hub().directory().generation()
    });
    assert_eq!(order(&mut rig), ["p", "other"]);
    assert_eq!(rig.desk().sidebar().snapshot().generation, generation);
    let after = rig.desk().sidebar().row(0).expect("parent");
    assert_eq!(after.id(), before.id());
    assert_eq!(after.hidden.count, before.hidden.count);
    assert_eq!(after.hidden.strongest, before.hidden.strongest);
    assert_eq!(after.mark(), Mark::Approval);
    assert_ne!(after.rev(), before.rev());
    let painted = sidebar_ink(&mut rig, 0);
    assert!(
        painted.iter().any(|(text, _)| text == "Approval"),
        "{painted:?}"
    );
    assert!(
        !painted.iter().any(|(text, _)| text.contains("failed")),
        "{painted:?}"
    );
}

#[test]
fn scrolling_a_held_sidebar_refreshes_hidden_failures_without_a_publication() {
    let mut sessions = vec![summary("alpha", "near", SessionStatus::Idle, SEPTEMBER)];
    sessions.extend((0..150).map(|i| {
        summary(
            "alpha",
            &format!("spacer-{i}"),
            SessionStatus::Idle,
            SEPTEMBER - 1,
        )
    }));
    sessions.push(summary("alpha", "far", SessionStatus::Idle, JUNE));
    for parent in ["near", "far"] {
        sessions.extend((0..3).map(|i| child_of(parent, &format!("{parent}-{i}"), SEPTEMBER)));
        sessions.push(failed_child(parent, &format!("{parent}-bad")));
    }
    let (mut rig, later) = rig(vec![listing("alpha", sessions)]);
    let far = rig.desk().sidebar().len() - 5;
    assert_eq!(
        rig.desk()
            .sidebar()
            .row(far)
            .unwrap()
            .summary
            .key
            .id
            .as_ref(),
        "far"
    );
    assert_eq!(rig.desk().sidebar().row(far).unwrap().hidden.failed, 1);
    pointer(&mut rig, 100.0, 300.0);
    let held = rig.desk().sidebar().snapshot().generation;
    for parent in ["near", "far"] {
        let mut retried = failed_child(parent, &format!("{parent}-bad"));
        retried.last_turn.as_mut().unwrap().end = ev_live::TurnEnd::Done;
        upsert(&later, retried);
    }
    rig.settle(
        "both retries arrived and the near row was refreshed",
        |desk| {
            let next = desk.hub().directory().load();
            next.shown
                .get(far)
                .is_some_and(|row| row.hidden.failed == 0)
                && desk.sidebar().row(0).unwrap().hidden.failed == 0
        },
    );
    assert_eq!(rig.desk().sidebar().snapshot().generation, held);
    assert_eq!(rig.desk().sidebar().row(far).unwrap().hidden.failed, 1);
    let published = rig.desk().hub().directory().generation();
    let id = ev_ui::surface::Row::id(&rig.desk().sidebar().row(far).unwrap());
    rig.desk()
        .sidebar()
        .view()
        .surface_mut()
        .scroll_to(ev_ui::surface::Anchor::Row { id, offset: 0.0 });
    rig.nudge();
    // Wait for the worker's wake, with no more input or publications.
    rig.settle("the newly visible row refreshed", |desk| {
        desk.sidebar().row(far).unwrap().hidden.failed == 0
            && desk
                .sidebar()
                .view()
                .layout()
                .is_some_and(|layout| layout.rows_in_view.contains(&far))
    });
    assert_eq!(rig.desk().hub().directory().generation(), published);
    assert_eq!(rig.desk().sidebar().snapshot().generation, held);
    assert_eq!(rig.desk().sidebar().row(far).unwrap().hidden.failed, 0);
}

#[test]
fn a_held_preview_counts_its_own_hidden_members_not_the_next_previews() {
    let p = summary("alpha", "p", SessionStatus::Idle, SEPTEMBER);
    let mut visible_bad = failed_child("p", "visible");
    visible_bad.updated_ms += 1;
    let mut hidden_bad = failed_child("p", "hidden");
    let (mut rig, later) = rig(vec![listing(
        "alpha",
        vec![
            p,
            child_of("p", "a", SEPTEMBER),
            child_of("p", "b", SEPTEMBER - 1),
            visible_bad,
            hidden_bad.clone(),
        ],
    )]);
    let held = ids(&mut rig);
    assert!(held.iter().any(|id| id == "visible@1"), "{held:?}");
    assert_eq!(rig.desk().sidebar().row(0).unwrap().hidden.failed, 1);
    pointer(&mut rig, 100.0, 300.0);
    hidden_bad.status = SessionStatus::Running;
    let generation = rig.desk().sidebar().snapshot().generation;
    upsert(&later, hidden_bad);
    rig.settle("new preview computed while held", |desk| {
        let slot = desk.hub().directory();
        slot.load().generation > generation && desk.held_directory_seen() >= slot.generation()
    });
    assert_eq!(ids(&mut rig), held);
    assert_eq!(rig.desk().sidebar().row(0).unwrap().hidden.failed, 0);
    assert_eq!(
        rig.desk()
            .hub()
            .directory()
            .load()
            .shown
            .get(0)
            .unwrap()
            .hidden
            .failed,
        1
    );
    pointer(&mut rig, 900.0, 300.0);
    rig.settle("the preview reorders after release", |desk| {
        desk.sidebar().snapshot().generation > generation
    });
    assert!(ids(&mut rig).iter().any(|id| id == "hidden@1"));
    assert_eq!(rig.desk().sidebar().row(0).unwrap().hidden.failed, 1);
}

#[test]
fn the_search_box_filters_in_the_hub_and_nests_the_matches() {
    let (mut rig, _later) = rig(vec![listing(
        "alpha",
        vec![
            summary("alpha", "a", SessionStatus::Idle, SEPTEMBER),
            summary("alpha", "b", SessionStatus::Idle, SEPTEMBER - 1),
            child_of("a", "c", SEPTEMBER - 2),
        ],
    )]);
    assert_eq!(ids(&mut rig), ["a@0", "c@1", "b@0"]);
    // "title of c" is the title of the child: it nests alone, as a root
    let field = rig.center_of("Search sessions").expect("the search field");
    rig.click(field.x, field.y);
    rig.type_text("of c");
    rig.settle("the hub filtered", |desk| desk.sidebar().len() == 1);
    assert_eq!(ids(&mut rig), ["c@0"]);
    assert_eq!(rig.desk().sidebar().snapshot().matched, 1);
}

/// A window over a source that lists nothing yet.
fn quiet() -> (Rig, Arc<Mutex<Vec<DirectoryUpdate>>>) {
    let later = Arc::new(Mutex::new(Vec::new()));
    let source = Roster {
        first: Vec::new(),
        later: Arc::clone(&later),
        catalog: None,
    };
    let mut setup = Setup::new(Arc::new(source));
    setup.restored.sidebar_open = true;
    setup.clock = Arc::new(|| NOW);
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    (Rig::with_setup(setup, firehose), later)
}

#[test]
fn an_empty_sidebar_says_why_and_a_lost_machine_gets_a_row_with_its_error() {
    let (mut rig, later) = quiet();
    // no machine has answered
    assert!(rig.center_of("Looking for ev servers").is_some());
    // a machine answered with nothing
    later
        .lock()
        .expect("later")
        .push(listing("alpha", Vec::new()));
    rig.settle("the machine is known", |desk| {
        desk.sidebar().snapshot().machines.len() == 1
    });
    assert!(rig.center_of("Looking for ev servers").is_none());
    assert!(rig.center_of("No sessions yet").is_some());
    // a session shows and the words go
    later.lock().expect("later").push(listing(
        "alpha",
        vec![summary("alpha", "a1", SessionStatus::Idle, JUNE)],
    ));
    rig.settle("the row shows", |desk| !desk.sidebar().is_empty());
    assert!(rig.center_of("No sessions yet").is_none());
    // a search that keeps none
    rig.click_label("Search sessions");
    rig.type_text("zzz");
    rig.settle("the filter keeps none", |desk| desk.sidebar().is_empty());
    assert!(rig.center_of("No matching sessions").is_some());
    // a machine that cannot be listed: its name and the error
    later.lock().expect("later").push(DirectoryUpdate::Machine {
        machine: "beta".into(),
        status: MachineStatus::Lost("connection refused".into()),
    });
    rig.settle("the row of the lost machine", |desk| {
        !desk.sidebar().lost().is_empty()
    });
    assert!(rig.center_of("connection refused").is_some());
    assert!(rig.center_of("beta").is_some());
}

#[test]
fn a_failed_last_turn_is_a_failed_mark_until_work_runs_again() {
    let ended = |end| {
        Some(ev_live::LastTurn {
            time_ms: JUNE,
            end,
            error: None,
        })
    };
    let mut bad = summary("alpha", "bad", SessionStatus::Idle, JUNE);
    bad.last_turn = ended(ev_live::TurnEnd::Failed);
    let mut done = summary("alpha", "done", SessionStatus::Idle, JUNE);
    done.last_turn = ended(ev_live::TurnEnd::Done);
    let mut again = summary("alpha", "again", SessionStatus::Running, JUNE);
    again.last_turn = ended(ev_live::TurnEnd::Failed);
    let (mut rig, _later) = rig(vec![listing("alpha", vec![bad, done, again])]);
    assert_eq!(mark_of(&mut rig, "bad"), Mark::Failed);
    assert_eq!(mark_of(&mut rig, "done"), Mark::NewResult);
    assert_eq!(
        mark_of(&mut rig, "again"),
        Mark::Working,
        "work outranks a past failure"
    );
    // reading it does not clear a failure: the turn still failed
    rig.desk().open_session(&SessionKey::new("alpha", "bad"));
    rig.nudge();
    assert_eq!(mark_of(&mut rig, "bad"), Mark::Failed);
    let word = ev_desk::sidebar::mark_word(Mark::Failed);
    assert_eq!(word.map(|(text, _)| text), Some("Failed"));
}

#[test]
fn questions_are_blue_and_approvals_are_amber() {
    use ev_desk::sidebar::mark_word;
    use ev_desk::theme::role;

    assert_eq!(mark_word(Mark::Question), Some(("Question", role::BLUE)));
    assert_eq!(mark_word(Mark::Approval), Some(("Approval", role::ACCENT)));
}

/// A right click at a window point.
fn right_click(rig: &mut Rig, x: f32, y: f32) {
    let at = |kind| {
        Event::Pointer(Pointer {
            kind,
            position: (x, y),
            button: Some(ev_host::Button::Right),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: ev_host::Time::default(),
        })
    };
    pointer(rig, x, y);
    rig.send(at(PointerKind::Down));
    rig.pump();
    rig.send(at(PointerKind::Up));
    rig.pump();
}

#[test]
fn sidebar_rename_cancel_returns_to_the_existing_composer_draft() {
    let session = summary("alpha", "fixture", SessionStatus::Idle, JUNE);
    let key = session.key.clone();
    let source = common::listed::Listed::new(vec![session], &common::journal(&[("hi", "hello")]));
    let bus = source.bus();
    let mut setup = Setup::new(Arc::new(source));
    setup.restored.sidebar_open = true;
    setup.open = vec![key];
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(calm())));
    rig.ready();
    rig.type_text("kept draft");
    let y = common::side_rows::row_line_y(&rig, 0, 0);
    right_click(&mut rig, 120.0, y);
    rig.click_label("Rename\u{2026}");
    assert!(rig.center_of("Name this session").is_some());
    rig.type_text("Discarded title");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.center_of("Name this session").is_none());

    rig.type_text("!");
    assert_eq!(
        rig.script
            .window(rig.window)
            .and_then(|window| window.text_input())
            .map(|input| input.text.as_str()),
        Some("kept draft!")
    );
    assert_eq!(bus.sent(), [] as [ev_live::Command; 0]);
}

#[test]
fn a_right_click_opens_the_rows_menu_with_copy_and_read_items() {
    let mut with_cwd = summary("alpha", "mine", SessionStatus::Idle, JUNE);
    with_cwd.cwd = "/work/repo".into();
    with_cwd.last_turn = Some(ev_live::LastTurn {
        time_ms: JUNE,
        end: ev_live::TurnEnd::Done,
        error: None,
    });
    let mut finished = summary("alpha", "old", SessionStatus::Idle, 1_700_000_000_000);
    finished.last_turn = Some(ev_live::LastTurn {
        time_ms: 1_700_000_000_000,
        end: ev_live::TurnEnd::Done,
        error: None,
    });
    let (mut rig, _later) = rig(vec![listing("alpha", vec![with_cwd, finished])]);
    // the first row ("mine", newer) has a new result
    let y = common::side_rows::row_line_y(&rig, 0, 0);
    right_click(&mut rig, 120.0, y);
    for label in [
        "Open",
        "Copy Session ID",
        "Copy Session Directory",
        "Mark as Read",
    ] {
        assert!(rig.center_of(label).is_some(), "{label}");
    }
    assert!(rig.center_of("Mark as Unread").is_none());
    rig.click_label("Copy Session Directory");
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("/work/repo"));
    assert!(
        rig.center_of("Copy Session ID").is_none(),
        "a pick closes the menu"
    );
    // marking it read clears the mark
    assert_eq!(mark_of(&mut rig, "mine"), Mark::NewResult);
    let y = common::side_rows::row_line_y(&rig, 0, 0);
    right_click(&mut rig, 120.0, y);
    rig.click_label("Mark as Read");
    assert_eq!(mark_of(&mut rig, "mine"), Mark::Quiet);
    // and as unread brings it back
    let y = common::side_rows::row_line_y(&rig, 0, 0);
    right_click(&mut rig, 120.0, y);
    assert!(rig.center_of("Mark as Read").is_none());
    rig.click_label("Mark as Unread");
    assert_eq!(mark_of(&mut rig, "mine"), Mark::NewResult);
    // a session with no directory dims that item; Open opens the session
    let y = common::side_rows::row_line_y(&rig, 1, 0);
    right_click(&mut rig, 120.0, y);
    rig.click_label("Copy Session ID");
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("old"));
    let y = common::side_rows::row_line_y(&rig, 1, 0);
    right_click(&mut rig, 120.0, y);
    rig.click_label("Open");
    assert_eq!(
        rig.desk().active_key(),
        Some(&SessionKey::new("alpha", "old"))
    );
    // Escape closes a menu without a pick
    let y = common::side_rows::row_line_y(&rig, 0, 0);
    right_click(&mut rig, 120.0, y);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.center_of("Open").is_none());
}

fn upsert(later: &Arc<Mutex<Vec<DirectoryUpdate>>>, session: Summary) {
    later
        .lock()
        .expect("later")
        .push(DirectoryUpdate::Changes(vec![
            ev_live::SummaryChange::Upsert(session),
        ]));
}

fn held_rig() -> (Rig, Arc<Mutex<Vec<DirectoryUpdate>>>) {
    let (mut rig, later) = rig(vec![listing(
        "alpha",
        vec![
            summary("alpha", "a", SessionStatus::Idle, SEPTEMBER),
            summary("alpha", "b", SessionStatus::Idle, JUNE),
            summary("alpha", "c", SessionStatus::Idle, JUNE - 1000),
        ],
    )]);
    pointer(&mut rig, 120.0, 300.0);
    (rig, later)
}

fn order(rig: &mut Rig) -> Vec<String> {
    let side = rig.desk().sidebar();
    (0..side.len())
        .filter_map(|at| side.row(at))
        .map(|row| row.summary.key.id.to_string())
        .collect()
}

#[test]
fn a_held_sidebar_shows_a_rows_new_status_in_its_place_and_releases_the_order() {
    let (mut rig, later) = held_rig();
    // "c" starts running, which sorts it first once the hold ends
    upsert(
        &later,
        summary("alpha", "c", SessionStatus::Running, SEPTEMBER + 1),
    );
    rig.settle("the row shows Working where it was", |desk| {
        desk.sidebar()
            .row(2)
            .is_some_and(|r| r.mark() == Mark::Working)
    });
    assert_eq!(order(&mut rig), ["a", "b", "c"], "the order held");
    // the pointer leaves: the order is the directory's
    pointer(&mut rig, 900.0, 300.0);
    rig.settle("the order follows", |desk| {
        desk.sidebar()
            .row(0)
            .is_some_and(|r| &*r.summary.key.id == "c")
    });
}

#[test]
fn a_held_sidebar_keeps_new_rows_waiting_until_the_hold_ends() {
    let (mut rig, later) = held_rig();
    upsert(
        &later,
        summary("alpha", "c", SessionStatus::Running, SEPTEMBER + 1),
    );
    upsert(&later, summary("alpha", "d", SessionStatus::Idle, JUNE));
    // "c" shows its change: the directory with "d" was consumed by then
    rig.settle("c updated", |desk| {
        desk.sidebar()
            .row(2)
            .is_some_and(|r| r.mark() == Mark::Working)
            && desk.held_directory_seen() >= desk.hub().directory().generation()
    });
    assert_eq!(order(&mut rig), ["a", "b", "c"], "no new row while held");
    pointer(&mut rig, 900.0, 300.0);
    rig.settle("the new row arrives", |desk| desk.sidebar().len() == 4);
}

#[test]
fn a_held_sidebar_asks_for_no_frame_when_a_shown_row_did_not_change() {
    let (mut rig, later) = held_rig();
    rig.pump();
    let moved = rig.desk().sidebar().snapshot().generation;
    // the same facts again: a new snapshot, nothing to show
    upsert(&later, summary("alpha", "b", SessionStatus::Idle, JUNE));
    rig.settle("the directory moved on and was examined", |desk| {
        let generation = desk.hub().directory().generation();
        generation > moved && desk.held_directory_seen() >= generation
    });
    let frames = rig.frames();
    rig.pump();
    assert_eq!(rig.frames(), frames, "nothing asked for a frame");
    assert_eq!(order(&mut rig), ["a", "b", "c"]);
}

/// A reordering change made while the sidebar holds, and the barrier
/// that proves the window examined it while it held.
fn reorder_while_held(rig: &mut Rig, later: &Arc<Mutex<Vec<DirectoryUpdate>>>) {
    upsert(
        later,
        summary("alpha", "c", SessionStatus::Running, SEPTEMBER + 1),
    );
    rig.settle("c shows Working in place", |desk| {
        desk.sidebar()
            .row(2)
            .is_some_and(|r| r.mark() == Mark::Working)
    });
    assert_eq!(order(rig), ["a", "b", "c"], "held");
}

#[test]
fn the_hold_ends_when_the_pointer_leaves_the_window() {
    let (mut rig, later) = held_rig();
    reorder_while_held(&mut rig, &later);
    // the host says the pointer left: no move event follows
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Left,
        (120.0, 300.0),
    )));
    rig.settle("the order follows", |desk| {
        desk.sidebar()
            .row(0)
            .is_some_and(|r| &*r.summary.key.id == "c")
    });
}

#[test]
fn the_hold_ends_when_the_window_loses_focus() {
    let (mut rig, later) = held_rig();
    reorder_while_held(&mut rig, &later);
    rig.send(Event::Focus(false));
    rig.settle("the order follows", |desk| {
        desk.sidebar()
            .row(0)
            .is_some_and(|r| &*r.summary.key.id == "c")
    });
}

#[test]
fn a_catalog_that_arrives_while_held_does_not_move_the_rows() {
    let catalog = Arc::new(Catalog::default());
    catalog
        .held
        .store(true, std::sync::atomic::Ordering::SeqCst);
    catalog
        .projects
        .lock()
        .expect("projects")
        .push(ev_protocol::WorkProject {
            archived: false,
            id: "p1".into(),
            name: "Atlas".into(),
            description: None,
        });
    let (mut rig, later) = rig_with(
        vec![listing(
            "alpha",
            vec![
                summary("alpha", "a", SessionStatus::Idle, SEPTEMBER),
                summary("alpha", "b", SessionStatus::Idle, JUNE),
                summary("alpha", "c", SessionStatus::Idle, JUNE - 1000),
            ],
        )],
        Some(Arc::clone(&catalog)),
    );
    pointer(&mut rig, 120.0, 300.0);
    // "c" starts running, which sorts it first, and the catalog comes in:
    // both reach the hub before the window looks again
    let directory = rig.desk().hub().directory().generation();
    upsert(
        &later,
        summary("alpha", "c", SessionStatus::Running, SEPTEMBER + 1),
    );
    while rig.desk().hub().directory().generation() == directory {
        std::thread::yield_now();
    }
    catalog
        .held
        .store(false, std::sync::atomic::Ordering::SeqCst);
    while rig.desk().hub().projects().generation() == 0 {
        std::thread::yield_now();
    }
    rig.settle("the catalog reached the menu, c shows Working", |desk| {
        let side = desk.sidebar();
        let working = (0..side.len())
            .filter_map(|at| side.row(at))
            .any(|r| &*r.summary.key.id == "c" && r.mark() == Mark::Working);
        working && desk.project_choices().len() == 2
    });
    assert_eq!(order(&mut rig), ["a", "b", "c"], "the order held");
    // the pointer leaves: the order is the directory's
    pointer(&mut rig, 900.0, 300.0);
    rig.settle("the order follows", |desk| {
        desk.sidebar()
            .row(0)
            .is_some_and(|r| &*r.summary.key.id == "c")
    });
}

#[test]
fn pane_origins_sidebar_open_uses_the_captured_pane_and_rejects_a_closed_origin() {
    for stale in [0, 1, 2] {
        let (mut rig, _later) = rig(vec![listing(
            "alpha",
            vec![
                summary("alpha", "new", SessionStatus::Idle, SEPTEMBER),
                summary("alpha", "a", SessionStatus::Idle, JUNE),
                summary("alpha", "b", SessionStatus::Idle, JUNE - 1000),
            ],
        )]);
        let a = SessionKey::new("alpha", "a");
        let b = SessionKey::new("alpha", "b");
        let new = SessionKey::new("alpha", "new");
        rig.desk().open_session(&a);
        let origin = rig.desk().panes().command();
        rig.desk().open_session_beside(origin, &b);
        rig.nudge();
        rig.desk().open_session(&a);
        rig.nudge();
        let y = common::side_rows::row_line_y(&rig, 0, 0);
        right_click(&mut rig, 120.0, y);
        assert!(rig.center_of("Open").is_some());
        rig.key(
            Key::char(']'),
            Modifiers::ALT | Modifiers::META,
            code::RIGHT_BRACKET,
        );
        assert_eq!(rig.desk().active_key(), Some(&b));
        if stale == 1 {
            let at = rig.desk().tabs().find(&a).unwrap();
            rig.desk().close_tab(at);
            rig.nudge();
        } else if stale == 2 {
            rig.desk().open_session(&a);
            rig.desk()
                .open_session(&SessionKey::new("alpha", "replacement"));
            rig.desk().open_session(&b);
            rig.nudge();
        }
        rig.click_label("Open");
        let desk = rig.desk();
        if stale != 0 {
            assert!(desk.tabs().find(&new).is_none());
            assert_eq!(desk.active_key(), Some(&b));
        } else {
            let serial = desk
                .tabs()
                .get(desk.tabs().find(&new).unwrap())
                .unwrap()
                .serial;
            assert_eq!(
                desk.panes()
                    .placement(ev_desk::panes::Resource::Session(serial)),
                Some(origin)
            );
            assert_eq!(desk.active_key(), Some(&new));
        }
    }
}
