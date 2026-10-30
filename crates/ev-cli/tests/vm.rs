//! Offline CLI contract; no model provider or personal server is used.
use std::process::Command;

#[test]
fn vm_help_and_bad_arguments_do_not_start_a_server() {
    let temp = tempfile::tempdir().unwrap();
    for (args, expected) in [
        (vec!["vm", "--help"], 0),
        (vec!["vm"], 2),
        (vec!["vm", "unknown"], 2),
        (vec!["vm", "run"], 2),
        (vec!["vm", "up"], 2),
        (vec!["vm", "doctor", "--bad"], 2),
        (vec!["vm", "shutdown"], 2),
        (vec!["vm", "status", "--remote", "other"], 2),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_ev"))
            .args(&args)
            .env("EV_STATE", temp.path().join("server"))
            .env("EV_HOME", temp.path().join("home"))
            .current_dir(temp.path())
            .output()
            .unwrap();
        #[cfg(target_os = "linux")]
        assert_eq!(
            output.status.code(),
            Some(expected),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        #[cfg(not(target_os = "linux"))]
        {
            let _ = expected;
            assert!(!output.status.success());
        }
        assert!(!temp.path().join("server").exists());
    }
}

#[test]
fn vm_remote_failure_never_starts_the_host_server() {
    let temp = tempfile::tempdir().unwrap();
    let missing = format!("vm:{}", temp.path().join("absent").display());
    let output = Command::new(env!("CARGO_BIN_EXE_ev"))
        .args(["sessions", "--remote", &missing])
        .env("HOME", temp.path())
        .env("EV_STATE", temp.path().join("host-server"))
        .env("EV_HOME", temp.path().join("host-home"))
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!temp.path().join("host-server").exists());
    assert!(!temp.path().join("host-home").exists());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn vm_proxy_supports_requests_and_raw_event_following() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{UnixListener, UnixStream};
    use tokio_util::sync::CancellationToken;
    let temp = tempfile::tempdir().unwrap();
    let client_path = temp.path().join("client.sock");
    let vsock_path = temp.path().join("vsock.sock");
    let incoming = UnixListener::bind(&client_path).unwrap();
    let fake = UnixListener::bind(&vsock_path).unwrap();
    let peer = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut connection, _) = fake.accept().await.unwrap();
            let mut hello = [0; 13];
            connection.read_exact(&mut hello).await.unwrap();
            assert_eq!(&hello, b"CONNECT 8000\n");
            connection.write_all(b"OK 1234\n").await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                assert!(request.len() < 8192);
                request.push(connection.read_u8().await.unwrap());
            }
            let request = String::from_utf8(request).unwrap();
            let body = if request.starts_with("GET /v1/info ") {
                format!("{{\"api\":{},\"build\":\"fixture\"}}", ev_protocol::API)
            } else {
                assert!(request.contains("/events?"));
                "{\"seq\":1,\"type\":\"close\"}\n".into()
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/x-ndjson\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            connection.write_all(response.as_bytes()).await.unwrap();
        }
    });
    let stop = CancellationToken::new();
    let stopped = stop.clone();
    let proxy = tokio::spawn(async move {
        ev_vm::proxy::host(incoming, &vsock_path, stopped)
            .await
            .unwrap();
    });
    let client =
        ev_client::Client::new(ev_client::Endpoint::Socket(client_path.clone()), "vm-test");
    let probe = client.clone();
    assert_eq!(
        tokio::task::spawn_blocking(move || probe.info().unwrap())
            .await
            .unwrap()
            .build,
        "fixture"
    );
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        client.follow_raw("fixture", 0, CancellationToken::new(), |event| async move {
            assert_eq!(event["seq"], 1);
            Ok(std::ops::ControlFlow::Break(()))
        }),
    )
    .await
    .unwrap()
    .unwrap();
    peer.await.unwrap();
    stop.cancel();
    proxy.await.unwrap();
    assert!(UnixStream::connect(client_path).await.is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn vm_status_missing_state_reports_error_without_creating_it() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("missing");
    let output = Command::new(env!("CARGO_BIN_EXE_ev"))
        .args(["vm", "status", "--state"])
        .arg(&state)
        .env("EV_STATE", temp.path().join("server"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(!state.exists());
    assert!(!temp.path().join("server").exists());
}
