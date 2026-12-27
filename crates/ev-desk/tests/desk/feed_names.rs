//! Agent names are a sparse dependency of the shown feed, not a reason to
//! revisit its entire transcript on a directory update.

use std::{fmt::Write as _, sync::Arc};

use common::listed::{Listed, summary};
use common::screen::painted;
use common::{Rig, calm, journal};
use ev_desk::app::Setup;
use ev_desk::feed::view::agent_name_work_here;
use ev_live::{DirectoryUpdate, Firehose, Params, RowBody, SessionKey, SessionSnap};
use serde_json::json;

use crate::common;

const FIXTURE: &str = "0123456789abcdef0123456789abcdef";

fn done(desk: &mut ev_desk::app::Desk) -> bool {
    desk.feed().is_some_and(|feed| {
        !feed.stale()
            && !feed.catching()
            && feed.view().layout().is_some_and(|layout| {
                !layout.rows_in_view.is_empty() && !layout.needs_frame && layout.placeholders == 0
            })
    })
}

fn open(source: &Arc<Listed>, id: &str) -> Rig {
    let mut setup = Setup::new(Arc::clone(source) as Arc<dyn ev_live::Source>);
    setup.open = vec![SessionKey::new("alpha", id)];
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("the history is drawn", done);
    rig
}

fn publish(rig: &mut Rig, source: &Listed, rows: Vec<ev_live::Summary>, id: &str, title: &str) {
    let directory = rig.desk().hub().directory();
    let key = SessionKey::new("alpha", id);
    source.later.lock().unwrap().push(DirectoryUpdate::Listing {
        machine: "alpha".into(),
        sessions: rows,
    });
    rig.settle("the directory update arrived", |_| {
        directory
            .load()
            .session(&key)
            .is_some_and(|r| r.title.as_ref() == title)
    });
    rig.nudge();
}

fn work_since(before: [u64; 3]) -> [u64; 3] {
    let now = agent_name_work_here();
    std::array::from_fn(|i| now[i] - before[i])
}

fn unrelated_update(turns: usize) -> usize {
    let expected_seq = 1 + 5 * turns as u64;
    let answer = "One paragraph of a long answer.".to_owned();
    let answer = std::iter::repeat_n(answer.as_str(), 30)
        .collect::<Vec<_>>()
        .join("\n\n");
    let turns = vec![("Question", answer.as_str()); turns];
    let source = Arc::new(Listed::new(
        vec![summary(FIXTURE, None, 2), summary("unrelated", None, 1)],
        &journal(&turns),
    ));
    let mut rig = open(&source, FIXTURE);
    rig.settle("the complete replay is drawn", |desk| {
        done(desk) && desk.feed().unwrap().snapshot().seq == expected_seq
    });
    let rows = rig.desk().feed().unwrap().snapshot().rows.len();
    assert!(rig.desk().feed().unwrap().agent_names_identity().is_none());
    let before = agent_name_work_here();
    let mut other = summary("unrelated", None, 3);
    other.title = "A different title".into();
    publish(
        &mut rig,
        &source,
        vec![summary(FIXTURE, None, 2), other],
        "unrelated",
        "A different title",
    );
    assert_eq!(work_since(before), [0, 0, 0]);
    assert!(rig.desk().feed().unwrap().agent_names_identity().is_none());
    eprintln!(
        "unrelated: rows={rows}, agent_name_work={:?}",
        work_since(before)
    );
    rows
}

#[test]
fn unrelated_directory_changes_do_no_agent_work_even_in_a_long_transcript() {
    let few = unrelated_update(100);
    let many = unrelated_update(1000);
    assert!(few > 3_000 && many > 9 * few);
}

#[test]
#[ignore = "large opt-in replay; deterministic work counts, not frame timing"]
fn unrelated_directory_changes_at_30k_and_300k_rows() {
    let few = unrelated_update(1000);
    let many = unrelated_update(10_000);
    assert!(few > 30_000 && many > 9 * few);
}

fn agent_rows(rig: &mut Rig) -> Vec<u64> {
    rig.desk()
        .feed()
        .unwrap()
        .snapshot()
        .rows
        .iter()
        .filter_map(|row| match &*row.body {
            RowBody::Tool(tool)
                if tool.agent_targets.as_ref().is_some_and(|targets| {
                    targets.entries.iter().any(|entry| entry.route.is_some())
                }) =>
            {
                Some(row.id.0)
            }
            _ => None,
        })
        .collect()
}

fn changed_child(child: &str, parent: &str, title: &str, updated: i64) -> Vec<ev_live::Summary> {
    let mut worker = summary(child, Some(parent), updated);
    worker.title = title.into();
    vec![
        summary("fixture", None, 2),
        worker,
        summary("unrelated", None, 1),
    ]
}

fn revisions(rig: &mut Rig, ids: &[u64]) -> Vec<u32> {
    let feed = rig.desk().feed().unwrap();
    ids.iter()
        .map(|id| feed.shown_row_revision(*id).unwrap())
        .collect()
}

fn publish_rows(rig: &mut Rig, edit: impl FnOnce(&mut SessionSnap)) {
    let slot = rig.desk().feed().unwrap().slot().clone();
    let before = slot.load();
    let mut next = (*before).clone();
    edit(&mut next);
    next.generation = before.generation + 1;
    next.prev_generation = before.generation;
    next.full = true;
    next.changes = Arc::from([]);
    let generation = next.generation;
    slot.publish(Arc::new(next));
    rig.nudge();
    rig.settle("the edited rows are shown", |desk| {
        done(desk) && desk.feed().unwrap().snapshot().generation == generation
    });
}

fn two_agent_rows_journal() -> (String, String) {
    let (mut journal, child) = crate::inline::parent("fixture", "alpha");
    let _ = write!(
        journal,
        "\n{}",
        json!({
            "seq":7, "time":"2026-11-01T12:00:00Z", "type":"message",
            "message":{"role":"assistant", "tool_calls":[
                {"id":"wait", "name":"subagent", "arguments":{"sessions":[child]}}
            ]}
        })
    );
    (journal, child)
}

#[test]
fn name_dependencies_follow_row_edits_and_replay_not_positions() {
    let (journal, child) = two_agent_rows_journal();
    let source = Arc::new(Listed::new(
        changed_child(&child, "fixture", "First worker", 3),
        &journal,
    ));
    let mut rig = open(&source, "fixture");
    let ids = agent_rows(&mut rig);
    assert_eq!(ids.len(), 2);
    for id in &ids {
        assert!(painted(&mut rig, *id).has("First worker"));
    }
    let first_revs = revisions(&mut rig, &ids);
    let identity = rig.desk().feed().unwrap().agent_names_identity();
    let before = agent_name_work_here();
    let mut listing = changed_child(&child, "fixture", "First worker", 3);
    listing[2].title = "Different unrelated name".into();
    publish(
        &mut rig,
        &source,
        listing,
        "unrelated",
        "Different unrelated name",
    );
    assert_eq!(work_since(before), [0, 0, 0]);
    assert_eq!(revisions(&mut rig, &ids), first_revs);
    assert_eq!(rig.desk().feed().unwrap().agent_names_identity(), identity);

    // Insert a row before the two dependencies, shifting their indexes.
    // The exact same row IDs must still be invalidated on rename.
    let old_rows = rig.desk().feed().unwrap().snapshot().rows.clone();
    let mut filler = old_rows
        .iter()
        .find(|r| !matches!(&*r.body, RowBody::Tool(_)))
        .unwrap()
        .clone();
    filler.id = ev_live::row::RowId(99_999);
    publish_rows(&mut rig, |next| {
        next.rows.splice(0..0, [filler.clone()]);
    });
    let before = agent_name_work_here();
    publish(
        &mut rig,
        &source,
        changed_child(&child, "fixture", "Second worker", 4),
        &child,
        "Second worker",
    );
    assert_eq!(work_since(before), [1, 2, 1]);
    for id in &ids {
        assert!(painted(&mut rig, *id).has("Second worker"));
    }

    // Remove one of the dependencies: only the still-present row should
    // be invalidated on the next actual title change.
    let removed = old_rows.iter().find(|r| r.id.0 == ids[0]).unwrap().clone();
    publish_rows(&mut rig, |next| {
        let at = next.rows.iter().position(|r| r.id == removed.id).unwrap();
        next.rows.splice(at..at + 1, std::iter::empty());
    });
    let before = agent_name_work_here();
    publish(
        &mut rig,
        &source,
        changed_child(&child, "fixture", "Third worker", 5),
        &child,
        "Third worker",
    );
    assert_eq!(work_since(before), [1, 1, 1]);
    assert!(painted(&mut rig, ids[1]).has("Third worker"));

    // A replay larger than the catch-up budget restores the first route.
    // Its new index was prepared with the worker's new row tree, not an
    // on-frame scan of the adopted transcript.
    let gate = rig.desk().feed().unwrap().catch_gate();
    let started = gate.started();
    publish_rows(&mut rig, |next| {
        next.rows.splice(
            0..0,
            (0..1100).map(|n| {
                let mut row = filler.clone();
                row.id = ev_live::row::RowId(100_000 + n);
                row
            }),
        );
        next.rows.splice(800..800, [removed]);
        next.reset_epoch += 1;
        next.rows_epoch = next.reset_epoch;
    });
    assert!(gate.started() > started);
    let before = agent_name_work_here();
    publish(
        &mut rig,
        &source,
        changed_child(&child, "different-owner", "Wrong owner", 6),
        &child,
        "Wrong owner",
    );
    assert_eq!(work_since(before), [1, 2, 1]);
    for id in &ids {
        let row = painted(&mut rig, *id);
        assert!(!row.has("Third worker") && !row.has("Wrong owner"));
        assert!(row.has(&child[..8]));
    }
}

#[test]
fn hidden_child_reset_and_reopen_do_not_reuse_its_old_name_authority() {
    use ev_live::{DirectoryRoute, Folder, Signal, Status};
    use std::time::Duration;

    let (journal, child) = crate::inline::parent(FIXTURE, "alpha");
    let mut listed = summary(&child, Some(FIXTURE), 3);
    listed.title = "Listed worker".into();
    let source = Arc::new(Listed::new(
        vec![summary(FIXTURE, None, 2), listed],
        &journal,
    ));
    let mut rig = open(&source, FIXTURE);
    let id = agent_rows(&mut rig)[0];
    assert!(painted(&mut rig, id).has("Listed worker"));

    let child_key = SessionKey::new("alpha", &child);
    let parent_key = SessionKey::new("alpha", FIXTURE);
    rig.desk().open_session(&child_key);
    rig.nudge();
    rig.settle("the child source is live", |desk| {
        desk.active_key() == Some(&child_key)
            && desk
                .feed()
                .is_some_and(|feed| feed.slot().load().status == Status::Live)
    });
    let slot = rig.desk().feed().unwrap().slot().clone();
    let (route, retire) = DirectoryRoute::staged();
    let route = Arc::new(route);
    let mut folder = Folder::for_session(&child_key, "".into());
    let event = json!({"seq":1,"time":"2026-11-01T12:00:00Z","type":"session","session":{
        "id": child, "incarnation":"child-life", "cwd":"/w",
        "title":"Loaded worker", "parent":{"session":FIXTURE,"call":"call","machine":"alpha"}
    }});
    folder.apply([
        Signal::Connected,
        Signal::FollowOrigin(Arc::clone(&route)),
        Signal::Lineage("fixture".into()),
        Signal::Event(Box::new(serde_json::from_value(event).unwrap())),
        Signal::Event(Box::new(
            serde_json::from_value(json!({
                "seq":0, "time":"2026-11-01T12:00:00Z", "type":"live",
                "live":{"status":{"activity":""},"controller":"","text":""}
            }))
            .unwrap(),
        )),
    ]);
    let mut next = folder.snapshot(Duration::ZERO);
    // The data-plane snapshot's title may be derived separately from the
    // session record; this held-slot fixture publishes the resolved title.
    next.title = "Loaded worker".into();
    assert_eq!(next.resolved_title(), Some("Loaded worker"));
    assert!(next.transcript_owner().is_some());
    assert_eq!(next.parent.as_deref(), Some(&parent_key));
    next.generation = slot.load().generation + 1;
    next.status = Status::Live;
    next.full = true;
    slot.publish(Arc::new(next));
    rig.nudge();
    rig.settle("the loaded child has authoritative facts", |desk| {
        desk.feed()
            .is_some_and(|feed| feed.facts().resolved_title() == Some("Loaded worker"))
    });
    rig.desk().open_session(&parent_key);
    rig.nudge();
    assert!(painted(&mut rig, id).has("Loaded worker"));

    // The hidden tab keeps its old rows, but the newer snapshot is a
    // reset in progress. Its carried title must cease overriding the
    // valid listing before the child tab is reopened.
    let mut reset = (*slot.load()).clone();
    reset.reset_epoch += 1;
    reset.generation += 1;
    reset.status = Status::Replaying;
    slot.publish(Arc::new(reset));
    rig.nudge();
    assert!(painted(&mut rig, id).has("Listed worker"));

    // The reset finishes on the same live route with the actual parent
    // and a new title. The still-hidden tab can supply the fresh title.
    let mut replacement = (*slot.load()).clone();
    replacement.rows_epoch = replacement.reset_epoch;
    replacement.generation += 1;
    replacement.status = Status::Live;
    replacement.title = "New loaded worker".into();
    slot.publish(Arc::new(replacement));
    rig.nudge();
    assert!(painted(&mut rig, id).has("New loaded worker"));

    rig.desk().open_session(&child_key);
    rig.nudge();
    rig.desk().open_session(&parent_key);
    rig.nudge();
    assert!(painted(&mut rig, id).has("New loaded worker"));

    // Retiring the connection invalidates the loaded evidence even
    // before another snapshot reaches the hidden tab.
    retire();
    rig.nudge();
    assert!(painted(&mut rig, id).has("Listed worker"));
}

#[test]
#[ignore = "synthetic release route scaling experiment"]
fn route_scale() {
    use ev_live::{Directory, SummaryChange};
    for (unique, refs) in [(1, 1), (100, 100), (1000, 1000), (10000, 10000), (1, 10000)] {
        let mut log = String::new();
        let mut seq = 0;
        let mut emit = |ty: &str, payload: serde_json::Value| {
            seq += 1;
            writeln!(log,"{}",json!({"seq":seq,"time":"2026-11-01T12:00:00Z","type":ty,ty.replace('.',"_"):payload})).unwrap();
        };
        emit(
            "session",
            json!({"id":FIXTURE,"cwd":"/w","incarnation":FIXTURE}),
        );
        let mut rows = vec![summary(FIXTURE, None, 2), summary("other", None, 1)];
        for i in 0..refs {
            let call = format!("c{i}");
            let turn = format!("t{i}");
            let child = ev_protocol::child_id(FIXTURE, &format!("c{}", i % unique));
            emit("turn.start", json!({"id":turn}));
            let args = if i < unique {
                json!({"task":"work"})
            } else {
                json!({"sessions":[child]})
            };
            emit(
                "message",
                json!({"role":"assistant","tool_calls":[{"id":call,"name":"subagent","arguments":args}]}),
            );
            if i < unique {
                emit(
                    "delegation",
                    json!({"action":"start","child":child,"call":call,"task":"work","machine":"alpha","permissions":"ask","status":"starting"}),
                );
                rows.push(summary(&child, Some(FIXTURE), 3));
            }
            emit(
                "message",
                json!({"role":"tool","tool_call_id":call,"text":"handle"}),
            );
            emit("turn.end", json!({"id":turn,"status":"done"}));
        }
        let src = Arc::new(Listed::new(rows.clone(), &log));
        let mut rig = open(&src, FIXTURE);
        rig.settle("whole tool history", |desk| {
            done(desk) && desk.feed().unwrap().snapshot().seq == seq
        });
        assert_eq!(agent_rows(&mut rig).len(), refs);
        let dir = rig.desk().hub().directory();
        let mut publisher = Directory::new();
        publisher.relist(&"alpha".into(), &rows);
        dir.publish(publisher.snapshot());
        rig.nudge();
        for i in 0..110 {
            rows[1].activity = format!("busy {i}").into();
            publisher.apply(&[SummaryChange::Upsert(rows[1].clone())]);
            dir.publish(publisher.snapshot());
            let before = agent_name_work_here();
            let (frames, s) = ev_gauge::measure(|| rig.nudge());
            let w = work_since(before);
            eprintln!(
                "ROUTE {unique} {refs} {i} {frames} {} {} {} {} {} {} {}",
                s.nanos, s.instructions, s.allocs, s.alloc_bytes, w[0], w[1], w[2]
            );
            assert_eq!((w[1], w[2]), (0, 0));
        }
        for mode in ["title", "parent", "restore", "remove"] {
            let change = match mode {
                "parent" => {
                    rows[2].parent = None;
                    SummaryChange::Upsert(rows[2].clone())
                }
                "restore" => {
                    rows[2].parent = Some(SessionKey::new("alpha", FIXTURE));
                    SummaryChange::Upsert(rows[2].clone())
                }
                "remove" => SummaryChange::Remove(rows[2].key.clone()),
                _ => {
                    rows[2].title = "renamed".into();
                    SummaryChange::Upsert(rows[2].clone())
                }
            };
            publisher.apply(&[change]);
            dir.publish(publisher.snapshot());
            let before = agent_name_work_here();
            let (_, s) = ev_gauge::measure(|| rig.nudge());
            let w = work_since(before);
            eprintln!(
                "AUTH {unique} {refs} {mode} {} {} {w:?}",
                s.nanos, s.instructions
            );
            assert_eq!(w[1], (refs / unique) as u64);
            assert_eq!(w[2], 1);
        }
    }
}

#[test]
fn activity_change_preserves_resolved_names_without_rechecking_routes() {
    let (journal, child) = two_agent_rows_journal();
    let listing = changed_child(&child, "fixture", "First worker", 3);
    let mut updated = listing[1].clone();
    let source = Arc::new(Listed::new(listing, &journal));
    let mut rig = open(&source, "fixture");
    let id = agent_rows(&mut rig)[0];
    assert!(painted(&mut rig, id).has("First worker"));
    let identity = rig.desk().feed().unwrap().agent_names_identity();
    let before = agent_name_work_here();
    updated.activity = "busy".into();
    let key = updated.key.clone();
    source
        .later
        .lock()
        .unwrap()
        .push(DirectoryUpdate::Changes(vec![
            ev_live::SummaryChange::Upsert(updated),
        ]));
    let directory = rig.desk().hub().directory();
    rig.settle("activity changed", |_| {
        directory
            .load()
            .session(&key)
            .is_some_and(|s| s.activity.as_ref() == "busy")
    });
    rig.nudge();
    assert_eq!(work_since(before), [0, 0, 0]);
    assert_eq!(rig.desk().feed().unwrap().agent_names_identity(), identity);
}
