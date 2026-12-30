//! The sidebar's marks, order and keyboard (`docs/desk.md`,
//! "Sidebar"), over a source that lists a few sessions by hand.

use crate::common;

use std::sync::{Arc, Mutex};

use common::{Rig, calm, listed::sidebar_ids as ids};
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
        incarnation: None,
        key: SessionKey::new(machine, id),
        title: format!("title of {id}").into(),
        status,
        updated_ms,
        parent: None,
        depth: 0,
        cwd: "".into(),
        activity: "".into(),
        last_turn: Some(ev_live::LastTurn {
            time_ms: updated_ms,
            end: ev_live::TurnEnd::Done,
            error: None,
        }),
        extra: None,
    }
}

/// A source whose directory is what the test says, and can change.
struct Roster {
    first: Vec<DirectoryUpdate>,
    later: Arc<Mutex<Vec<DirectoryUpdate>>>,
}

impl Source for Roster {
    fn watch(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<DirectoryUpdate>,
    ) -> ev_live::BoxFuture<'static, ()> {
        common::listed::watch_updates(self.first.clone(), Arc::clone(&self.later), cancel, out)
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
    let later = Arc::new(Mutex::new(Vec::new()));
    let source = Roster {
        first,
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
fn next_needing_you_skips_an_approval_on_a_lost_machine() {
    let (mut rig, later) = rig(vec![
        listing(
            "alpha",
            vec![summary("alpha", "question", SessionStatus::Question, JUNE)],
        ),
        listing(
            "beta",
            vec![summary("beta", "approval", SessionStatus::Question, JUNE)],
        ),
    ]);
    later.lock().expect("later").push(DirectoryUpdate::Machine {
        machine: "beta".into(),
        status: MachineStatus::Lost("unreachable".into()),
    });
    rig.settle("the approval's machine is lost", |desk| {
        let sidebar = desk.sidebar();
        (0..sidebar.len()).any(|at| {
            sidebar
                .row(at)
                .is_some_and(|r| r.offline && r.mark() == Mark::Question)
        })
    });
    rig.cmd('j', ev_host::code::J);
    assert_eq!(
        rig.desk().active_key(),
        Some(&SessionKey::new("alpha", "question"))
    );
}

#[test]
fn a_change_after_the_turn_was_read_is_no_new_result() {
    let read = summary("alpha", "read", SessionStatus::Idle, JUNE);
    let (mut rig, later) = rig(vec![listing("alpha", vec![read.clone()])]);
    let y = common::side_rows::row_y(&rig, 0);
    rig.right_click(120.0, y);
    rig.click_label("Mark as Read");
    assert_eq!(mark_of(&mut rig, "read"), Mark::Quiet);
    // the server labels it, an hour later
    let labelled = Summary {
        updated_ms: JUNE + 3_600_000,
        ..read
    };
    let changed = listing("alpha", vec![labelled]);
    later.lock().expect("later").push(changed);
    rig.settle("the change is listed", |desk| {
        let row = desk.sidebar().row(0);
        row.is_some_and(|row| row.summary.updated_ms > JUNE)
    });
    assert_eq!(mark_of(&mut rig, "read"), Mark::Quiet);
}

#[test]
fn a_finished_turn_is_a_new_result_until_the_reader_opens_the_session() {
    let (mut rig, _later) = rig(vec![listing(
        "alpha",
        vec![
            summary("alpha", "idle", SessionStatus::Idle, JUNE),
            summary("alpha", "old", SessionStatus::Idle, 1_700_000_000_000),
            summary("alpha", "run", SessionStatus::Running, SEPTEMBER),
            summary("alpha", "ask", SessionStatus::Question, SEPTEMBER),
        ],
    )]);
    assert_eq!(mark_of(&mut rig, "idle"), Mark::NewResult);
    assert_eq!(
        mark_of(&mut rig, "old"),
        Mark::Quiet,
        "before the record began"
    );
    assert_eq!(mark_of(&mut rig, "run"), Mark::Working);
    assert_eq!(mark_of(&mut rig, "ask"), Mark::Question);
    // opening the session is looking at it
    let key = SessionKey::new("alpha", "idle");
    rig.desk().open_session(&key);
    rig.nudge();
    assert_eq!(mark_of(&mut rig, "idle"), Mark::Quiet);
}

#[test]
fn a_subagents_result_is_never_new() {
    // the parent was last changed before the record began
    let parent = summary("alpha", "parent", SessionStatus::Idle, 1_700_000_000_000);
    let (mut rig, _later) = rig(vec![listing(
        "alpha",
        vec![parent, child_of("parent", "child", JUNE)],
    )]);
    assert_eq!(mark_of(&mut rig, "parent"), Mark::Quiet);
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
fn a_pointer_left_on_new_session_does_not_hide_the_session_it_started() {
    let (mut rig, later) = rig(vec![listing(
        "alpha",
        vec![summary("alpha", "a", SessionStatus::Idle, JUNE)],
    )]);
    rig.click_label("New session");
    later
        .lock()
        .expect("later")
        .push(DirectoryUpdate::Changes(vec![
            ev_live::SummaryChange::Upsert(summary(
                "alpha",
                "new",
                SessionStatus::Running,
                SEPTEMBER,
            )),
        ]));
    rig.settle("the new session is listed", |desk| {
        desk.sidebar()
            .row(0)
            .is_some_and(|r| &*r.summary.key.id == "new")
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
fn the_keyboard_stays_on_its_session_when_the_rows_reorder() {
    let (mut rig, later) = rig(vec![listing(
        "alpha",
        vec![
            summary("alpha", "a", SessionStatus::Idle, SEPTEMBER),
            summary("alpha", "b", SessionStatus::Idle, JUNE),
            summary("alpha", "c", SessionStatus::Idle, JUNE - 1000),
        ],
    )]);
    rig.desk().sidebar().focus();
    rig.nudge();
    rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
    // the order is held only while the window has the keyboard
    rig.send(Event::Focus(false));
    let running = summary("alpha", "c", SessionStatus::Running, SEPTEMBER + 1);
    later
        .lock()
        .expect("later")
        .push(DirectoryUpdate::Changes(vec![
            ev_live::SummaryChange::Upsert(running),
        ]));
    rig.settle("c is first", |desk| {
        let row = desk.sidebar().row(0);
        row.is_some_and(|row| &*row.summary.key.id == "c")
    });
    rig.send(Event::Focus(true));
    rig.nudge();
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    assert_eq!(
        rig.desk().active_key(),
        Some(&SessionKey::new("alpha", "b"))
    );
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

#[test]
fn a_restarted_window_shows_its_session_and_not_a_home_that_waits_for_the_old_world() {
    let (first, key) = ev_desk::staged::messages();
    let mut setup = Setup::new(Arc::new(first));
    setup.open = vec![key];
    let idle = || {
        Arc::new(Firehose::new(Params {
            sessions: 1,
            ..calm()
        }))
    };
    let mut rig = Rig::with_setup(setup, idle());
    rig.settle("the first world lists its sessions", |desk| {
        !desk.sidebar().snapshot().rows.is_empty()
    });
    rig.desk().stage_home(Vec::new(), "start this");
    rig.desk().stage_home_prep(None);
    let (next, key) = ev_desk::staged::messages();
    rig.desk().restart(Arc::new(next), idle(), &[key]);
    assert_eq!(rig.desk().start_page(), None);
    rig.settle("the new world draws its session", |desk| {
        desk.feed()
            .and_then(|feed| feed.view().layout().map(|l| !l.rows_in_view.is_empty()))
            .unwrap_or(false)
    });
}

fn child_of(parent: &str, id: &str, updated_ms: i64) -> Summary {
    let mut child = summary("alpha", id, SessionStatus::Idle, updated_ms);
    child.parent = Some(SessionKey::new("alpha", parent));
    child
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
    assert_eq!(ids(&mut rig), ["open"]);
    // the full list still holds all four: only the shown rows are filtered
    assert_eq!(rig.desk().sidebar().snapshot().rows.len(), 4);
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

/// The list's accessible label with the keyboard on its first row.
fn cursor_label(rig: &mut Rig) -> String {
    rig.desk().sidebar().focus();
    rig.nudge();
    rig.script
        .handler()
        .geometry()
        .iter()
        .find(|node| node.role() == ev_ui::Role::List && node.rect().x < 1.0)
        .expect("the sidebar's list")
        .label()
        .to_owned()
}

/// What the row at `index` painted: each text with where it starts and ends.
fn spans(rig: &mut Rig, index: usize) -> Vec<(String, f32, f32)> {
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
        .map(|t| {
            let word = t
                .shaped
                .glyphs()
                .iter()
                .filter_map(|g| char::from_u32(g.glyph))
                .collect();
            (word, t.origin.x, t.origin.x + t.shaped.width())
        })
        .collect()
}

#[test]
fn a_narrow_sidebar_drops_the_machines_name_and_keeps_the_state_word() {
    let title = "A title far longer than any sidebar can hold on its one line";
    let mut ask = summary("beta", "b1", SessionStatus::Question, SEPTEMBER);
    ask.title = title.into();
    let mut here = summary("local", "a1", SessionStatus::Running, SEPTEMBER);
    here.title = title.into();
    let (mut rig, _) = rig(vec![
        listing("beta", vec![ask]),
        listing("local", vec![here]),
    ]);
    let words = |rig: &mut Rig, at| {
        spans(rig, at)
            .into_iter()
            .map(|(word, _, _)| word)
            .collect::<Vec<_>>()
    };
    rig.desk().set_sidebar_width(360.0);
    rig.nudge();
    assert_eq!(words(&mut rig, 0)[..2], ["Question", "beta"]);
    // the reader's own machine goes unnamed
    assert_eq!(words(&mut rig, 1).len(), 2, "{:?}", words(&mut rig, 1));
    rig.desk().set_sidebar_width(200.0);
    rig.nudge();
    let row = spans(&mut rig, 0);
    assert_eq!(row.len(), 2, "no machine name: {row:?}");
    let (word, title) = (&row[0], &row[1]);
    assert_eq!(word.0, "Question");
    assert!((word.2 - (200.0 - 16.0)).abs() < 0.6, "{row:?}");
    assert!(
        (title.1 - 16.0).abs() < 0.6 && title.2 <= word.1 - 7.0,
        "{row:?}"
    );
    assert!(
        title.0.ends_with('\u{2026}') && title.2 - title.1 >= 80.0,
        "{row:?}"
    );
    assert!(
        cursor_label(&mut rig).contains(", Question, beta, "),
        "the facts stay said"
    );
}

#[test]
fn a_failure_below_is_said_and_never_painted() {
    let parent = summary("alpha", "p", SessionStatus::Idle, 0);
    let (mut rig, _) = rig(vec![listing(
        "alpha",
        vec![parent, failed_child("p", "bad")],
    )]);
    let painted = sidebar_ink(&mut rig, 0);
    assert!(
        painted.iter().all(|(text, _)| !text.contains("fail")),
        "{painted:?}"
    );
    assert_eq!(mark_of(&mut rig, "p"), Mark::Quiet);
    assert!(cursor_label(&mut rig).starts_with("title of p, 1 child failed, alpha, "));
}

#[test]
fn a_failed_parent_with_a_waiting_child_says_both_and_shows_the_approval() {
    let mut parent = failed_child("unused", "p");
    parent.parent = None;
    let mut ask = child_of("p", "ask", SEPTEMBER - 1);
    ask.status = SessionStatus::Question;
    let (mut rig, _) = rig(vec![listing("alpha", vec![parent, ask])]);
    let ink = sidebar_ink(&mut rig, 0);
    assert!(
        ink.contains(&("Question".into(), Some(ev_desk::theme::role::BLUE))),
        "{ink:?}"
    );
    assert!(ink.iter().all(|(text, _)| text != "Failed"), "{ink:?}");
    assert!(cursor_label(&mut rig).starts_with("title of p, Question, Failed, alpha, "),);
}

#[test]
fn a_retry_below_changes_the_parents_revision_without_changing_its_id() {
    use ev_ui::surface::Row;
    let parent = summary("alpha", "p", SessionStatus::Idle, SEPTEMBER);
    let mut ask = child_of("p", "ask", SEPTEMBER - 1);
    ask.status = SessionStatus::Question;
    let mut failed = failed_child("p", "bad");
    let other = summary("alpha", "other", SessionStatus::Idle, SEPTEMBER - 20);
    let (mut rig, later) = rig(vec![listing(
        "alpha",
        vec![parent, ask, failed.clone(), other],
    )]);
    // keep both pointer and keyboard in the list while the update arrives
    pointer(&mut rig, 100.0, 300.0);
    let before = rig.desk().sidebar().row(0).expect("parent");
    assert_eq!(before.descendants.failed, 1);
    assert_eq!(before.mark(), Mark::Question);
    failed.last_turn.as_mut().expect("turn").end = ev_live::TurnEnd::Done;
    failed.updated_ms += 1;
    let generation = rig.desk().sidebar().snapshot().generation;
    upsert(&later, failed);
    upsert(
        &later,
        summary("alpha", "other", SessionStatus::Question, SEPTEMBER + 1),
    );
    rig.settle("retry published with order still held", |desk| {
        let published = desk.hub().directory().load().generation;
        published > generation && desk.held_directory_seen() >= desk.hub().directory().generation()
    });
    assert_eq!(order(&mut rig), ["p", "other"]);
    assert_eq!(rig.desk().sidebar().snapshot().generation, generation);
    let after = rig.desk().sidebar().row(0).expect("parent");
    assert_eq!(after.id(), before.id());
    assert_eq!(after.descendants.count, before.descendants.count);
    assert_eq!(after.descendants.strongest, before.descendants.strongest);
    assert_eq!(after.descendants.failed, 0);
    assert_eq!(after.mark(), Mark::Question);
    assert_ne!(after.rev(), before.rev());
    let painted = sidebar_ink(&mut rig, 0);
    assert!(
        painted.iter().any(|(text, _)| text == "Question"),
        "{painted:?}"
    );
}

#[test]
fn scrolling_a_held_sidebar_refreshes_what_is_below_without_a_publication() {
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
    let far = rig.desk().sidebar().len() - 1;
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
    assert_eq!(rig.desk().sidebar().row(far).unwrap().descendants.failed, 1);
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
                .is_some_and(|row| row.descendants.failed == 0)
                && desk.sidebar().row(0).unwrap().descendants.failed == 0
        },
    );
    assert_eq!(rig.desk().sidebar().snapshot().generation, held);
    assert_eq!(rig.desk().sidebar().row(far).unwrap().descendants.failed, 1);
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
        desk.sidebar().row(far).unwrap().descendants.failed == 0
            && desk
                .sidebar()
                .view()
                .layout()
                .is_some_and(|layout| layout.rows_in_view.contains(&far))
    });
    assert_eq!(rig.desk().hub().directory().generation(), published);
    assert_eq!(rig.desk().sidebar().snapshot().generation, held);
    assert_eq!(rig.desk().sidebar().row(far).unwrap().descendants.failed, 0);
}

#[test]
fn the_label_menu_matches_the_exact_key_and_value() {
    let labeled = |id, pair| {
        let mut row = summary("alpha", id, SessionStatus::Idle, SEPTEMBER);
        let label = ev_protocol::session_labels::Label::parse(pair).unwrap();
        row.extra = Some(Arc::new(ev_live::Extra {
            organization_labels: Some(Arc::from([label])),
            ..ev_live::Extra::default()
        }));
        row
    };
    let (mut rig, _) = rig(vec![listing(
        "alpha",
        vec![
            labeled("a", "team=core"),
            labeled("b", "team=Core"),
            labeled("c", "area=core"),
        ],
    )]);
    rig.click_label("Filter sessions");
    rig.click_control("team=core");
    rig.settle("only the chosen pair remains", |desk| {
        desk.sidebar().len() == 1
    });
    assert_eq!(ids(&mut rig), ["a"]);
    assert!(rig.center_of("team=core").is_some());
    rig.click_label("Filter sessions");
    rig.click_control("Any label");
    rig.settle("all sessions are visible", |desk| desk.sidebar().len() == 3);
}

#[test]
fn the_search_box_filters_in_the_hub_and_finds_a_parent_by_its_childs_title() {
    let (mut rig, _later) = rig(vec![listing(
        "alpha",
        vec![
            summary("alpha", "a", SessionStatus::Idle, SEPTEMBER),
            summary("alpha", "b", SessionStatus::Idle, SEPTEMBER - 1),
            child_of("a", "c", SEPTEMBER - 2),
        ],
    )]);
    assert_eq!(ids(&mut rig), ["a", "b"]);
    // "title of c" is the title of the child: its parent keeps the row
    rig.click_label("Search sessions");
    rig.type_text("of c");
    rig.settle("the hub filtered", |desk| desk.sidebar().len() == 1);
    assert_eq!(ids(&mut rig), ["a"]);
}

#[test]
fn next_needing_keeps_hidden_questions_in_its_cycle() {
    let (mut rig, _) = rig(vec![listing(
        "alpha",
        vec![
            summary("alpha", "visible", SessionStatus::Running, SEPTEMBER),
            summary("alpha", "first-question", SessionStatus::Question, NOW),
            summary("alpha", "question", SessionStatus::Question, SEPTEMBER),
        ],
    )]);
    rig.click_label("Search sessions");
    rig.type_text("visible");
    rig.settle("search leaves only the working session", |desk| {
        desk.sidebar().len() == 1
    });
    assert_eq!(ids(&mut rig), ["visible"]);
    rig.cmd('j', code::J);
    assert_eq!(
        rig.desk().active_key(),
        Some(&SessionKey::new("alpha", "first-question"))
    );
    rig.settle("the selected session revealed", |desk| {
        desk.sidebar().snapshot().filter.query.is_empty()
    });
    // Hide the active first-question again: the next key must advance from it,
    // not start the cycle over merely because its row is hidden.
    rig.click_label("Search sessions");
    rig.type_text("visible");
    rig.settle("active row hidden again", |desk| desk.sidebar().len() == 1);
    rig.cmd('j', code::J);
    assert_eq!(
        rig.desk().active_key(),
        Some(&SessionKey::new("alpha", "question"))
    );
    rig.cmd('j', code::J);
    assert_eq!(
        rig.desk().active_key(),
        Some(&SessionKey::new("alpha", "first-question"))
    );
    rig.settle("revealed by clearing the excluding search", |desk| {
        desk.sidebar().snapshot().filter.query.is_empty()
    });
    assert!(ids(&mut rig).contains(&"first-question".to_owned()));
}

#[test]
fn next_needing_reveals_a_new_approval_while_sidebar_order_is_held() {
    let (mut rig, later) = rig(vec![listing(
        "alpha",
        vec![summary(
            "alpha",
            "visible",
            SessionStatus::Running,
            SEPTEMBER,
        )],
    )]);
    rig.click_label("Search sessions");
    rig.type_text("visible");
    rig.settle("search published", |desk| {
        desk.sidebar().snapshot().filter.query == "visible"
    });
    pointer(&mut rig, 120.0, 300.0);
    let held = rig.desk().sidebar().snapshot().generation;
    let key = SessionKey::new("alpha", "approval");
    upsert(
        &later,
        summary("alpha", "approval", SessionStatus::Question, NOW),
    );
    rig.settle("approval published while held", |desk| {
        desk.hub().directory().generation() > held
            && desk.held_directory_seen() >= desk.hub().directory().generation()
    });
    assert!(rig.desk().sidebar().snapshot().session(&key).is_none());
    rig.cmd('j', code::J);
    assert_eq!(rig.desk().active_key(), Some(&key));
    rig.settle("new approval revealed", |desk| {
        desk.sidebar().snapshot().filter.query.is_empty()
    });
    assert!(ids(&mut rig).contains(&"approval".to_owned()));
}

#[test]
fn next_needing_ignores_closed_branches_before_the_filter_is_published() {
    let question = summary("alpha", "question", SessionStatus::Question, JUNE);
    let (mut rig, _) = rig(vec![listing("alpha", vec![question.clone()])]);
    let mut closed_child = child_of("closed", "closed-child", NOW);
    closed_child.status = SessionStatus::Question;

    // Simulate the listing that the hub can publish before Desk's first
    // filter arrives. No UI frame or new filter request intervenes.
    let mut directory = ev_live::Directory::new();
    directory.relist(
        &"alpha".into(),
        &[
            question,
            summary("alpha", "closed", SessionStatus::Closed, NOW),
            closed_child,
        ],
    );
    let slot = rig.desk().hub().directory();
    slot.publish(directory.snapshot());
    let initial = slot.load();
    assert!(!initial.filter.hide_closed);
    assert!(
        initial
            .shown
            .iter()
            .any(|row| row.summary.key.id.as_ref() == "closed")
    );

    rig.cmd('j', code::J);
    assert_eq!(
        rig.desk().active_key(),
        Some(&SessionKey::new("alpha", "question"))
    );
}

#[test]
fn next_needing_hidden_parent_uses_descendant_attention_and_excludes_closed_branches() {
    let mut child = child_of("parent", "waiting-child", SEPTEMBER);
    child.status = SessionStatus::Question;
    let mut closed_child = child_of("closed", "closed-child", NOW);
    closed_child.status = SessionStatus::Question;
    let (mut rig, _) = rig(vec![listing(
        "alpha",
        vec![
            summary("alpha", "visible", SessionStatus::Running, SEPTEMBER),
            summary("alpha", "parent", SessionStatus::Running, NOW),
            child,
            summary("alpha", "question", SessionStatus::Question, SEPTEMBER),
            summary("alpha", "result", SessionStatus::Idle, SEPTEMBER),
            summary("alpha", "closed", SessionStatus::Closed, NOW),
            closed_child,
        ],
    )]);
    rig.click_label("Search sessions");
    rig.type_text("visible");
    rig.settle("the hub filtered", |desk| desk.sidebar().len() == 1);
    rig.cmd('j', code::J);
    assert_eq!(
        rig.desk().active_key(),
        Some(&SessionKey::new("alpha", "parent"))
    );
    rig.desk()
        .open_session(&SessionKey::new("alpha", "waiting-child"));
    rig.pump();
    assert_eq!(
        rig.desk().active_key(),
        Some(&SessionKey::new("alpha", "waiting-child"))
    );
    // The child belongs to the parent's row in the cycle. Hide both again.
    rig.click_label("Search sessions");
    rig.type_text("visible");
    rig.settle("the current tree is hidden", |desk| {
        desk.sidebar().len() == 1
    });
    for next in ["question", "result", "parent"] {
        rig.cmd('j', code::J);
        assert_eq!(
            rig.desk().active_key(),
            Some(&SessionKey::new("alpha", next))
        );
    }
    rig.settle("the parent is visible", |desk| {
        desk.sidebar().snapshot().filter.query.is_empty()
    });
    assert!(!ids(&mut rig).contains(&"closed".to_owned()));
}

/// A window over a source that lists nothing yet.
fn quiet() -> (Rig, Arc<Mutex<Vec<DirectoryUpdate>>>) {
    let later = Arc::new(Mutex::new(Vec::new()));
    let source = Roster {
        first: Vec::new(),
        later: Arc::clone(&later),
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
    // it says what is wrong, and after a mark, not where a title starts
    assert!(rig.center_of("Cannot reach ").is_some());
    let (x, ..) = rig.rect_of("Cannot reach ").expect("the words");
    assert!(x > ev_desk::theme::side::TEXT + 8.0, "{x}");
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
fn questions_are_blue() {
    use ev_desk::sidebar::mark_word;
    use ev_desk::theme::role;

    assert_eq!(mark_word(Mark::Question), Some(("Question", role::BLUE)));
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
    let y = common::side_rows::row_y(&rig, 0);
    rig.right_click(120.0, y);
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
    let y = common::side_rows::row_y(&rig, 0);
    rig.right_click(120.0, y);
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
    let y = common::side_rows::row_y(&rig, 0);
    rig.right_click(120.0, y);
    rig.click_label("Mark as Read");
    assert_eq!(mark_of(&mut rig, "mine"), Mark::Quiet);
    // and as unread brings it back
    let y = common::side_rows::row_y(&rig, 0);
    rig.right_click(120.0, y);
    assert!(rig.center_of("Mark as Read").is_none());
    rig.click_label("Mark as Unread");
    assert_eq!(mark_of(&mut rig, "mine"), Mark::NewResult);
    // a session with no directory dims that item; Open opens the session
    let y = common::side_rows::row_y(&rig, 1);
    rig.right_click(120.0, y);
    rig.click_label("Copy Session ID");
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("old"));
    let y = common::side_rows::row_y(&rig, 1);
    rig.right_click(120.0, y);
    rig.click_label("Open");
    assert_eq!(
        rig.desk().active_key(),
        Some(&SessionKey::new("alpha", "old"))
    );
    // Escape closes a menu without a pick
    let y = common::side_rows::row_y(&rig, 0);
    rig.right_click(120.0, y);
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
        let y = common::side_rows::row_y(&rig, 0);
        rig.right_click(120.0, y);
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
