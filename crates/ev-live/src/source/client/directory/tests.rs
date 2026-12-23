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

/// Answers like a local server that calls itself what `name` holds, or
/// not at all while that is none, and lists one session.
fn named_server(listener: TcpListener, name: watch::Receiver<Option<&'static str>>, peers: bool) {
    tokio::spawn(async move {
        let mut listed = 0;
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let Some(name) = *name.borrow() else { continue };
            let mut socket = BufReader::new(socket);
            let mut path = String::new();
            socket.read_line(&mut path).await.unwrap();
            let mut line = String::new();
            while line != "\r\n" {
                line.clear();
                if socket.read_line(&mut line).await.unwrap() == 0 {
                    break;
                }
            }
            let (status, body) = if path.starts_with("GET /v1/info") {
                let info =
                    serde_json::json!({"name": name, "api": ev_protocol::API, "build": "test"});
                ("200 OK", info.to_string())
            } else if path.starts_with("GET /v1/machines") && peers {
                listed += 1;
                let peer = r#"[{"name":"beta","url":"http://127.0.0.1:9","online":true}]"#;
                match listed {
                    1 => ("200 OK", peer.into()),
                    _ => ("500 Internal Server Error", String::new()),
                }
            } else if path.starts_with("GET /v1/sessions") {
                (
                    "200 OK",
                    r#"[{"id":"s1","cwd":"/w","status":"idle","created":"2026-01-02T03:04:05Z","updated":"2026-01-02T03:04:05Z"}]"#.into(),
                )
            } else {
                ("404 Not Found", String::new())
            };
            let head = format!("Content-Length: {}\r\nConnection: close", body.len());
            let answer = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{head}\r\n\r\n{body}"
            );
            let _ = socket.get_mut().write_all(answer.as_bytes()).await;
        }
    });
}

/// The machines and the session count the directory shows once `ready`.
async fn directory_when(
    updates: &mut mpsc::Receiver<DirectoryUpdate>,
    directory: &mut crate::directory::Directory,
    ready: impl Fn(&[String], u32) -> bool,
) {
    let mut last = (Vec::new(), 0);
    let settled = timeout(LIMIT, async {
        loop {
            match updates.recv().await.expect("discovery runs") {
                DirectoryUpdate::Listing { machine, sessions } => {
                    directory.relist(&machine, &sessions);
                }
                DirectoryUpdate::Changes(changes) => directory.apply(&changes),
                DirectoryUpdate::Machine { machine, status } => {
                    directory.machine(&machine, status);
                }
                DirectoryUpdate::Forget(machine) => {
                    directory.forget_machine(&machine);
                }
            }
            let snap = directory.snapshot();
            let names = snap
                .machines
                .iter()
                .map(|machine| machine.name.to_string())
                .collect();
            last = (names, snap.total);
            if ready(&last.0, last.1) {
                return;
            }
        }
    });
    assert!(settled.await.is_ok(), "the directory stays at {last:?}");
}

async fn quick(
    name: Option<&'static str>,
    peers: bool,
) -> (Arc<Inner>, watch::Sender<Option<&'static str>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = ClientConfig::new("discovery-names-test");
    config.local = Endpoint::Tcp(listener.local_addr().unwrap().to_string());
    config.list_interval = Duration::from_millis(20);
    config.discover_interval = Duration::from_millis(20);
    let (named, name) = watch::channel(name);
    named_server(listener, name, peers);
    (ClientSource::new(config).inner, named)
}

/// A machine that stays lost under a name nobody has refuses every plan
/// to delete a session.
#[tokio::test]
async fn a_local_server_has_one_name_in_the_directory() {
    // before it answers at all, and before its tailnet names it
    for (first, before) in [(None, 0), (Some(""), 1)] {
        let (inner, named) = quick(first, false).await;
        let cancel = CancellationToken::new();
        let (out, mut updates) = mpsc::channel(8);
        let task = tokio::spawn(run(inner, cancel.clone(), out));
        let mut directory = crate::directory::Directory::new();
        directory_when(&mut updates, &mut directory, |names, total| {
            names == ["local"] && total == before
        })
        .await;
        named.send_replace(Some("laptop"));
        directory_when(&mut updates, &mut directory, |names, total| {
            names == ["laptop"] && total == 1
        })
        .await;
        cancel.cancel();
        task.await.unwrap();
    }
}

#[tokio::test]
async fn an_unanswered_machine_list_does_not_lose_the_machines() {
    let (inner, _named) = quick(Some("laptop"), true).await;
    assert_eq!(inner.discover(Duration::ZERO).await, None);
    assert!(inner.registry.target("beta").is_some());
    assert_eq!(inner.discover(Duration::ZERO).await, None);
    assert_eq!(inner.registry.target("beta").unwrap().missing_since, None);
}
