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

#[track_caller]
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
        if std::thread::panicking()
            && let Endpoint::Socket(socket) = self.0.endpoint()
            && let Some(state) = socket.parent()
            && let Ok(log) = fs::read_to_string(state.join("server.log"))
        {
            eprintln!("private server diagnostic: {log}");
        }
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
    let forced = command(dir.path())
        .args(["stop", "--force"])
        .output()
        .unwrap();
    assert_eq!(forced.status.code(), Some(2));
    assert!(!dir.path().join("state").exists());
}

fn fixture_provider(root: &Path, answer: &str) -> std::thread::JoinHandle<()> {
    let answer = answer.to_owned();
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
        let first = json!({"choices":[{"index":0,"delta":{"role":"assistant","content":answer},"finish_reason":null}]});
        let sse = format!(
            "data: {first}\n\ndata: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n"
        );
        write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{sse}", sse.len()).unwrap();
    })
}

#[test]
fn scratch_cli_starts_server_runs_streamed_turn_and_stops_without_losing_session() {
    for input in [
        &[
            "ask",
            "--provider",
            "fixture",
            "--model",
            "fixture-model",
            "test prompt",
        ][..],
        &["test", "prompt"][..],
        &[
            "--provider",
            "fixture",
            "--model",
            "fixture-model",
            "test prompt",
        ][..],
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("home")).unwrap();
        fs::create_dir(root.join("codex")).unwrap();
        private_json(
            &root.join("home/settings.json"),
            &json!({"tailscale":false}),
        );
        let provider = fixture_provider(root, "fixture answer");
        let client = Client::new(
            Endpoint::Socket(root.join("state/ev.sock")),
            "test-inspector",
        );
        let _guard = ServerGuard(client.clone());
        let mut ask = command(root);
        ask.env_remove("EV_PROVIDER")
            .env_remove("EV_MODEL")
            .env_remove("EV_EFFORT")
            .stdin(Stdio::null())
            .args(input);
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
}
#[test]
fn desktop_sdk_roundtrips_files_memory_catalog_routines_and_session_metadata() {
    use ev_client::Create;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("home")).unwrap();
    fs::create_dir(root.join("codex")).unwrap();
    fs::create_dir(root.join("work")).unwrap();
    private_json(
        &root.join("home/settings.json"),
        &json!({"tailscale":false}),
    );
    checked(bounded({
        let mut c = command(root);
        c.arg("sessions");
        c
    }));
    let client = Client::new(
        Endpoint::Socket(root.join("state/ev.sock")),
        "desktop-inspector",
    );
    let _guard = ServerGuard(client.clone());
    let cwd = root.join("work");
    fs::write(cwd.join("note.txt"), "before\n").unwrap();
    let session = client
        .create(&Create {
            id: ev_client::new_input_id(),
            cwd: cwd.to_str().unwrap().into(),
            ..Create::default()
        })
        .unwrap();
    client.claim(&session.id).unwrap();
    client
        .set_meta(
            &session.id,
            &ev_protocol::MetaChange {
                title: Some("SDK title".into()),
                ..ev_protocol::MetaChange::default()
            },
        )
        .unwrap();
    assert_eq!(
        client
            .list()
            .unwrap()
            .into_iter()
            .find(|s| s.id == session.id)
            .unwrap()
            .display_title(),
        "SDK title"
    );
    let old = client.file(&session.id, "note.txt").unwrap();
    assert_eq!(old.content, "before\n");
    let saved = client
        .save_file(
            &session.id,
            &ev_protocol::FileContent {
                content: "after\n".into(),
                ..old.clone()
            },
        )
        .unwrap();
    assert_ne!(saved.version, old.version);
    assert!(
        client.save_file(&session.id, &old).is_err(),
        "stale file revision must be refused"
    );
    assert_eq!(
        client.file(&session.id, "note.txt").unwrap().content,
        "after\n"
    );
    assert!(
        client
            .files(&session.id, "")
            .unwrap()
            .entries
            .iter()
            .any(|entry| entry.name == "note.txt")
    );
    assert!(
        client
            .all_files(&session.id)
            .unwrap()
            .files
            .contains(&"note.txt".to_owned())
    );
    assert!(client.file(&session.id, "../home/settings.json").is_err());
    desktop_memory_catalog_routines(&client, &session.id, &cwd);
    desktop_watch_and_provider_settings(&client);
    client.archive(&session.id, false, false).unwrap();
    assert_eq!(
        client
            .list()
            .unwrap()
            .into_iter()
            .find(|s| s.id == session.id)
            .unwrap()
            .status,
        "closed"
    );
    checked(command(root).arg("stop").output().unwrap());
}

fn desktop_memory_catalog_routines(client: &Client, session: &str, cwd: &Path) {
    use ev_client::{FactChange, FactDraft, ProjectDefinition, RoutineSpec, Schedule};
    let fact = client
        .add_fact(&FactDraft {
            level: "machine".into(),
            text: "a durable SDK fact".into(),
            ..FactDraft::default()
        })
        .unwrap();
    let changed = client
        .change_fact(
            &fact.id,
            &FactChange {
                text: Some("changed SDK fact".into()),
                ..FactChange::default()
            },
        )
        .unwrap();
    assert_eq!(changed.text, "changed SDK fact");
    assert!(client.fact_history(&fact.id, "").unwrap().len() >= 2);
    assert!(
        client
            .session_memory(session)
            .unwrap()
            .unwrap()
            .facts
            .iter()
            .any(|f| f.id == fact.id)
    );
    let definition = ProjectDefinition {
        repository: "https://example.com/sdk.git".into(),
        base_branch: "main".into(),
    };
    client.put_project("sdk", &definition, None).unwrap();
    assert!(client.projects().unwrap().iter().any(|p| p.alias == "sdk"));
    assert!(
        client.put_project("sdk", &definition, None).is_err(),
        "catalog create must not overwrite an existing alias"
    );
    client.remove_project("sdk", &definition).unwrap();
    let routine = client
        .put_routine(&RoutineSpec {
            id: ev_client::new_input_id(),
            name: "SDK routine".into(),
            prompt: "scratch only".into(),
            cwd: cwd.to_str().unwrap().into(),
            schedule: Schedule {
                every: "24h".into(),
                ..Schedule::default()
            },
            enabled: false,
            ..RoutineSpec::default()
        })
        .unwrap();
    assert!(
        client
            .routines()
            .unwrap()
            .unwrap()
            .iter()
            .any(|r| r.id == routine.id)
    );
    client.delete_routine(&routine.id).unwrap();
    assert_eq!(
        client.routines().unwrap().unwrap(),
        Vec::<ev_client::Routine>::new()
    );
}

fn desktop_watch_and_provider_settings(client: &Client) {
    use std::ops::ControlFlow;
    let mut snapshot = false;
    client
        .follow_notifications(|signal| {
            snapshot = matches!(signal, ev_client::NotifySignal::Snapshot(_));
            ControlFlow::Break(())
        })
        .unwrap();
    assert!(snapshot);
    client.read_notifications(&[], true).unwrap();
    let mut sequence = 0;
    client
        .watch_memory(0, |version| {
            sequence = version.seq;
            ControlFlow::Break(())
        })
        .unwrap();
    assert!(sequence > 0);
    let settings = client
        .provider_settings()
        .unwrap()
        .expect("Rust provider settings API");
    let mut defaults = settings.effective;
    defaults.dictation.enabled = !defaults.dictation.enabled;
    let changed = client
        .put_provider_defaults(&settings.revision, &defaults)
        .unwrap();
    assert_eq!(
        changed.effective.dictation.enabled,
        defaults.dictation.enabled
    );
    assert!(
        client
            .put_provider_defaults(&settings.revision, &defaults)
            .is_err(),
        "stale settings cannot overwrite a newer revision"
    );
}

#[test]
fn enabled_annotations_are_recorded_by_the_backend_and_plain_in_cli_answers() {
    use std::ops::ControlFlow;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("home")).unwrap();
    fs::create_dir(root.join("codex")).unwrap();
    private_json(
        &root.join("home/settings.json"),
        &json!({"tailscale":false,"annotations":true}),
    );
    let annotated = "Answer [uncertain](ev:unsure \"fixture\").";
    let provider = fixture_provider(root, annotated);
    let client = Client::new(
        Endpoint::Socket(root.join("state/ev.sock")),
        "annotation-inspector",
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
    let output = checked(bounded(ask));
    provider.join().unwrap();
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        "Answer uncertain."
    );
    let session = client.list().unwrap().remove(0);
    let mut recorded = None;
    client
        .follow(&session.id, 0, |signal| match signal {
            ev_client::Signal::Event(event) if event.kind == "live" => ControlFlow::Break(()),
            ev_client::Signal::Event(event) => {
                if let Some(message) = event.message
                    && message.role == "assistant"
                {
                    recorded = Some(message);
                }
                ControlFlow::Continue(())
            }
            _ => ControlFlow::Continue(()),
        })
        .unwrap();
    let recorded = recorded.expect("durable annotated assistant message");
    assert_eq!(recorded.text, annotated);
    assert_eq!(recorded.marks.len(), 1);
    assert_eq!(recorded.marks[0].kind, "unsure");
    checked(command(root).arg("stop").output().unwrap());
}

#[test]
fn explicit_blank_cli_creates_without_git_and_retains_owned_scratch() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("home")).unwrap();
    fs::create_dir(root.join("codex")).unwrap();
    private_json(
        &root.join("home/settings.json"),
        &json!({"tailscale":false}),
    );
    let provider = fixture_provider(root, "blank answer");
    let client = Client::new(
        Endpoint::Socket(root.join("state/ev.sock")),
        "blank-inspector",
    );
    let _guard = ServerGuard(client.clone());
    let mut ask = command(root);
    ask.env_remove("EV_PROVIDER")
        .env_remove("EV_MODEL")
        .env_remove("EV_EFFORT")
        .stdin(Stdio::null())
        .args(["--blank", "test prompt"]);
    let output = checked(bounded(ask));
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        "blank answer"
    );
    provider.join().unwrap();
    let sessions = client.list().unwrap();
    assert_eq!(sessions.len(), 1);
    let session = &sessions[0];
    let binding = session.owned_workspace.as_ref().unwrap();
    assert_eq!(binding.owner, session.id);
    assert_eq!(binding.root, session.cwd);
    assert!(!Path::new(&session.cwd).join(".git").exists());
    let scratch = Path::new(&session.cwd).join("notes.txt");
    fs::write(&scratch, "keep scratch").unwrap();
    client.claim(&session.id).unwrap();
    client.close(&session.id).unwrap();
    assert_eq!(fs::read_to_string(scratch).unwrap(), "keep scratch");
    assert!(client.delete_session(&session.id, false, false).is_err());
    assert!(
        client
            .list()
            .unwrap()
            .into_iter()
            .find(|entry| entry.id == session.id)
            .unwrap()
            .owned_workspace_retained
    );
    assert_eq!(
        client
            .list()
            .unwrap()
            .into_iter()
            .find(|entry| entry.id == session.id)
            .unwrap()
            .owned_workspace,
        session.owned_workspace
    );
}

fn run_cli(root: &Path, args: &[&str]) -> Output {
    let mut c = command(root);
    c.args(args);
    checked(bounded(c))
}

fn register_cli_source(root: &Path) {
    run_cli(
        root,
        &[
            "git-sources",
            "create",
            "fixture",
            "--remote",
            "local",
            "--alias",
            "fixture",
            "--endpoint",
            "https://127.0.0.1:9/repo.git",
            "--default-branch",
            "main",
        ],
    );
}

#[test]
fn workspace_cli_persists_identity_and_inspects_retained_cancellation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("home")).unwrap();
    private_json(
        &root.join("home/settings.json"),
        &json!({"tailscale":false}),
    );
    let no_server = command(root)
        .args(["git-sources", "list"])
        .output()
        .unwrap();
    assert!(!no_server.status.success());
    register_cli_source(root);
    let client = Client::new(
        Endpoint::Socket(root.join("state/ev.sock")),
        "workspace-inspector",
    );
    let _guard = ServerGuard(client.clone());
    let session = client
        .create(&ev_client::Create {
            id: "abcdabcdabcdabcdabcdabcdabcdabcd".into(),
            blank: true,
            permissions: "full-access".into(),
            ..Default::default()
        })
        .unwrap();
    fs::write(Path::new(&session.cwd).join("notes"), "scratch").unwrap();
    let attach = [
        "workspace",
        "attach",
        &session.id,
        "--remote",
        "local",
        "--operation",
        "stable",
        "--source",
        "fixture",
        "--source-revision",
        "1",
        "--path",
        "api",
    ];
    run_cli(root, &attach);
    let saved = fs::read(root.join("state/attachment-requests/stable.json")).unwrap();
    run_cli(root, &attach);
    assert_eq!(
        fs::read(root.join("state/attachment-requests/stable.json")).unwrap(),
        saved
    );
    let mut changed = attach;
    changed[changed.len() - 1] = "other";
    let rejected = command(root).args(changed).output().unwrap();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("different request"));
    run_cli(
        root,
        &[
            "workspace",
            "operation",
            "cancel",
            &session.id,
            "stable",
            "--remote",
            "local",
        ],
    );
    let output = run_cli(
        root,
        &[
            "workspace",
            "operation",
            "get",
            &session.id,
            "stable",
            "--remote",
            "local",
        ],
    );
    let operation: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(operation["phase"], "canceled");
    client.claim(&session.id).unwrap();
    client.close(&session.id).unwrap();
    let output = run_cli(
        root,
        &["workspace", "inspect", &session.id, "--remote", "local"],
    );
    let inspection: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(inspection["retained"], true);
    assert_eq!(inspection["operation"]["phase"], "canceled");
    assert_eq!(
        fs::read_to_string(Path::new(&session.cwd).join("notes")).unwrap(),
        "scratch"
    );
}
