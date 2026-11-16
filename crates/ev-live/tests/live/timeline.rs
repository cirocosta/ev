//! Timeline: a follow keeps its session's spans while watched and walks
//! only what each fold touched; a watch lays them out in rows, keeps a
//! subagent call to one span, and opens it into the child's work with
//! "Subagent details" on.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ev_live::timeline::{Kind, Span};
use ev_live::{
    Batch, BoxFuture, Config, DirectoryUpdate, Folder, Hub, SessionKey, Signal, Source, Wakes,
};
use ev_protocol::{Event, child_id};
use serde_json::{Value, json};
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

/// An event of `kind` at `second` seconds past the hour.
fn at(second: u32, kind: &str, payload: Value) -> Event {
    let time = format!("2026-11-01T12:{:02}:{:02}Z", second / 60, second % 60);
    let mut event = json!({"seq": 0, "time": time, "type": kind});
    event[kind.replace('.', "_")] = payload;
    serde_json::from_value(event).expect("event")
}

fn number(events: Vec<Event>) -> Vec<Event> {
    events
        .into_iter()
        .zip(1..)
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

/// A shell call asked at `asked` that answers at `done`.
fn shell(id: &str, command: &str, asked: u32, done: u32) -> Vec<Event> {
    vec![
        at(
            asked,
            "message",
            json!({"role": "assistant", "tool_calls": [{"id": id, "name": "shell",
                "arguments": {"action": "run", "command": command}}]}),
        ),
        at(
            done,
            "message",
            json!({"role": "tool", "tool_call_id": id, "text": "ok"}),
        ),
    ]
}

/// Two turns: shell calls, then a subagent call that runs from 40 to 50.
fn journal(parent: &str) -> Vec<Event> {
    let mut events = vec![
        at(0, "session", json!({"id": parent, "cwd": "/w"})),
        at(0, "turn.start", json!({"id": "t1"})),
        at(0, "message", json!({"role": "user", "text": "build it"})),
    ];
    events.extend(shell("a", "cargo build", 2, 10));
    events.extend(shell("b", "cargo test", 12, 20));
    events.push(at(
        22,
        "message",
        json!({"role": "assistant", "text": "built"}),
    ));
    events.push(at(22, "turn.end", json!({"id": "t1", "reason": "done"})));
    events.push(at(30, "turn.start", json!({"id": "t2"})));
    events.push(at(
        30,
        "message",
        json!({"role": "user", "text": "ask a helper"}),
    ));
    events.push(at(
        40,
        "message",
        json!({"role": "assistant", "tool_calls": [{"id": "sub", "name": "subagent",
            "arguments": {"task": "count the lines"}}]}),
    ));
    events.push(at(
        40,
        "delegation",
        json!({"action": "start", "child": child_id(parent, "sub"), "call": "sub",
            "task": "count", "permissions": "ask", "status": "running"}),
    ));
    events.push(at(
        50,
        "message",
        json!({"role": "tool", "tool_call_id": "sub", "text": "12 lines"}),
    ));
    number(events)
}

fn child_journal(child: &str, parent: &str) -> Vec<Event> {
    let mut events = vec![
        at(
            40,
            "session",
            json!({"id": child, "cwd": "/w", "parent": {"session": parent, "call": "sub"}}),
        ),
        at(40, "turn.start", json!({"id": "c1"})),
        at(
            40,
            "message",
            json!({"role": "user", "text": "count the lines"}),
        ),
    ];
    events.extend(shell("k", "wc -l notes", 42, 46));
    events.push(at(48, "turn.end", json!({"id": "c1", "reason": "done"})));
    number(events)
}

/// The spans of a timeline as (kind, label, start, end, open), turn by
/// turn.
fn flat(spans: &ev_live::timeline::SessionTimeline) -> Vec<(Kind, String, i64, i64, bool)> {
    spans
        .turns
        .iter()
        .flat_map(|t| t.nodes.iter())
        .map(|n| {
            let s = &n.span;
            (s.kind, s.label.to_string(), s.start, s.end, s.open)
        })
        .collect()
}

#[test]
fn spans_follow_each_fold_and_equal_a_walk_from_scratch() {
    let all = journal("p");
    let mut folder = Folder::new(Arc::from("p"));
    folder.watch_timeline(true);
    for n in 0..all.len() {
        folder.apply(signals(&all[n..=n]));
        let kept = folder.snapshot(Duration::ZERO).timeline;
        let mut fresh = Folder::new(Arc::from("p"));
        fresh.apply(signals(&all[..=n]));
        fresh.watch_timeline(true);
        let walked = fresh.snapshot(Duration::ZERO).timeline;
        assert_eq!(flat(&kept), flat(&walked), "after event {n}");
        assert_eq!(kept.running, walked.running, "after event {n}");
    }
    let spans = folder.snapshot(Duration::ZERO).timeline;
    let kinds: Vec<Kind> = flat(&spans).iter().map(|s| s.0).collect();
    assert!(kinds.contains(&Kind::Shell) && kinds.contains(&Kind::Subagent));
    // the second turn runs: it and what runs in it end at the newest event
    assert!(spans.running);
    let open: Vec<_> = flat(&spans).into_iter().filter(|s| s.4).collect();
    assert!(open.iter().any(|s| s.0 == Kind::Turn), "{open:?}");
    assert!(open.iter().all(|s| s.3 == spans.at));
    // a follow nobody watches keeps none
    folder.watch_timeline(false);
    assert!(!folder.snapshot(Duration::ZERO).timeline.watched);
}

/// A source that serves journals, then holds each follow open. With
/// `start`, a follow sends nothing before it gets a permit.
struct Served {
    journals: std::collections::HashMap<String, Vec<Event>>,
    followed: Arc<Mutex<Vec<String>>>,
    start: Option<Arc<tokio::sync::Semaphore>>,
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
        self.followed
            .lock()
            .expect("followed")
            .push(session.id.to_string());
        let start = self.start.clone();
        Box::pin(async move {
            if let Some(start) = start {
                let _ = start.acquire().await;
            }
            let mut all = vec![Signal::Connected];
            all.extend(signals(&events));
            let live: Event = serde_json::from_value(json!({
                "time": "2026-11-01T12:01:00Z", "type": "live",
                "live": {"controller": "", "status": {"activity": ""}, "text": ""}}))
            .expect("live");
            all.push(Signal::Event(Box::new(live)));
            let _ = out.send(Batch::now(all)).await;
            cancel.cancelled().await;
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

fn spans_of(snap: &ev_live::TimelineSnap) -> Vec<Span> {
    snap.rows.iter().flat_map(|r| r.iter().cloned()).collect()
}

#[test]
fn a_watch_lays_out_the_session_and_opens_subagent_calls_only_with_details() {
    let parent = "p";
    let child = child_id(parent, "sub");
    let mut journals = std::collections::HashMap::new();
    journals.insert(parent.to_owned(), journal(parent));
    journals.insert(child.clone(), child_journal(&child, parent));
    let followed = Arc::new(Mutex::new(Vec::new()));
    let source = Served {
        journals,
        followed: Arc::clone(&followed),
        start: None,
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
    let watch = hub.watch_timeline(&key);
    watch.slot().watch(true);
    woken.until("the session's spans are laid out", || {
        let snap = watch.slot().load();
        snap.ready && snap.rows.len() >= 2
    });
    let snap = watch.slot().load();
    assert!(!snap.details);
    let top: Vec<Kind> = snap.rows[0].iter().map(|s| s.kind).collect();
    assert_eq!(top, [Kind::Turn, Kind::Turn]);
    let spans = spans_of(&snap);
    let call = spans
        .iter()
        .find(|s| s.kind == Kind::Subagent)
        .expect("the call");
    assert!(spans.iter().all(|s| !s.nested), "one span for the call");
    assert!(!call.open, "the call has its result");
    assert!(
        snap.rows[0].iter().last().is_some_and(|t| t.open),
        "the turn runs"
    );
    assert!(
        !followed.lock().expect("followed").contains(&child),
        "nobody follows the child while details are off"
    );

    watch.set_details(true);
    woken.until("the child's work lies under the call", || {
        let snap = watch.slot().load();
        snap.details
            && spans_of(&snap)
                .iter()
                .any(|s| s.nested && s.kind == Kind::Shell)
    });
    let snap = watch.slot().load();
    let nested: Vec<Span> = spans_of(&snap).into_iter().filter(|s| s.nested).collect();
    assert!(nested.iter().any(|s| &*s.label == "count the lines"));
    assert!(nested.iter().all(|s| s.target == call.target));

    watch.set_details(false);
    woken.until("the call is one span again", || {
        let snap = watch.slot().load();
        !snap.details && spans_of(&snap).iter().all(|s| !s.nested)
    });
    drop(watch);
    hub.shutdown();
}

/// A publish of the session between the watch's first read of its slot
/// and its waiter's first look still wakes the watch: the waiter starts
/// from the generation the watch read, not from the one it first sees.
#[test]
fn a_publish_before_the_waiters_first_look_is_laid_out() {
    let parent = "gated";
    let mut journals = std::collections::HashMap::new();
    journals.insert(parent.to_owned(), journal(parent));
    let start = Arc::new(tokio::sync::Semaphore::new(0));
    let source = Served {
        journals,
        followed: Arc::new(Mutex::new(Vec::new())),
        start: Some(Arc::clone(&start)),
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
    let gate = ev_live::timeline::hold_first_look(parent);
    let watch = hub.watch_timeline(&key);
    watch.slot().watch(true);
    // the watch read the session's slot once: it published what it saw
    woken.until("the watch's first layout", || watch.slot().generation() > 0);
    assert!(!watch.slot().load().ready);
    // the session's spans arrive while the waiter has not looked yet
    let root = hub.open(key.clone());
    root.watch(true);
    start.add_permits(1);
    woken.until("the session publishes its spans", || {
        let snap = root.load();
        snap.timeline.watched
            && matches!(snap.status, ev_live::Status::Live)
            && !snap.timeline.turns.is_empty()
    });
    gate.add_permits(1);
    woken.until("the watch lays them out", || {
        let snap = watch.slot().load();
        snap.ready && !snap.rows.is_empty()
    });
    drop(watch);
    hub.close(&key);
    hub.shutdown();
}
