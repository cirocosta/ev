use super::*;
use crate::{ClientConfig, ClientSource};
use ev_client::{Endpoint, Server};
use std::future::{Future, poll_fn};
use std::task::Poll;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::time::timeout;

const LIMIT: Duration = Duration::from_secs(3);
const NAME: &str = "alpha";

async fn local() -> (Arc<Inner>, Server, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = ClientConfig::new("catalogue-local-recovery-test");
    config.local = Endpoint::Tcp(listener.local_addr().unwrap().to_string());
    // The ordinary poll timer is not allowed to rescue a missed wake.
    config.list_interval = Duration::from_mins(10);
    let source = ClientSource::new(config);
    let server = Server {
        machine: NAME.into(),
        client: source.inner.local.clone(),
        local: true,
        host: None,
        build: String::new(),
    };
    source
        .inner
        .registry
        .found(vec![server.clone()], Instant::now());
    let worker = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = BufReader::new(socket);
        let mut line = String::new();
        socket.read_line(&mut line).await.unwrap();
        assert!(line.starts_with("GET /v1/sessions HTTP/1.1"), "{line}");
        loop {
            line.clear();
            assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
        }
        socket.get_mut().write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[]"
        ).await.unwrap();
    });
    (source.inner, server, worker)
}

#[tokio::test]
async fn same_route_discovery_recovery_disarms_a_queued_loss_and_its_publication_fence() {
    let (inner, server, http) = local().await;
    let failure = Arc::<str>::from("local discovery failed");
    assert!(inner.registry.failed(&failure, Instant::now(), None));
    let failed = inner.registry.target(NAME).unwrap();
    let cancel = CancellationToken::new();
    let (out, mut updates) = mpsc::channel(1);
    out.try_send(DirectoryUpdate::Forget("unrelated".into()))
        .unwrap();
    let task = machine(Arc::clone(&inner), NAME.into(), cancel.clone(), out);
    tokio::pin!(task);
    // No HTTP on a discovery failure: the first poll progresses straight
    // to waiting for a publication slot. Do not race a spawned task.
    assert!(
        poll_fn(|cx| Poll::Ready(task.as_mut().poll(cx)))
            .await
            .is_pending()
    );

    inner.registry.found(vec![server], Instant::now());
    assert!(matches!(updates.try_recv(), Ok(DirectoryUpdate::Forget(_))));
    let update = timeout(LIMIT, async {
        tokio::select! {
            update = updates.recv() => update.unwrap(),
            _ = &mut task => panic!("catalogue stopped before recovery"),
        }
    })
    .await
    .unwrap();
    assert!(
        matches!(&update, DirectoryUpdate::Listing { machine, .. } if machine.as_ref() == NAME),
        "must not publish stale Lost after same-route recovery; got {update:?}"
    );
    assert!(
        !inner
            .registry
            .for_target(NAME, &failed, || panic!("stale fence admitted"))
    );
    http.await.unwrap();
    cancel.cancel();
    task.await;
}

#[tokio::test]
async fn local_discovery_recovery_wakes_an_idle_listing() {
    let (inner, server, http) = local().await;
    let failure = Arc::<str>::from("local discovery failed");
    assert!(inner.registry.failed(&failure, Instant::now(), None));
    let cancel = CancellationToken::new();
    let (out, mut updates) = mpsc::channel(1);
    let task = machine(Arc::clone(&inner), NAME.into(), cancel.clone(), out);
    tokio::pin!(task);
    // The first poll both publishes Lost and establishes the idle wait.
    assert!(
        poll_fn(|cx| Poll::Ready(task.as_mut().poll(cx)))
            .await
            .is_pending()
    );
    assert!(matches!(
        updates.try_recv().unwrap(),
        DirectoryUpdate::Machine { status: MachineStatus::Lost(why), .. } if why == failure
    ));
    inner.registry.found(vec![server], Instant::now());
    let update = timeout(LIMIT, async {
        tokio::select! {
            update = updates.recv() => update.unwrap(),
            _ = &mut task => panic!("catalogue stopped before recovery"),
        }
    })
    .await
    .expect("same-route local recovery must wake before the normal poll");
    assert!(
        matches!(&update, DirectoryUpdate::Listing { machine, .. } if machine.as_ref() == NAME)
    );
    http.await.unwrap();
    cancel.cancel();
    task.await;
}
