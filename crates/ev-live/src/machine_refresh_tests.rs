//! A click during an old poll must start a new check. The paused clock
//! and answer gates make the ordering independent of runtime scheduling.

use super::*;
use tokio::sync::{mpsc, oneshot};

type InfoAnswer = oneshot::Sender<Result<ev_client::Info, RequestError>>;

enum Call {
    Info(InfoAnswer),
    Discovery(oneshot::Sender<Result<(), RequestError>>),
    Binding(oneshot::Sender<Result<(), RequestError>>),
}

struct Gated {
    entered: mpsc::UnboundedSender<Call>,
}

impl Source for Gated {
    fn follow(
        &self,
        _: crate::SessionKey,
        _: u64,
        _: CancellationToken,
        _: mpsc::Sender<crate::Batch>,
    ) -> crate::BoxFuture<'static, ()> {
        Box::pin(async {})
    }

    fn watch(
        &self,
        _: CancellationToken,
        _: mpsc::Sender<crate::directory::DirectoryUpdate>,
    ) -> crate::BoxFuture<'static, ()> {
        Box::pin(async {})
    }

    fn info(
        &self,
        _: Arc<str>,
    ) -> crate::BoxFuture<'static, Result<ev_client::Info, RequestError>> {
        let (answer, wait) = oneshot::channel();
        assert!(self.entered.send(Call::Info(answer)).is_ok());
        Box::pin(async { wait.await.expect("the test answers the poll") })
    }

    fn refresh_machine(&self, _: Arc<str>) -> crate::BoxFuture<'static, Result<(), RequestError>> {
        let (answer, wait) = oneshot::channel();
        assert!(self.entered.send(Call::Discovery(answer)).is_ok());
        Box::pin(async { wait.await.expect("the test answers discovery") })
    }

    fn bind_memory(
        self: Arc<Self>,
        machine: Arc<str>,
    ) -> crate::BoxFuture<'static, Result<Arc<crate::MemoryConnection>, RequestError>> {
        let (answer, wait) = oneshot::channel();
        assert!(self.entered.send(Call::Binding(answer)).is_ok());
        Box::pin(async move {
            wait.await.expect("the test answers binding")?;
            Ok(Arc::new(crate::MemoryConnection::from_source(
                self, machine,
            )))
        })
    }

    fn machine_report(
        &self,
        _: Arc<str>,
    ) -> crate::BoxFuture<'static, Result<MachineReport, RequestError>> {
        Box::pin(async { Ok(MachineReport::default()) })
    }
}

fn start() -> (MachineWatch, mpsc::UnboundedReceiver<Call>, TaskTracker) {
    let (entered, calls) = mpsc::unbounded_channel();
    let source = Arc::new(Gated { entered });
    let wakes = Wakes::new(|| {});
    let tasks = TaskTracker::new();
    let watch = MachineWatch::start(
        source,
        (&tasks, &Handle::current(), &wakes),
        Slot::new(Arc::new(DirectorySnap::empty()), &wakes),
        CancellationToken::new(),
        "alpha".into(),
    );
    (watch, calls, tasks)
}

async fn call(calls: &mut mpsc::UnboundedReceiver<Call>) -> Call {
    tokio::time::timeout(Duration::from_secs(1), calls.recv())
        .await
        .expect("the request starts before the three-second poll interval")
        .expect("the watch is running")
}

async fn completed(watch: &MachineWatch, ticket: u64) -> Arc<MachineHealth> {
    loop {
        let (snap, generation) = watch.slot().load_with_generation();
        if snap.polled && snap.refreshed >= ticket {
            return snap;
        }
        watch.slot().changed(generation).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_refresh_during_an_old_poll_starts_its_own_check() {
    let (watch, mut calls, tasks) = start();
    let Call::Info(old) = call(&mut calls).await else {
        panic!("the initial poll does not rediscover");
    };
    let ticket = watch.refresh();
    old.send(Err(RequestError::new("the old answer")))
        .expect("the old poll is waiting");
    let Call::Discovery(discover) = call(&mut calls).await else {
        panic!("the requested check rediscovers before polling");
    };
    assert_eq!(
        watch.slot().load().refreshed,
        0,
        "the old answer cannot finish the ticket"
    );
    assert!(calls.try_recv().is_err(), "health waits for discovery");
    discover.send(Ok(())).expect("discovery waits");
    let Call::Binding(binding) = call(&mut calls).await else {
        panic!("binding follows discovery");
    };
    assert_eq!(watch.slot().load().refreshed, 0);
    assert!(calls.try_recv().is_err(), "health waits for binding");
    binding.send(Ok(())).expect("binding waits");
    let Call::Info(fresh) = call(&mut calls).await else {
        panic!("the new route is polled after discovery");
    };
    assert_eq!(
        watch.slot().load().refreshed,
        0,
        "discovery alone cannot finish the ticket"
    );
    fresh
        .send(Err(RequestError::new("the requested answer")))
        .expect("the new check is waiting");
    let snap = completed(&watch, ticket).await;
    assert_eq!(snap.error.as_deref(), Some("the requested answer"));
    assert!(
        matches!(snap.memory_connection.as_ref(), Some(Ok(_))),
        "the acquired binding survives the later health failure"
    );
    assert_eq!(snap.polls, 2);
    drop(watch);
    tasks.close();
    tasks.wait().await;
}

#[tokio::test(start_paused = true)]
async fn a_discovery_failure_keeps_the_report_and_completes_its_ticket() {
    let (watch, mut calls, tasks) = start();
    let Call::Info(first) = call(&mut calls).await else {
        panic!("the first poll");
    };
    let info = serde_json::json!({
        "api": 4, "name": "alpha", "build": "b1", "defaults": {},
        "host": {"os": "macos", "arch": "arm64", "cpus": 8, "load1": 2.0}
    });
    first
        .send(Ok(serde_json::from_value(info).expect("info")))
        .expect("poll waits");
    let last = completed(&watch, 0).await;
    let ticket = watch.refresh();
    let Call::Discovery(discover) = call(&mut calls).await else {
        panic!("an explicit check rediscovers");
    };
    discover
        .send(Err(RequestError::new("discovery refused")))
        .expect("discovery waits");
    let snap = completed(&watch, ticket).await;
    assert_eq!(snap.error.as_deref(), Some("discovery refused"));
    assert_eq!(snap.load, last.load);
    assert!(Arc::ptr_eq(
        snap.host.as_ref().expect("host"),
        last.host.as_ref().expect("last host")
    ));
    assert!(Arc::ptr_eq(
        snap.report.as_ref().expect("report"),
        last.report.as_ref().expect("last report")
    ));
    assert!(
        calls.try_recv().is_err(),
        "a failed discovery starts no health request"
    );
    drop(watch);
    tasks.close();
    tasks.wait().await;
}

#[tokio::test(start_paused = true)]
async fn leaving_during_discovery_cancels_the_check() {
    let (watch, mut calls, tasks) = start();
    let Call::Info(first) = call(&mut calls).await else {
        panic!("first poll")
    };
    first
        .send(Err(RequestError::new("first")))
        .expect("poll waits");
    completed(&watch, 0).await;
    watch.refresh();
    let Call::Discovery(discover) = call(&mut calls).await else {
        panic!("discovery")
    };
    drop(watch);
    tasks.close();
    tasks.wait().await;
    assert!(discover.is_closed(), "leaving drops the pending discovery");
    assert!(
        calls.try_recv().is_err(),
        "no health request follows cancellation"
    );
}

#[tokio::test(start_paused = true)]
async fn a_binding_failure_completes_the_refresh_without_polling_health() {
    let (watch, mut calls, tasks) = start();
    let Call::Info(first) = call(&mut calls).await else {
        panic!("first poll")
    };
    first
        .send(Err(RequestError::new("first")))
        .expect("poll waits");
    completed(&watch, 0).await;
    let ticket = watch.refresh();
    let Call::Discovery(discover) = call(&mut calls).await else {
        panic!("discovery")
    };
    discover.send(Ok(())).expect("discovery waits");
    let Call::Binding(binding) = call(&mut calls).await else {
        panic!("binding")
    };
    binding
        .send(Err(RequestError::new("binding refused")))
        .expect("binding waits");
    let snap = completed(&watch, ticket).await;
    assert_eq!(snap.error.as_deref(), Some("binding refused"));
    assert!(matches!(snap.memory_connection.as_ref(), Some(Err(_))));
    assert!(
        calls.try_recv().is_err(),
        "failed binding starts no health request"
    );
    drop(watch);
    tasks.close();
    tasks.wait().await;
}

#[tokio::test(start_paused = true)]
async fn leaving_during_binding_cancels_the_refresh() {
    let (watch, mut calls, tasks) = start();
    let Call::Info(first) = call(&mut calls).await else {
        panic!("first poll")
    };
    first
        .send(Err(RequestError::new("first")))
        .expect("poll waits");
    completed(&watch, 0).await;
    watch.refresh();
    let Call::Discovery(discover) = call(&mut calls).await else {
        panic!("discovery")
    };
    discover.send(Ok(())).expect("discovery waits");
    let Call::Binding(binding) = call(&mut calls).await else {
        panic!("binding")
    };
    drop(watch);
    tasks.close();
    tasks.wait().await;
    assert!(binding.is_closed(), "leaving drops the binding future");
    assert!(calls.try_recv().is_err(), "no health follows cancellation");
}
