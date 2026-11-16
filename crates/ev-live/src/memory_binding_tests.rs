//! Binding and pre-dispatch admission have deterministic gates.

use super::*;
use tokio::sync::oneshot;

#[path = "../tests/support/fake_server.rs"]
mod fake_server;

type BindAnswer = oneshot::Sender<Result<Arc<MemoryConnection>, RequestError>>;
type WriteAnswer = oneshot::Sender<Result<MemoryAnswer, RequestError>>;

struct Waiting {
    entered: mpsc::UnboundedSender<BindAnswer>,
}
struct Endpoint {
    writes: mpsc::UnboundedSender<WriteAnswer>,
}

macro_rules! inert {
    () => {
        fn follow(
            &self,
            _: crate::SessionKey,
            _: u64,
            cancel: CancellationToken,
            _: mpsc::Sender<crate::Batch>,
        ) -> crate::BoxFuture<'static, ()> {
            Box::pin(async move { cancel.cancelled().await })
        }
        fn watch(
            &self,
            cancel: CancellationToken,
            _: mpsc::Sender<crate::DirectoryUpdate>,
        ) -> crate::BoxFuture<'static, ()> {
            Box::pin(async move { cancel.cancelled().await })
        }
    };
}

impl Source for Waiting {
    inert!();
    fn bind_memory(
        self: Arc<Self>,
        _: Arc<str>,
    ) -> crate::BoxFuture<'static, Result<Arc<MemoryConnection>, RequestError>> {
        let (answer, wait) = oneshot::channel();
        assert!(self.entered.send(answer).is_ok());
        Box::pin(async { wait.await.expect("the test answers binding") })
    }
}

impl Source for Endpoint {
    inert!();
    fn memory(
        &self,
        _: Arc<str>,
        request: MemoryRequest,
    ) -> crate::BoxFuture<'static, Result<MemoryAnswer, RequestError>> {
        match request {
            MemoryRequest::Scope { .. } => {
                Box::pin(async { Ok(MemoryAnswer::List(Arc::new(MemoryList::default()))) })
            }
            MemoryRequest::Proposals => {
                Box::pin(async { Ok(MemoryAnswer::Proposals(Arc::from([]))) })
            }
            _ => {
                let (answer, wait) = oneshot::channel();
                assert!(self.writes.send(answer).is_ok());
                Box::pin(async { wait.await.expect("the test answers the write") })
            }
        }
    }
    fn watch_memory(
        &self,
        _: Arc<str>,
        _: u64,
        out: mpsc::UnboundedSender<Version>,
    ) -> crate::BoxFuture<'static, Result<(), RequestError>> {
        Box::pin(async move {
            out.closed().await;
            Ok(())
        })
    }
}

fn watch() -> (
    MemoryListWatch,
    mpsc::UnboundedReceiver<BindAnswer>,
    TaskTracker,
) {
    let (entered, calls) = mpsc::unbounded_channel();
    let tasks = TaskTracker::new();
    let watch = MemoryListWatch::start(
        Arc::new(Waiting { entered }),
        &tasks,
        &Handle::current(),
        &Wakes::new(|| {}),
        CancellationToken::new(),
        MemoryScope::Machine("alpha".into()),
    );
    (watch, calls, tasks)
}

#[tokio::test(start_paused = true)]
async fn queued_changes_are_bounded_and_cancel_as_definitely_not_sent_once() {
    let (watch, mut calls, tasks) = watch();
    let bind = calls.recv().await.expect("binding entered");
    let (done, mut answers) = mpsc::unbounded_channel();
    for _ in 0..=MEMORY_PENDING {
        let done = done.clone();
        watch.act(
            MemoryAct::Remember {
                text: "kept input".into(),
            },
            move |answer| {
                let _ = done.send(answer);
            },
        );
    }
    let overflow = answers
        .recv()
        .await
        .expect("overflow answers")
        .expect_err("not sent");
    assert!(!overflow.is_uncertain() && overflow.to_string().contains("not sent"));
    drop(watch);
    for _ in 0..MEMORY_PENDING {
        let error = answers
            .recv()
            .await
            .expect("queued callback")
            .expect_err("not sent");
        assert!(!error.is_uncertain() && error.to_string().contains("not sent"));
    }
    tasks.close();
    tasks.wait().await;
    assert!(bind.is_closed());
    assert!(answers.try_recv().is_err(), "every callback ran once");
}

#[tokio::test(start_paused = true)]
async fn a_binding_failure_answers_queued_changes_as_definitely_not_sent() {
    let (watch, mut calls, tasks) = watch();
    let bind = calls.recv().await.expect("binding entered");
    let (done, mut answers) = mpsc::unbounded_channel();
    watch.act(
        MemoryAct::Remember {
            text: "kept input".into(),
        },
        move |answer| {
            let _ = done.send(answer);
        },
    );
    bind.send(Err(RequestError::new("discovery refused")))
        .expect("binding waits");
    let error = answers
        .recv()
        .await
        .expect("callback")
        .expect_err("not sent");
    assert!(!error.is_uncertain() && error.to_string().contains("not sent"));
    drop(watch);
    tasks.close();
    tasks.wait().await;
    assert!(answers.try_recv().is_err());
}

#[tokio::test(start_paused = true)]
async fn a_dispatched_change_keeps_its_capability_after_the_watch_leaves() {
    let (watch, mut calls, tasks) = watch();
    let bind = calls.recv().await.expect("binding entered");
    let (writes, mut entered) = mpsc::unbounded_channel();
    let endpoint = Arc::new(Endpoint { writes });
    bind.send(Ok(Arc::new(MemoryConnection::from_source(
        endpoint,
        "alpha".into(),
    ))))
    .expect("binding waits");
    let (done, mut answers) = mpsc::unbounded_channel();
    watch.act(
        MemoryAct::Remember {
            text: "sent input".into(),
        },
        move |answer| {
            let _ = done.send(answer);
        },
    );
    let write = entered.recv().await.expect("the write dispatched");
    drop(watch);
    write
        .send(Ok(MemoryAnswer::Fact(Arc::new(Fact {
            id: "new".into(),
            text: "sent input".into(),
            ..Fact::default()
        }))))
        .expect("the dispatched operation survives");
    assert!(answers.recv().await.expect("callback").is_ok());
    tasks.close();
    tasks.wait().await;
    assert!(answers.try_recv().is_err());
}

#[test]
fn dropping_a_queued_callback_guard_is_definitely_not_sent() {
    let (done, answer) = std::sync::mpsc::channel();
    drop(Done::queued(move |result| {
        let _ = done.send(result);
    }));
    let error = answer.recv().expect("callback").expect_err("not sent");
    assert!(!error.is_uncertain());
    assert!(answer.try_recv().is_err());
}

fn endpoints() -> (
    fake_server::FakeServer,
    fake_server::FakeServer,
    fake_server::FakeServer,
    Arc<crate::ClientSource>,
) {
    let local = fake_server::FakeServer::start("local");
    let old = fake_server::FakeServer::start("ssh:memory");
    let new = fake_server::FakeServer::start("ssh:memory");
    local.set_machines(vec![
        fake_server::machine("local", true, None),
        fake_server::machine("ssh:memory", false, Some(old.path())),
    ]);
    let source = Arc::new(crate::ClientSource::new(
        crate::ClientConfig::new("bound-memory-test").socket(local.path()),
    ));
    (local, old, new, source)
}

#[test]
fn facts_proposals_and_stream_share_the_atomically_bound_transport() {
    let (local, old, new, source) = endpoints();
    for (server, text) in [(&old, "old"), (&new, "new")] {
        server.set_route(
            "GET",
            "/v1/memory/facts",
            200,
            serde_json::json!({"facts":[{"id":"f","level":"machine","text":text}],"seq":1}),
        );
        server.set_route(
            "GET",
            "/v1/memory/proposals",
            200,
            serde_json::json!({"proposals":[{"id":text,"kind":"forget","fact":"f"}]}),
        );
    }
    old.push_stream(
        "/v1/memory/watch",
        &[serde_json::json!({"seq":2,"id":"f","level":"machine","text":"old stream"})],
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let machine: Arc<str> = "ssh:memory".into();
        let bound = Arc::clone(&source)
            .bind_memory(Arc::clone(&machine))
            .await
            .expect("old binding");
        local.set_machines(vec![
            fake_server::machine("local", true, None),
            fake_server::machine("ssh:memory", false, Some(new.path())),
        ]);
        source
            .refresh_machine(Arc::clone(&machine))
            .await
            .expect("route moved");
        let fresh = Arc::clone(&source)
            .bind_memory(machine)
            .await
            .expect("new binding");
        assert!(!bound.same_route(&fresh));
        let request = || MemoryRequest::Scope {
            level: LEVEL_MACHINE.into(),
            scope: String::new(),
        };
        let MemoryAnswer::List(list) = bound.request(request()).await.expect("old facts") else {
            panic!("list")
        };
        assert_eq!(list.facts[0].text, "old");
        let MemoryAnswer::List(list) = fresh.request(request()).await.expect("new facts") else {
            panic!("list")
        };
        assert_eq!(list.facts[0].text, "new");
        let MemoryAnswer::Proposals(proposals) = bound
            .request(MemoryRequest::Proposals)
            .await
            .expect("old proposals")
        else {
            panic!("proposals")
        };
        assert_eq!(proposals[0].id, "old");
        let (out, mut stream) = mpsc::unbounded_channel();
        let _ended = bound.watch(1, out).await;
        assert_eq!(
            stream.recv().await.expect("stream event").fact.text,
            "old stream"
        );
    });
    assert!(
        new.seen_where("GET", "/v1/memory/watch").is_empty(),
        "the old capability never follows the new endpoint"
    );
}

struct HoldHistory {
    connection: Arc<MemoryConnection>,
    entered: mpsc::UnboundedSender<oneshot::Sender<()>>,
}

impl crate::memory_connection::Endpoint for HoldHistory {
    fn request(
        &self,
        request: MemoryRequest,
    ) -> crate::BoxFuture<'static, Result<MemoryAnswer, RequestError>> {
        let hold = matches!(request, MemoryRequest::History { .. });
        let answer = self.connection.request(request);
        let entered = self.entered.clone();
        Box::pin(async move {
            let answer = answer.await?;
            if hold {
                let (release, wait) = oneshot::channel();
                assert!(entered.send(release).is_ok());
                wait.await.expect("the test moves discovery between steps");
            }
            Ok(answer)
        })
    }
    fn watch(
        &self,
        after: u64,
        out: mpsc::UnboundedSender<Version>,
    ) -> crate::BoxFuture<'static, Result<(), RequestError>> {
        self.connection.watch(after, out)
    }
}

#[test]
fn undo_merge_keeps_its_transport_when_discovery_moves_between_writes() {
    let (local, old, new, source) = endpoints();
    old.set_route("GET", "/v1/memory/facts/merged/history", 200, serde_json::json!({"versions":[
        {"seq":1,"id":"merged","level":"machine","text":"before","updated":"2026-11-15T00:00:00Z"},
        {"seq":2,"id":"merged","level":"machine","text":"merged","updated":"2026-11-15T00:01:00Z","by":{"routine":"consolidation"}}
    ]}));
    old.set_route(
        "PATCH",
        "/v1/memory/facts/other",
        200,
        serde_json::json!({"id":"other","level":"machine","text":"restored"}),
    );
    old.set_route(
        "POST",
        "/v1/memory/facts/merged/revert",
        200,
        serde_json::json!({"id":"merged","level":"machine","text":"before"}),
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let machine: Arc<str> = "ssh:memory".into();
        let bound = Arc::clone(&source)
            .bind_memory(Arc::clone(&machine))
            .await
            .expect("binding");
        let origin = Arc::as_ptr(&bound) as usize;
        let (entered, mut gate) = mpsc::unbounded_channel();
        let held = Arc::new(MemoryConnection::bound(
            origin,
            Arc::clone(&machine),
            0,
            Arc::new(HoldHistory {
                connection: bound,
                entered,
            }),
        ));
        let scope = MemoryScope::Machine(Arc::clone(&machine));
        let operation = tokio::spawn(async move {
            perform(
                &held,
                &scope,
                MemoryAct::UndoMerge {
                    fact: "merged".into(),
                    merged: vec!["other".to_owned()].into(),
                },
            )
            .await
        });
        let release = gate.recv().await.expect("history answered on old endpoint");
        local.set_machines(vec![
            fake_server::machine("local", true, None),
            fake_server::machine("ssh:memory", false, Some(new.path())),
        ]);
        source
            .refresh_machine(machine)
            .await
            .expect("discovery moved");
        release.send(()).expect("operation waits between steps");
        let answer = operation.await.expect("operation completes");
        assert!(answer.is_ok(), "{answer:?}");
    });
    assert_eq!(old.seen_where("PATCH", "/v1/memory/facts/other").len(), 1);
    assert_eq!(
        old.seen_where("POST", "/v1/memory/facts/merged/revert")
            .len(),
        1
    );
    assert!(
        new.seen()
            .iter()
            .all(|seen| !seen.path.starts_with("/v1/memory")),
        "no step escaped to the new route"
    );
}

#[tokio::test(start_paused = true)]
async fn stopping_before_binding_is_final_even_if_the_watch_handle_remains() {
    let (watch, mut calls, tasks) = watch();
    let bind = calls.recv().await.expect("binding entered");
    assert!(
        watch.stop_binding().is_none(),
        "no capability finalized before stop"
    );
    let (done, mut answers) = mpsc::unbounded_channel();
    watch.act(
        MemoryAct::Remember {
            text: "not dispatched".into(),
        },
        move |answer| {
            let _ = done.send(answer);
        },
    );
    let error = answers
        .recv()
        .await
        .expect("callback")
        .expect_err("not sent");
    assert!(!error.is_uncertain() && error.to_string().contains("not sent"));
    tasks.close();
    tasks.wait().await;
    assert!(bind.is_closed(), "stop cancels the in-flight binding");
    assert!(watch.stop_binding().is_none(), "stop is idempotent");
    assert!(answers.try_recv().is_err(), "one exact callback");
}
