//! Changes: a follow keeps its session's edits while watched and walks
//! only what each fold touched; the list groups the files of a session
//! and its subagents; a watch follows them, serves net diffs for the
//! revision it holds and never an older one, and reads the steps from
//! the follows.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ev_live::changes::{ListRow, Source as Origin, SourceEdits, build};
use ev_live::{
    Batch, BoxFuture, ChangesSnap, Config, DirectoryUpdate, Folder, Hub, NetAnswer, RowBody,
    SessionKey, Signal, Source, StepsAnswer, Wakes,
};
use ev_protocol::{DiffFacts, Event, FileChange, Hunk, child_id};
use serde_json::{Value, json};
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

fn raw(kind: &str, payload: Value) -> Event {
    let mut event = json!({"seq": 0, "time": "2026-11-01T12:00:00Z", "type": kind});
    event[kind.replace('.', "_")] = payload;
    serde_json::from_value(event).expect("event")
}

fn number(events: Vec<Event>, from: u64) -> Vec<Event> {
    events
        .into_iter()
        .zip(from..)
        .map(|(mut event, seq)| {
            event.seq = seq;
            event
        })
        .collect()
}

fn signals(events: &[Event]) -> Vec<Signal> {
    events
        .iter()
        .map(|e| Signal::Event(Box::new(e.clone())))
        .collect()
}

/// A call of `tool` on `path` and, when `ok` says, its result naming the
/// edit; a failed result names none that counts.
fn call(id: &str, tool: &str, path: &str, added: u64, ok: Option<bool>) -> Vec<Event> {
    let mut events = vec![raw(
        "message",
        json!({"role": "assistant", "tool_calls": [{"id": id, "name": tool,
            "arguments": {"path": path, "content": "x"}}]}),
    )];
    if let Some(ok) = ok {
        events.push(result(id, path, added, ok));
    }
    events
}

fn result(id: &str, path: &str, added: u64, ok: bool) -> Event {
    raw(
        "message",
        json!({"role": "tool", "tool_call_id": id, "text": "done", "failed": !ok,
            "facts": {"edit": {"path": path, "added": added, "removed": 1},
                      "diff": {"path": path, "hunks": [{"old_start": 1, "old_lines": 1,
                          "new_start": 1, "new_lines": 2, "lines": ["-a", "+b", "+c"]}]}}}),
    )
}

fn save(path: &str, added: u64) -> Event {
    raw(
        "file.edit",
        json!({"client": "person", "edit": {"path": path, "added": added, "removed": 0,
            "before_hash": "a".repeat(16), "after_hash": "b".repeat(16)}}),
    )
}

fn subagent(parent: &str, call: &str) -> Vec<Event> {
    vec![
        raw(
            "message",
            json!({"role": "assistant", "tool_calls": [{"id": call, "name": "subagent",
                "arguments": {"task": "tidy the docs"}}]}),
        ),
        raw(
            "delegation",
            json!({"action": "start", "child": child_id(parent, call), "call": call,
                "task": "work", "permissions": "ask", "status": "running"}),
        ),
        raw(
            "message",
            json!({"role": "tool", "tool_call_id": call, "text": "handle"}),
        ),
    ]
}

/// A session in `/w` that edits, fails an edit, saves by hand between
/// turns, starts a subagent, and gets a late result for an early call.
fn journal(parent: &str) -> Vec<Event> {
    let mut events = vec![
        raw("session", json!({"id": parent, "cwd": "/w"})),
        raw("turn.start", json!({"id": "t1"})),
        raw("message", json!({"role": "user", "text": "go"})),
    ];
    events.extend(call("a", "write_file", "/w/src/a.rs", 3, Some(true)));
    events.extend(call("b", "edit_file", "/w/src/b.rs", 4, Some(false)));
    events.extend(call("late", "edit_file", "/w/src/late.rs", 7, None));
    events.extend(call("c", "edit_file", "/w/src/a.rs", 2, Some(true)));
    events.push(result("late", "/w/src/late.rs", 7, true));
    events.push(raw("turn.end", json!({"id": "t1", "reason": "done"})));
    events.push(save("/w/README.md", 5));
    events.push(raw("turn.start", json!({"id": "t2"})));
    events.push(raw("message", json!({"role": "user", "text": "more"})));
    events.extend(subagent(parent, "sub"));
    events.extend(call("d", "write_file", "/tmp/report.md", 9, Some(true)));
    number(events, 1)
}

fn listed(edits: &ev_live::changes::Edits) -> Vec<(String, u64, bool)> {
    edits
        .list
        .iter()
        .map(|e| (e.path.to_string(), e.added, e.human))
        .collect()
}

#[test]
fn edits_follow_each_fold_and_equal_a_walk_from_scratch() {
    let all = journal("p");
    let mut folder = Folder::new(Arc::from("p"));
    folder.watch_edits(true);
    for at in 0..all.len() {
        folder.apply(signals(&all[at..=at]));
        let kept = folder.snapshot(Duration::ZERO).edits;
        let mut fresh = Folder::new(Arc::from("p"));
        fresh.apply(signals(&all[..=at]));
        fresh.watch_edits(true);
        let walked = fresh.snapshot(Duration::ZERO).edits;
        assert_eq!(listed(&kept), listed(&walked), "after event {at}");
        assert_eq!(kept.children, walked.children, "after event {at}");
    }
    let edits = folder.snapshot(Duration::ZERO).edits;
    assert_eq!(
        listed(&edits),
        [
            ("/w/src/a.rs".to_owned(), 3, false),
            ("/w/src/late.rs".to_owned(), 7, false),
            ("/w/src/a.rs".to_owned(), 2, false),
            ("/w/README.md".to_owned(), 5, true),
            ("/tmp/report.md".to_owned(), 9, false),
        ],
        "in the transcript's order; the failed edit is left out; the late \
         result counts at its call's place"
    );
    assert!(
        edits.list.iter().all(|e| e.row.is_some()),
        "each has its row"
    );
    assert_eq!(edits.children.len(), 1);
    assert_eq!(&*edits.children[0].task, "tidy the docs");
}

#[test]
fn edits_cost_nothing_unwatched_and_keep_their_revision_through_other_events() {
    let all = journal("p");
    let mut folder = Folder::new(Arc::from("p"));
    folder.apply(signals(&all));
    let snap = folder.snapshot(Duration::ZERO);
    assert!(!snap.edits.watched && snap.edits.list.is_empty());
    folder.watch_edits(true);
    let first = folder.snapshot(Duration::ZERO).edits;
    assert!(first.watched);
    // a message that edits nothing touches the open turn: the walk finds
    // the same edits, and the snapshot shares them
    let more = number(
        vec![raw(
            "message",
            json!({"role": "assistant", "text": "thinking"}),
        )],
        all.len() as u64 + 1,
    );
    folder.apply(signals(&more));
    let second = folder.snapshot(Duration::ZERO).edits;
    assert!(Arc::ptr_eq(&first, &second), "nothing changed");
    // an edit raises the revision
    let edit = number(
        call("e", "edit_file", "/w/src/e.rs", 1, Some(true)),
        all.len() as u64 + 2,
    );
    folder.apply(signals(&edit));
    let third = folder.snapshot(Duration::ZERO).edits;
    assert!(third.revision > second.revision);
    assert_eq!(third.list.len(), second.list.len() + 1);
    folder.watch_edits(false);
    assert!(!folder.snapshot(Duration::ZERO).edits.watched);
}

fn origin(machine: &str, id: &str, cwd: &str, label: &str, revision: u64) -> Origin {
    Origin {
        key: SessionKey::new(machine, id),
        label: label.into(),
        cwd: cwd.into(),
        call: None,
        revision,
    }
}

fn edits_of(events: &[Event]) -> Arc<ev_live::changes::Edits> {
    let mut folder = Folder::new(Arc::from("s"));
    folder.watch_edits(true);
    folder.apply(signals(events));
    folder.snapshot(Duration::ZERO).edits
}

#[test]
fn the_list_groups_by_machine_and_directory_and_reads_by_path() {
    let root = edits_of(&journal("p"));
    let child = edits_of(&number(
        [
            vec![
                raw("session", json!({"id": "k", "cwd": "/w"})),
                raw("turn.start", json!({"id": "t"})),
                raw("message", json!({"role": "user", "text": "go"})),
            ],
            call("x", "edit_file", "/w/src/a.rs", 10, Some(true)),
            call("y", "edit_file", "/w/docs/z.md", 1, Some(true)),
        ]
        .concat(),
        1,
    ));
    let elsewhere = edits_of(&number(
        [
            vec![
                raw("session", json!({"id": "o", "cwd": "/srv"})),
                raw("turn.start", json!({"id": "t"})),
                raw("message", json!({"role": "user", "text": "go"})),
            ],
            call("q", "write_file", "/srv/a.rs", 1, Some(true)),
        ]
        .concat(),
        1,
    ));
    let snap = build(
        vec![
            SourceEdits {
                source: origin("mac", "p", "/w", "this session", 3),
                edits: &root,
            },
            SourceEdits {
                source: origin("mac", "k", "/w", "tidy the docs", 5),
                edits: &child,
            },
            SourceEdits {
                source: origin("box", "o", "/srv", "elsewhere", 1),
                edits: &elsewhere,
            },
        ],
        true,
    );
    assert_eq!(snap.groups.len(), 2, "one per machine and directory");
    let shown: Vec<String> = snap
        .rows
        .iter()
        .map(|row| match *row {
            ListRow::Dir(f) => format!("# {}", snap.files[f as usize].dir()),
            ListRow::File(f) => snap.files[f as usize].name().to_owned(),
        })
        .collect();
    assert_eq!(
        shown,
        [
            "# ",
            "README.md",
            "# /tmp/",
            "report.md",
            "# docs/",
            "z.md",
            "# src/",
            "a.rs",
            "late.rs",
            "# ",
            "a.rs"
        ],
        "by group, then a header per directory and its files by name; a \
         file outside its session's directory has its whole directory"
    );
    assert_eq!(snap.machines, 2);
    let a = &snap.files[snap.find(0, "/w/src/a.rs").expect("a.rs")];
    assert_eq!((a.added, a.removed), (15, 3), "every step adds up");
    assert_eq!((a.dir(), a.name()), ("src/", "a.rs"));
    assert_eq!(snap.sources_of(a), [0, 1], "in the order they changed it");
    assert_eq!(snap.steps_of(a).len(), 3);
    let readme = &snap.files[snap.find(0, "/w/README.md").expect("readme")];
    assert!(readme.human);
    assert_eq!(readme.dir(), "");
    let total: (u64, u64) = snap
        .files
        .iter()
        .fold((0, 0), |(a, r), f| (a + f.added, r + f.removed));
    assert_eq!((snap.added, snap.removed), total);
    assert_eq!(snap.row_of(0), Some(1));
}

/// A source that serves journals and answers each changes request when
/// the test says: the requests come to the test over a channel.
struct Served {
    journals: std::collections::HashMap<String, Vec<Event>>,
    later: Arc<Mutex<Vec<Event>>>,
    appended: Arc<tokio::sync::Notify>,
    asked: Mutex<std::sync::mpsc::Sender<Asked>>,
    /// What the child's journal records later, and its wake.
    child_later: Arc<Mutex<Vec<Event>>>,
    child_appended: Arc<tokio::sync::Notify>,
}

type Asked = (
    String,
    tokio::sync::oneshot::Sender<Result<Vec<FileChange>, ev_live::RequestError>>,
);

fn live() -> Event {
    serde_json::from_value(json!({"time": "2026-11-01T12:00:00Z", "type": "live",
        "live": {"controller": "", "status": {"activity": ""}, "text": ""}}))
    .expect("live")
}

impl Source for Served {
    fn follow(
        &self,
        session: SessionKey,
        _after: u64,
        cancel: CancellationToken,
        out: Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        let events = self.journals.get(&*session.id).cloned().unwrap_or_default();
        let root = session.id.as_ref() == "p";
        let (later, appended) = if root {
            (Arc::clone(&self.later), Arc::clone(&self.appended))
        } else {
            (
                Arc::clone(&self.child_later),
                Arc::clone(&self.child_appended),
            )
        };
        Box::pin(async move {
            let mut all = vec![Signal::Connected];
            all.extend(signals(&events));
            all.push(Signal::Event(Box::new(live())));
            let _ = out.send(Batch::now(all)).await;
            loop {
                let more = std::mem::take(&mut *later.lock().expect("later"));
                if !more.is_empty() {
                    let _ = out.send(Batch::now(signals(&more))).await;
                    continue;
                }
                // `notify_one` keeps a permit when nobody waits yet
                tokio::select! {
                    () = cancel.cancelled() => return,
                    () = appended.notified() => {}
                }
            }
        })
    }

    fn changes(
        &self,
        session: SessionKey,
    ) -> BoxFuture<'static, Result<Vec<FileChange>, ev_live::RequestError>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = self
            .asked
            .lock()
            .expect("asked")
            .send((session.id.to_string(), tx));
        Box::pin(async move {
            rx.await
                .unwrap_or_else(|_| Err(ev_live::RequestError::new("nobody answered")))
        })
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        _out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }
}

/// Waits on the hub's wakes, not on the clock, until `done` holds.
struct Woken {
    wakes: Wakes,
    rx: std::sync::mpsc::Receiver<()>,
}

impl Woken {
    fn new() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        let wakes = Wakes::new(move || {
            let _ = tx.lock().expect("wake").send(());
        });
        Self { wakes, rx }
    }

    fn until(&self, what: &str, mut done: impl FnMut() -> bool) {
        loop {
            self.wakes.take();
            if done() {
                return;
            }
            self.rx
                .recv_timeout(Duration::from_secs(10))
                .unwrap_or_else(|_| panic!("never {what}"));
        }
    }
}

fn net_change(path: &str, line: &str, note: &str) -> FileChange {
    FileChange {
        path: path.into(),
        edits: 2,
        added: 1,
        removed: 1,
        net: Some(DiffFacts {
            path: path.into(),
            hunks: vec![Hunk {
                old_start: 1,
                old_lines: 1,
                new_start: 1,
                new_lines: 1,
                section: String::new(),
                lines: vec!["-old".into(), format!("+{line}")],
            }],
            more: 0,
        }),
        note: note.into(),
        ..FileChange::default()
    }
}

/// The text of the added line of a net diff's rows.
fn added_text(answer: &NetAnswer) -> String {
    let file = answer.file.as_ref().expect("a net diff");
    file.rows
        .iter()
        .find_map(|row| match &*row.body {
            RowBody::Diff(chunk) => chunk
                .lines
                .iter()
                .find(|l| l.kind == ev_live::row::DiffKind::Added)
                .map(|l| chunk.text[l.range.start as usize..l.range.end as usize].to_owned()),
            _ => None,
        })
        .unwrap_or_default()
}

fn revision_of(snap: &ChangesSnap, id: &str) -> u64 {
    snap.sources
        .iter()
        .find(|s| &*s.key.id == id)
        .map_or(0, |s| s.revision)
}

#[test]
#[allow(clippy::too_many_lines)] // one scenario: each step stands on the one before
fn a_watch_lists_the_children_and_serves_net_diffs_of_the_revision_it_holds() {
    let parent = "p";
    let child = child_id(parent, "sub");
    let mut journals = std::collections::HashMap::new();
    journals.insert(parent.to_owned(), journal(parent));
    journals.insert(
        child.clone(),
        number(
            [
                vec![
                    raw(
                        "session",
                        json!({"id": child, "cwd": "/w",
                        "parent": {"session": parent, "call": "sub"}}),
                    ),
                    raw("turn.start", json!({"id": "c1"})),
                    raw(
                        "message",
                        json!({"role": "user", "text": "the child's task"}),
                    ),
                ],
                call("k", "edit_file", "/w/docs/guide.md", 6, Some(true)),
            ]
            .concat(),
            1,
        ),
    );
    let (asked_tx, asked) = std::sync::mpsc::channel();
    let later = Arc::new(Mutex::new(Vec::new()));
    let appended = Arc::new(tokio::sync::Notify::new());
    let source = Served {
        journals,
        later: Arc::clone(&later),
        appended: Arc::clone(&appended),
        asked: Mutex::new(asked_tx),
        child_later: Arc::default(),
        child_appended: Arc::default(),
    };
    let woken = Woken::new();
    let hub = Hub::new(
        Arc::new(source),
        woken.wakes.clone(),
        Config {
            workers: 2,
            publish_interval: Duration::from_millis(2),
            ..Config::default()
        },
    );
    let key = SessionKey::new("m", parent);
    let watch = hub.watch_changes(&key);
    watch.slot().watch(true);
    woken.until("the child's file is listed", || {
        let snap = watch.slot().load();
        snap.ready && snap.files.iter().any(|f| &*f.path == "/w/docs/guide.md")
    });
    let snap = watch.slot().load();
    assert_eq!(snap.sources.len(), 2);
    assert_eq!(&*snap.sources[0].label, "this session");
    assert_eq!(
        &*snap.sources[1].label, "the child's task",
        "the child's title"
    );
    assert!(snap.sources[1].call.is_some(), "a jump goes to its call");

    let a = snap.find(0, "/w/src/a.rs").expect("a.rs");
    let (net_tx, nets) = std::sync::mpsc::channel::<NetAnswer>();
    let ask = |snap: &ChangesSnap, file: usize| {
        let tx = net_tx.clone();
        watch.net(snap, file, move |answer| {
            let _ = tx.send(answer);
        });
    };
    let recv = |what: &str| {
        nets.recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("no net answer: {what}"))
    };
    let request = |what: &str| {
        asked
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("no request: {what}"))
    };

    // the first ask goes to the session's server
    ask(&snap, a);
    let (session, reply) = request("first");
    assert_eq!(session, parent);
    let _ = reply.send(Ok(vec![net_change("/w/src/a.rs", "one", "")]));
    let answer = recv("first");
    assert_eq!(
        answer.revision, snap.files[a].revision,
        "the file's revision"
    );
    assert_eq!(added_text(&answer), "one");
    assert!(answer.file.as_ref().expect("net").listed);

    // the same revision is answered from what the server said; a file the
    // server does not list says so
    let readme = snap.find(0, "/w/README.md").expect("readme");
    ask(&snap, readme);
    let answer = recv("kept");
    assert!(!answer.file.as_ref().expect("net").listed);
    assert!(asked.try_recv().is_err(), "the server was not asked again");

    // an answer that arrives after the edits moved on is not served: the
    // server is asked again and the newer answer comes
    // the journal's next sequence numbers: a gap would be held back
    let next = std::cell::Cell::new(journal(parent).len() as u64 + 1);
    let more = |id: &str| {
        let events = number(
            call(id, "edit_file", "/w/src/a.rs", 1, Some(true)),
            next.get(),
        );
        next.set(next.get() + events.len() as u64);
        events
    };
    later.lock().expect("later").extend(more("e1"));
    appended.notify_one();
    woken.until("a newer revision", || {
        revision_of(&watch.slot().load(), parent) > revision_of(&snap, parent)
    });
    let second = watch.slot().load();
    ask(&second, second.find(0, "/w/src/a.rs").expect("a.rs"));
    let (_, older) = request("held");
    later.lock().expect("later").extend(more("e2"));
    appended.notify_one();
    woken.until("the newest revision", || {
        revision_of(&watch.slot().load(), parent) > revision_of(&second, parent)
    });
    let third = watch.slot().load();
    let _ = older.send(Ok(vec![net_change("/w/src/a.rs", "stale", "")]));
    let (_, fresh) = request("again for the newest");
    let _ = fresh.send(Ok(vec![net_change("/w/src/a.rs", "fresh", "")]));
    let answer = recv("newest");
    let a_rs = third.find(0, "/w/src/a.rs").expect("a.rs");
    assert_eq!(answer.revision, third.files[a_rs].revision);
    assert_eq!(
        added_text(&answer),
        "fresh",
        "the stale answer was never served"
    );
    assert!(nets.try_recv().is_err(), "one answer, the newest");

    // a failure is served once and not kept: asking again asks again
    later.lock().expect("later").extend(more("e3"));
    appended.notify_one();
    woken.until("a fourth revision", || {
        revision_of(&watch.slot().load(), parent) > revision_of(&third, parent)
    });
    let fourth = watch.slot().load();
    let a = fourth.find(0, "/w/src/a.rs").expect("a.rs");
    ask(&fourth, a);
    let (_, reply) = request("to refuse");
    let _ = reply.send(Err(ev_live::RequestError::new("the server is busy")));
    let answer = recv("refused");
    assert!(answer.file.is_err());
    ask(&fourth, a);
    let (_, reply) = request("asked again after a failure");
    let _ = reply.send(Ok(vec![net_change("/w/src/a.rs", "after", "")]));
    assert_eq!(added_text(&recv("retried")), "after");

    // the steps are the rows of each edit, the call's line first
    let (steps_tx, steps) = std::sync::mpsc::channel::<StepsAnswer>();
    watch.steps(&fourth, a, move |answer| {
        let _ = steps_tx.send(answer);
    });
    let answer = steps.recv_timeout(Duration::from_secs(10)).expect("steps");
    let file = answer.file.expect("steps read");
    let file_steps = fourth.steps_of(&fourth.files[a]).len();
    assert_eq!(file.parts.len(), file_steps);
    for part in file.parts.iter() {
        let head = file.rows.get(part.start as usize).expect("a head row");
        assert!(matches!(&*head.body, RowBody::Tool(_)), "{:?}", head.body);
        assert_eq!(head.depth, 0);
        assert!(
            file.rows
                .range(part.start as usize..part.end as usize)
                .any(|r| matches!(&*r.body, RowBody::Diff(_))),
            "and its diff"
        );
    }
    drop(watch);
    hub.shutdown();
}

#[test]
fn a_files_revision_moves_when_any_of_its_sessions_moves() {
    let root = edits_of(&journal("p"));
    let child = edits_of(&number(
        [
            vec![
                raw("session", json!({"id": "k", "cwd": "/w"})),
                raw("turn.start", json!({"id": "t"})),
                raw("message", json!({"role": "user", "text": "go"})),
            ],
            call("x", "edit_file", "/w/src/a.rs", 10, Some(true)),
        ]
        .concat(),
        1,
    ));
    let revision = |child_revision: u64| {
        let snap = build(
            vec![
                SourceEdits {
                    source: origin("mac", "p", "/w", "this session", 100),
                    edits: &root,
                },
                SourceEdits {
                    source: origin("mac", "k", "/w", "a child", child_revision),
                    edits: &child,
                },
            ],
            true,
        );
        snap.files[snap.find(0, "/w/src/a.rs").expect("a.rs")].revision
    };
    assert_ne!(
        revision(2),
        revision(3),
        "the child's newer edits are a newer revision of the file, whatever \
         the parent's revision is"
    );
}

/// A watch of `p` (in `/w`, with the journal of [`journal`]) and its
/// child, which edits `/w/src/a.rs` too, on a source whose changes
/// requests come to the test.
struct Watched {
    hub: Hub,
    watch: ev_live::ChangesWatch,
    woken: Woken,
    asked: std::sync::mpsc::Receiver<Asked>,
    later: Arc<Mutex<Vec<Event>>>,
    appended: Arc<tokio::sync::Notify>,
    child_later: Arc<Mutex<Vec<Event>>>,
    child_appended: Arc<tokio::sync::Notify>,
    child_events: u64,
}

fn watched() -> Watched {
    let parent = "p";
    let child = child_id(parent, "sub");
    let child_journal = number(
        [
            vec![
                raw("session", json!({"id": child, "cwd": "/w"})),
                raw("turn.start", json!({"id": "c1"})),
                raw(
                    "message",
                    json!({"role": "user", "text": "the child's task"}),
                ),
            ],
            call("k", "edit_file", "/w/src/a.rs", 6, Some(true)),
        ]
        .concat(),
        1,
    );
    let child_events = child_journal.len() as u64;
    let mut journals = std::collections::HashMap::new();
    journals.insert(parent.to_owned(), journal(parent));
    journals.insert(child, child_journal);
    let (asked_tx, asked) = std::sync::mpsc::channel();
    let (later, appended) = (
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(tokio::sync::Notify::new()),
    );
    let (child_later, child_appended) = (
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(tokio::sync::Notify::new()),
    );
    let source = Served {
        journals,
        later: Arc::clone(&later),
        appended: Arc::clone(&appended),
        asked: Mutex::new(asked_tx),
        child_later: Arc::clone(&child_later),
        child_appended: Arc::clone(&child_appended),
    };
    let woken = Woken::new();
    let hub = Hub::new(
        Arc::new(source),
        woken.wakes.clone(),
        Config {
            workers: 2,
            publish_interval: Duration::from_millis(2),
            ..Config::default()
        },
    );
    let watch = hub.watch_changes(&SessionKey::new("m", parent));
    watch.slot().watch(true);
    woken.until("both sessions' edits are listed", || {
        let snap = watch.slot().load();
        snap.ready
            && snap.sources.len() == 2
            && snap
                .find(0, "/w/src/a.rs")
                .is_some_and(|f| snap.sources_of(&snap.files[f]).len() == 2)
    });
    Watched {
        hub,
        watch,
        woken,
        asked,
        later,
        appended,
        child_later,
        child_appended,
        child_events,
    }
}

impl Watched {
    fn snap(&self) -> Arc<ChangesSnap> {
        self.watch.slot().load()
    }

    fn a_rs(&self) -> (Arc<ChangesSnap>, usize) {
        let snap = self.snap();
        let at = snap.find(0, "/w/src/a.rs").expect("a.rs");
        (snap, at)
    }

    fn ask(&self, tx: &std::sync::mpsc::Sender<NetAnswer>) {
        let (snap, at) = self.a_rs();
        let tx = tx.clone();
        self.watch.net(&snap, at, move |answer| {
            let _ = tx.send(answer);
        });
    }

    fn request(&self, what: &str) -> Asked {
        self.asked
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("no request: {what}"))
    }

    /// The parent edits a.rs once more; waits until the list says so.
    fn parent_edits(&self, id: &str) {
        let before = self.a_rs().1;
        let revision = self.snap().files[before].revision;
        let next = journal("p").len() as u64 + 1;
        self.later.lock().expect("later").extend(number(
            call(id, "edit_file", "/w/src/a.rs", 1, Some(true)),
            next,
        ));
        self.appended.notify_one();
        self.woken.until("a newer revision of a.rs", || {
            let (snap, at) = self.a_rs();
            snap.files[at].revision != revision
        });
    }

    /// The child edits a.rs once more; waits until the list says so.
    fn child_edits(&self) {
        let revision = {
            let (snap, at) = self.a_rs();
            snap.files[at].revision
        };
        self.child_later.lock().expect("later").extend(number(
            call("k2", "edit_file", "/w/src/a.rs", 2, Some(true)),
            self.child_events + 1,
        ));
        self.child_appended.notify_one();
        self.woken.until("the child's edit is listed", || {
            let (snap, at) = self.a_rs();
            snap.files[at].revision != revision
        });
    }
}

#[test]
fn a_childs_edit_of_a_file_asks_the_server_for_its_net_again() {
    let w = watched();
    let (tx, answers) = std::sync::mpsc::channel();
    w.ask(&tx);
    let (_, reply) = w.request("first");
    let _ = reply.send(Ok(vec![net_change("/w/src/a.rs", "before", "")]));
    let first = answers
        .recv_timeout(Duration::from_secs(10))
        .expect("an answer");
    assert_eq!(added_text(&first), "before");
    // the child changes the file the parent's server computes the net of
    w.child_edits();
    w.ask(&tx);
    let (_, reply) = w.request("asked again: the kept answer is older than the child's edit");
    let _ = reply.send(Ok(vec![net_change("/w/src/a.rs", "after", "")]));
    let second = answers
        .recv_timeout(Duration::from_secs(10))
        .expect("an answer");
    assert_eq!(added_text(&second), "after");
    let (snap, at) = w.a_rs();
    assert_eq!(second.revision, snap.files[at].revision);
    drop(w.watch);
    w.hub.shutdown();
}

#[test]
fn a_stale_failure_leaves_the_newer_request_its_waiters() {
    let w = watched();
    let (tx, answers) = std::sync::mpsc::channel();
    w.ask(&tx);
    let (_, older) = w.request("the first, held");
    w.parent_edits("e1");
    w.ask(&tx);
    let (_, newer) = w.request("the second, for the newer revision");
    // the first fails after the edits moved on: it is stale, and the
    // newer request still answers everyone who waits. The newer answer is
    // released only once the watch took the failure.
    let _ = older.send(Err(ev_live::RequestError::new("the server restarted")));
    let started = std::time::Instant::now();
    while w.watch.answers_taken() < 1 {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the failure was never taken"
        );
        std::thread::yield_now();
    }
    let _ = newer.send(Ok(vec![net_change("/w/src/a.rs", "newest", "")]));
    let (snap, at) = w.a_rs();
    for n in 0..2 {
        let answer = answers
            .recv_timeout(Duration::from_secs(10))
            .expect("an answer");
        assert!(answer.file.is_ok(), "answer {n}: {:?}", answer.file.err());
        assert_eq!(added_text(&answer), "newest");
        assert_eq!(answer.revision, snap.files[at].revision);
    }
    drop(w.watch);
    w.hub.shutdown();
}
