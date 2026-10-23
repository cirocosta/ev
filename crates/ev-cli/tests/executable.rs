use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use ev_client::{Client, Endpoint};
use serde_json::{Value, json};

fn command(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ev"));
    command
        .current_dir(root)
        .env("HOME", root)
        .env("EV_STATE", root.join("state"))
        .env("EV_HOME", root.join("home"))
        .env("CODEX_HOME", root.join("codex"));
    command
}

fn checked(output: Output) -> Output {
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn bounded(mut command: Command) -> Output {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            let output = child.wait_with_output().unwrap();
            panic!(
                "command timed out: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

fn private_json(path: &Path, value: &Value) {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .unwrap();
    serde_json::to_writer(&mut file, value).unwrap();
}

struct ServerGuard(Client);
impl Drop for ServerGuard {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}

#[test]
fn offline_help_version_and_invalid_host_flags_do_not_start_a_server() {
    let dir = tempfile::tempdir().unwrap();
    let output = checked(command(dir.path()).arg("--version").output().unwrap());
    assert!(String::from_utf8_lossy(&output.stdout).starts_with("ev "));
    checked(command(dir.path()).arg("help").output().unwrap());
    let invalid = command(dir.path())
        .args(["stop", "--remote", "wrong"])
        .output()
        .unwrap();
    assert_eq!(invalid.status.code(), Some(2));
    assert!(!dir.path().join("state").exists());
}

fn fixture_provider(root: &Path) -> std::thread::JoinHandle<()> {
    let fixture = TcpListener::bind("127.0.0.1:0").unwrap();
    fixture.set_nonblocking(true).unwrap();
    let url = format!("http://{}/v1", fixture.local_addr().unwrap());
    private_json(
        &root.join("home/providers.json"),
        &json!({
            "connections":[{"id":"fixture","name":"Fixture","adapter":"chat","base_url":url,"models":["fixture-model"]}],
            "defaults":{"work":{"connection":"fixture","model":"fixture-model","enabled":true}}
        }),
    );
    private_json(
        &root.join("home/provider-fixture-auth.json"),
        &json!({"source":"key","adapter":"chat","destination":url,"key":"fixture-secret"}),
    );
    std::thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(30);
        let (mut socket, _) = loop {
            match fixture.accept() {
                Ok(connection) => break connection,
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < until =>
                {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(error) => panic!("fixture provider never received a request: {error}"),
            }
        };
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(socket.try_clone().unwrap());
        let mut headers = String::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            headers.push_str(&line);
            if line == "\r\n" {
                break;
            }
        }
        assert!(headers.starts_with("POST /v1/chat/completions HTTP/1.1"));
        assert!(
            headers
                .to_ascii_lowercase()
                .contains("authorization: bearer fixture-secret")
        );
        let length = headers
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length: ")
                    .and_then(|value| value.parse::<usize>().ok())
            })
            .unwrap();
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["model"], "fixture-model");
        assert!(
            body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|message| message["role"] == "user" && message["content"] == "test prompt")
        );
        let sse = "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"fixture answer\"},\"finish_reason\":null}]}\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
        write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{sse}", sse.len()).unwrap();
    })
}

#[test]
fn scratch_cli_starts_server_runs_streamed_turn_and_stops_without_losing_session() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("home")).unwrap();
    fs::create_dir(root.join("codex")).unwrap();
    private_json(
        &root.join("home/settings.json"),
        &json!({"tailscale":false}),
    );
    let provider = fixture_provider(root);
    let client = Client::new(
        Endpoint::Socket(root.join("state/ev.sock")),
        "test-inspector",
    );
    let _guard = ServerGuard(client.clone());
    let mut ask = command(root);
    ask.args([
        "ask",
        "--provider",
        "fixture",
        "--model",
        "fixture-model",
        "test prompt",
    ]);
    let answer = checked(bounded(ask));
    assert_eq!(
        String::from_utf8(answer.stdout).unwrap().trim(),
        "fixture answer"
    );
    provider.join().unwrap();
    let sessions = client.list().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].status, "idle");
    let listed = checked(
        command(root)
            .args(["sessions", "--status", "idle", "--top-level"])
            .output()
            .unwrap(),
    );
    assert!(String::from_utf8_lossy(&listed.stdout).contains(&sessions[0].id));
    checked(command(root).arg("stop").output().unwrap());
    assert!(
        root.join("state/sessions")
            .read_dir()
            .unwrap()
            .next()
            .is_some()
    );
    assert!(!root.join("state/ev.sock").exists());
}
