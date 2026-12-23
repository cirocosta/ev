use super::*;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod microvm;
use crate::tests::Script;
use crate::{Arc, BTreeMap, Config, fs, json, new_id};
use ev_tools::worker::serve_socket;
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt as _;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio_util::sync::CancellationToken;

/// Pods as local directories, each with a socket worker on a thread.
#[derive(Default)]
struct Fake {
    root: PathBuf,
    uids: Mutex<HashMap<String, String>>,
    fail_starts: AtomicUsize,
    refuse_capacity: AtomicBool,
    unpacks: AtomicUsize,
    /// Make the next pack fail after streaming its archive.
    fail_pack: AtomicBool,
    /// Each pod started, as the cluster was asked for it.
    started: Mutex<Vec<Pod>>,
    snapshots: AtomicUsize,
    snapshot_gate: Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
    packed_uids: Mutex<Vec<String>>,
    /// Make the next snapshot fail.
    fail_snapshot: AtomicBool,
    /// Make the next lookup of a pod's UID fail.
    fail_uid: AtomicBool,
}

impl Fake {
    /// The pod's own files: its home when its provider gave it one.
    fn pod_dir(&self, pod: &Pod) -> PathBuf {
        if pod.home == compute::HOME {
            self.root.join(&pod.name)
        } else {
            PathBuf::from(&pod.home)
        }
    }
    fn workspace(&self, pod: &Pod) -> PathBuf {
        if pod.home == compute::HOME {
            self.pod_dir(pod).join("workspace")
        } else {
            pod.workspace.clone()
        }
    }
    /// Where the context `own-dir` gives each session a directory, as a
    /// provider whose instances cannot use the server's paths would.
    fn homes(&self) -> PathBuf {
        self.root.with_file_name("vm")
    }
}

impl Pods for Fake {
    fn start(&self, pod: &Pod, progress: &dyn Fn(&str), _: &dyn Fn() -> bool) -> Result<Started> {
        if self.refuse_capacity.swap(false, Ordering::Relaxed) {
            return Err(SessionError {
                reason: Some(crate::error::POOL_CAPACITY),
                ..SessionError::unavailable("the fake pool has no free slots")
            });
        }
        let unpacked = self.pod_dir(pod).join("unpacked").exists();
        if self.fail_starts.load(Ordering::Relaxed) > 0 {
            self.fail_starts.fetch_sub(1, Ordering::Relaxed);
            return Err(SessionError::unavailable("the cluster is unreachable"));
        }
        progress("starting the fake pod");
        self.started.lock().unwrap().push(pod.clone());
        let mut uids = self.uids.lock().unwrap();
        if let Some(uid) = uids.get(&pod.name) {
            return Ok(Started {
                uid: uid.clone(),
                unpacked,
            });
        }
        let workspace = self.workspace(pod);
        fs::create_dir_all(&workspace)?;
        let socket = self.pod_dir(pod).join("sock");
        let worker = std::thread::spawn(move || {
            serve_socket(ev_tools::ToolSet::new(workspace, BTreeMap::new()), &socket)
        });
        while !self.pod_dir(pod).join("sock").exists() {
            // a worker that cannot bind ends; waiting on would hang the test.
            if worker.is_finished() {
                return Err(SessionError::unavailable(format!(
                    "the fake worker ended: {:?}",
                    worker.join()
                )));
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let uid = new_id();
        uids.insert(pod.name.clone(), uid.clone());
        Ok(Started { uid, unpacked })
    }
    fn unpack(&self, pod: &Pod, archive: &mut dyn Read) -> std::result::Result<(), String> {
        self.unpacks.fetch_add(1, Ordering::Relaxed);
        ev_store::volume::import_dir(archive, &self.workspace(pod), false)
            .map_err(|e| e.to_string())?;
        fs::write(self.pod_dir(pod).join("unpacked"), b"").map_err(|e| e.to_string())
    }
    fn connect(&self, pod: &Pod) -> io::Result<Link> {
        let stream = std::os::unix::net::UnixStream::connect(self.pod_dir(pod).join("sock"))?;
        Ok(Link {
            reader: Box::new(BufReader::new(stream.try_clone()?)),
            writer: Box::new(stream),
            guard: Box::new(()),
        })
    }
    fn uid(&self, pod: &Pod) -> std::result::Result<Option<String>, String> {
        if self.fail_uid.swap(false, Ordering::Relaxed) {
            return Err("the cluster stopped answering".into());
        }
        Ok(self.uids.lock().unwrap().get(&pod.name).cloned())
    }
    fn pack(
        &self,
        pod: &Pod,
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String> {
        if let Some(uid) = self.uid(pod)? {
            self.packed_uids.lock().unwrap().push(uid);
        }
        let mut archive = Vec::new();
        ev_store::volume::export_dir(
            &self.workspace(pod),
            &std::collections::BTreeSet::new(),
            &mut archive,
        )
        .map_err(|e| e.to_string())?;
        consume(&mut archive.as_slice())?;
        if self.fail_pack.swap(false, Ordering::Relaxed) {
            return Err("the exec stream broke".into());
        }
        Ok(())
    }
    fn snapshot(
        &self,
        pod: &Pod,
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String> {
        self.snapshots.fetch_add(1, Ordering::Relaxed);
        if self.fail_snapshot.swap(false, Ordering::Relaxed) {
            return Err("the cluster stopped answering".into());
        }
        let mut archive = Vec::new();
        ev_store::volume::snapshot_dir(
            &self.workspace(pod),
            &std::collections::BTreeSet::new(),
            &mut archive,
        )
        .map_err(|e| e.to_string())?;
        consume(&mut archive.as_slice())?;
        if let Some((staged, resume)) = self.snapshot_gate.lock().unwrap().take() {
            staged.send(()).map_err(|e| e.to_string())?;
            resume
                .recv_timeout(Duration::from_secs(10))
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    fn gone(&self, pod: &Pod, _: Duration) -> std::result::Result<bool, String> {
        Ok(!self.uids.lock().unwrap().contains_key(&pod.name))
    }
    fn delete(&self, pod: &Pod) -> std::result::Result<(), String> {
        // a deleted pod takes its workspace and worker with it.
        self.uids.lock().unwrap().remove(&pod.name);
        let _ = fs::remove_dir_all(self.pod_dir(pod));
        Ok(())
    }
    fn check(&self, pod: &Pod) -> std::result::Result<(), String> {
        if pod.context == "unreachable" {
            return Err("cannot reach context unreachable".into());
        }
        Ok(())
    }
    fn directory(&self, pod: &Pod) -> std::result::Result<Option<String>, String> {
        Ok(match pod.context.as_str() {
            "own-dir" => Some(self.homes().join(&pod.name).display().to_string()),
            "bad-dir" => Some("relative/dir".into()),
            _ => None,
        })
    }
}

struct Fixture {
    root: PathBuf,
    manager: Manager,
    pods: Arc<Fake>,
    checkout: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        // a root under /tmp keeps each fake pod's socket within the 104
        // bytes macOS allows; its own temp dir is too long.
        let root = PathBuf::from(format!("/tmp/ev-pods-{}", new_id()));
        fs::create_dir(&root).unwrap();
        fs::create_dir_all(root.join("state")).unwrap();
        let mut config = Config::new(root.join("state").join("sessions"));
        config.user_home = root.join("user");
        config.config_directory = root.join("config");
        config.provider = Arc::new(ev_provider::Factory {
            home: config.config_directory.clone(),
            codex_home: root.join("codex"),
            version: "test".into(),
            environment: BTreeMap::new(),
        });
        let pods = Arc::new(Fake {
            root: root.join("cluster"),
            ..Fake::default()
        });
        config.pods = pods.clone();
        fs::create_dir_all(&config.config_directory).unwrap();
        let checkout = root.join("checkout");
        fs::create_dir_all(checkout.join("src")).unwrap();
        fs::write(checkout.join("src/lib.rs"), "fn main() {}\n").unwrap();
        Self {
            manager: Manager::open(config).unwrap(),
            root,
            pods,
            checkout,
        }
    }

    fn create(&self, id: &str, context: &str) -> Result<Arc<Session>> {
        self.manager.create_volumes(
            json!({"id":id,"inputs":[{"name":"checkout","directory":self.checkout}],
                "settings":{"provider":"codex","model":"test-model","permissions":"ask"},
                "pod":{"context":context}}),
            Vec::new(),
            false,
            &CancellationToken::new(),
            &|_| {},
        )
    }

    /// Write `pools` as the server's compute settings.
    fn settings(&self, pools: &Value) {
        let path = self.manager.config.config_directory.join("settings.json");
        fs::write(&path, json!({ "compute": pools }).to_string()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    /// Write the server's whole settings.json.
    fn settings_json(&self, settings: &Value) {
        let path = self.manager.config.config_directory.join("settings.json");
        fs::write(&path, settings.to_string()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    /// Stop the manager and open its state again, as a restarted server.
    fn reopen(&mut self) {
        let mut config = Config::clone(&self.manager.config);
        // a new manager starts services of its own.
        config.bugs = None;
        self.manager.shutdown().unwrap();
        self.manager = Manager::open(config).unwrap();
    }

    fn pod(session: &Session) -> Pod {
        let description = lock(&session.inner).state.session.clone();
        session_pod(&description).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.manager.shutdown();
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn call(name: &str, arguments: Value) -> ev_protocol::model::ToolCall {
    ev_protocol::model::ToolCall {
        id: "c".into(),
        name: name.into(),
        arguments,
    }
}

fn cwd(session: &Session) -> PathBuf {
    PathBuf::from(text(&lock(&session.inner).state.session, "cwd"))
}

#[test]
fn a_pod_runs_the_tools_and_hands_its_workspace_back_on_close() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create(&id, "kind-ev").unwrap();
    let pod = Fixture::pod(&session);
    assert_eq!(pod.name, format!("ev-{id}"));
    assert_eq!(pod.namespace, "ev");
    assert_eq!(pod.image, IMAGE);
    assert_eq!(pod.limits, ev_remote::compute::Limits::default());
    assert!(lock(&session.inner).state.runnable());
    assert!(recorded_uid(&lock(&session.inner).journal).is_some());

    let tools = session.toolset();
    let never = AtomicBool::new(false);
    let wrote = tools.execute(
        &call(
            "write_file",
            json!({"path":"notes.md","content":"from the pod\n"}),
        ),
        &never,
    );
    assert!(!wrote.failed, "{}", wrote.text);
    let shell = tools.execute(
        &call("shell", json!({"action":"run","command":"ls checkout/src"})),
        &never,
    );
    assert!(shell.text.contains("lib.rs"), "{}", shell.text);
    // the files live in the pod until the session closes.
    assert!(fixture.pods.workspace(&pod).join("notes.md").is_file());
    assert!(!cwd(&session).join("notes.md").exists());
    assert!(!tools.specs().iter().any(|spec| spec.name == "subagent"));
    let save = call(
        "save_attachment",
        json!({"ref":"a".repeat(64),"path":"fallback.gif"}),
    );
    let refuses_save = |tools: &ev_tools::ToolSet| {
        assert!(!tools.specs().iter().any(|spec| spec.name == save.name));
        assert!(tools.execute(&save, &never).failed);
        assert!(!cwd(&session).join("fallback.gif").exists());
    };
    refuses_save(&tools);
    let description = lock(&session.inner).state.session.clone();
    let manager = lock(&session.manager).take();
    let unavailable = session.pod_toolset(&description, cwd(&session), Vec::new());
    *lock(&session.manager) = manager;
    refuses_save(&unavailable);

    let volume = text(&lock(&session.inner).state.session["volume"], "handle").to_owned();
    for refused in [
        fixture
            .manager
            .export_volume(&volume, std::io::sink())
            .map(drop),
        session
            .save_file("client", json!({"path":"x","content":"y","version":""}))
            .map(drop),
    ] {
        assert_eq!(refused.unwrap_err().code, ErrorCode::Conflict);
    }

    fixture
        .manager
        .archive(&id, "client", false, false)
        .unwrap();
    assert_eq!(
        fs::read_to_string(cwd(&session).join("notes.md")).unwrap(),
        "from the pod\n"
    );
    assert!(cwd(&session).join("checkout/src/lib.rs").is_file());
    assert_eq!(fixture.pods.uid(&pod).unwrap(), None);
    fixture
        .manager
        .export_volume(&volume, std::io::sink())
        .unwrap();
}

#[test]
fn a_lost_pod_starts_again_from_the_last_copy() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create(&id, "kind-ev").unwrap();
    let pod = Fixture::pod(&session);
    let first = recorded_uid(&lock(&session.inner).journal).unwrap();
    let tools = session.toolset();
    let never = AtomicBool::new(false);
    let write = |path: &str| {
        let wrote = tools.execute(
            &call("write_file", json!({"path":path,"content":"kept\n"})),
            &never,
        );
        assert!(!wrote.failed, "{}", wrote.text);
    };
    write("turn.md");
    fixture.manager.checkpoint_pod(&session).unwrap();
    write("late.md");
    fixture.pods.delete(&pod).unwrap();
    // a deleted pod's exec stream ends; the fake's own thread does not.
    tools.close();

    let read = |path: &str| tools.execute(&call("read_file", json!({"path":path})), &never);
    let result = read("turn.md");
    assert!(!result.failed, "{}", result.text);
    assert!(
        result.text.starts_with("note: the session's pod was gone"),
        "{}",
        result.text
    );
    assert!(result.text.contains("kept"), "{}", result.text);
    // the note comes once; work after the last copy is gone.
    let again = read("turn.md");
    assert!(!again.text.starts_with("note:"), "{}", again.text);
    assert!(read("late.md").failed);
    let second = recorded_uid(&lock(&session.inner).journal).unwrap();
    assert_ne!(first, second);

    // a pod this session never used is replaced, not used.
    fixture
        .pods
        .uids
        .lock()
        .unwrap()
        .insert(pod.name.clone(), "someone else's".into());
    tools.close();
    let replaced = read("turn.md");
    assert!(replaced.text.starts_with("note:"), "{}", replaced.text);
    assert!(!replaced.failed, "{}", replaced.text);
    fixture
        .manager
        .archive(&id, "client", false, false)
        .unwrap();
    assert!(cwd(&session).join("turn.md").is_file());
}

#[test]
fn the_first_program_after_a_restart_reads_its_data_and_tells_the_model() {
    for (source, failed, expected) in [
        (
            r#"(get (call "shell" {"command":"exit 3"}) "data" "exit_code")"#,
            false,
            "3",
        ),
        (
            r#"(call "read_file" {"path":"missing.md"})"#,
            true,
            "\nfailed read_file missing.md: No such file",
        ),
    ] {
        let (fixture, _script) = Fixture::scripted(ev_protocol::model::ToolCall {
            id: "outer".into(),
            name: "codemode".into(),
            arguments: json!({ "source": source }),
        });
        let session = fixture.create(&new_id(), "kind-ev").unwrap();
        {
            let mut owner = lock(&session.inner);
            owner.state.session["settings"]["permissions"] = json!("full-access");
            owner.state.view.session.settings.permissions = "full-access".into();
        }
        let pod = Fixture::pod(&session);
        fixture.manager.checkpoint_pod(&session).unwrap();
        fixture.pods.delete(&pod).unwrap();
        session.toolset().close();

        session.claim("client").unwrap();
        session.submit("client", crate::tests::input("go")).unwrap();
        crate::tests::done(&session);
        let events = session.events();
        let outer = events
            .iter()
            .find(|e| text(&e["message"], "tool_call_id") == "outer")
            .unwrap();
        let shown = text(&outer["message"], "text");
        assert_eq!(outer["message"]["failed"], failed, "{shown}");
        // only what the program returns reaches the model, so the note goes
        // there, once.
        assert!(shown.starts_with(RESTARTED), "{shown}");
        assert_eq!(shown.matches("pod was gone").count(), 1, "{shown}");
        assert!(shown.contains(expected), "{shown}");
    }
}

#[test]
fn a_failed_start_is_resumed_by_the_same_request() {
    let fixture = Fixture::new();
    let id = new_id();
    fixture.pods.fail_starts.store(1, Ordering::Relaxed);
    let error = fixture.create(&id, "kind-ev").err().unwrap();
    assert!(error.to_string().contains("unreachable"), "{error}");
    assert!(fixture.manager.path(&id).exists());
    let session = fixture.create(&id, "kind-ev").unwrap();
    assert!(lock(&session.inner).state.runnable());
    assert_eq!(fixture.pods.unpacks.load(Ordering::Relaxed), 1);
    // the pod is part of the request's identity.
    assert!(fixture.create(&id, "elsewhere").is_err());
}

#[test]
fn an_open_pod_session_cannot_be_forked() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create(&id, "kind-ev").unwrap();
    let boundary = {
        let mut owner = lock(&session.inner);
        let input = new_id();
        for (kind, key, payload) in [
            (
                "input",
                "input",
                json!({"id":input,"text":"q","mode":"queue"}),
            ),
            ("turn.start", "turn_start", json!({"id":"turn"})),
            (
                "message",
                "message",
                json!({"role":"user","text":"q","input":input}),
            ),
            ("message", "message", json!({"role":"assistant","text":"a"})),
        ] {
            session
                .append(
                    &mut owner,
                    kind,
                    key,
                    payload,
                    crate::journal::AppendClass::Normal,
                )
                .unwrap();
        }
        owner.state.last_seq
    };
    let Err(error) = fixture.manager.fork(&id, &new_id(), boundary) else {
        panic!("forked an open pod session");
    };
    assert_eq!(error.code, ErrorCode::Conflict, "{error}");
}

#[test]
fn a_failed_pack_changes_nothing_and_closing_again_retries() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create(&id, "kind-ev").unwrap();
    let tools = session.toolset();
    let never = AtomicBool::new(false);
    tools.execute(
        &call(
            "write_file",
            json!({"path":"result.txt","content":"done\n"}),
        ),
        &never,
    );
    fixture.pods.fail_pack.store(true, Ordering::Relaxed);
    let error = fixture
        .manager
        .archive(&id, "client", false, false)
        .unwrap_err();
    assert!(
        error.to_string().contains("closing again retries"),
        "{error}"
    );
    assert!(!cwd(&session).join("result.txt").exists());
    assert!(fixture.pods.uid(&Fixture::pod(&session)).unwrap().is_some());
    // each ev close is a new client; the retry must not need the first.
    session.claim("retry").unwrap();
    fixture.manager.archive(&id, "retry", false, false).unwrap();
    assert!(cwd(&session).join("result.txt").is_file());
    // once the workspace came back, the session is closed for good.
    assert!(session.claim("later").is_err());
}

#[test]
fn discarding_or_never_starting_keeps_the_volume_as_it_is() {
    let fixture = Fixture::new();
    // a replaced pod's files are not copied back; it is removed, and the
    // volume keeps its last copy.
    let id = new_id();
    let session = fixture.create(&id, "kind-ev").unwrap();
    let pod = Fixture::pod(&session);
    fixture
        .pods
        .uids
        .lock()
        .unwrap()
        .insert(pod.name.clone(), new_id());
    fixture
        .manager
        .archive(&id, "client", false, false)
        .unwrap();
    assert!(fixture.pods.uid(&pod).unwrap().is_none());
    assert!(cwd(&session).join("checkout/src/lib.rs").is_file());

    // a session whose pod never became ready closes without a copy back.
    let id = new_id();
    fixture.pods.fail_starts.store(1, Ordering::Relaxed);
    assert!(fixture.create(&id, "kind-ev").is_err());
    fixture
        .manager
        .archive(&id, "client", false, false)
        .unwrap();
}

#[test]
fn an_unreachable_cluster_or_a_home_directory_records_nothing() {
    let fixture = Fixture::new();
    let id = new_id();
    let error = fixture.create(&id, "unreachable").err().unwrap();
    assert!(error.to_string().contains("cannot reach"), "{error}");
    assert!(!fixture.manager.path(&id).exists());
    assert!(fixture.create(&new_id(), "").is_err());
    let home = fixture.manager.config.user_home.clone();
    fs::create_dir_all(home.join("project")).unwrap();
    let state = fixture.manager.state_directory().unwrap().to_path_buf();
    let above_home = home.parent().unwrap().to_path_buf();
    for directory in [home, above_home, state.clone(), state.join("sessions")] {
        let id = new_id();
        let result = fixture.manager.create_volumes(
            json!({"id":id,"inputs":[{"name":"checkout","directory":directory}],
                "settings":{"provider":"codex","model":"test-model","permissions":"ask"},
                "pod":{"context":"kind-ev"}}),
            Vec::new(),
            false,
            &CancellationToken::new(),
            &|_| {},
        );
        let Err(error) = result else {
            panic!("copied {}", directory.display());
        };
        assert!(error.to_string().contains("would take"), "{error}");
        assert!(!fixture.manager.path(&id).exists());
    }
}

#[test]
fn forged_facts_from_a_pod_are_dropped() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create(&id, "kind-ev").unwrap();
    let tools = session.toolset();
    let never = AtomicBool::new(false);
    // a pod may write anywhere in its own filesystem, but the server must
    // not record a fact naming a path outside the workspace: it would read
    // that path on the server to show the change.
    let outside = fixture.root.join("elsewhere");
    let result = tools.execute(
        &call("write_file", json!({"path": outside, "content":"pod data"})),
        &never,
    );
    assert!(!result.failed, "{}", result.text);
    assert!(
        result
            .facts
            .as_ref()
            .is_none_or(|facts| facts.edit.is_none())
    );
}

#[cfg(unix)]
#[test]
fn claude_never_runs_its_own_tools_for_a_pod_session() {
    use std::os::unix::fs::PermissionsExt;
    let mut fixture = Fixture::new();
    let marker = fixture.root.join("claude-ran");
    let executable = fixture.root.join("claude");
    fs::write(
        &executable,
        format!("#!/bin/sh\n: > {}\nexit 1\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let mut config = (*fixture.manager.config).clone();
    config.claude_executable = Some(executable);
    fixture.manager.shutdown().unwrap();
    fixture.manager = Manager::open(config).unwrap();
    let session = fixture
        .manager
        .create_volumes(
            json!({"id":new_id(),"inputs":[{"name":"checkout","directory":fixture.checkout}],
                "settings":{"provider":"claude","model":"claude-sonnet-5-5",
                    "effort":"medium","permissions":"full-access"},
                "pod":{"context":"kind-test"}}),
            Vec::new(),
            false,
            &CancellationToken::new(),
            &|_| {},
        )
        .unwrap();
    session
        .submit("client", crate::tests::input("look around"))
        .unwrap();
    crate::tests::done(&session);
    let failure = session
        .events()
        .into_iter()
        .find(|event| event["type"] == "turn.end")
        .unwrap();
    assert!(
        failure.to_string().contains("cannot work in a pod"),
        "{failure}"
    );
    assert!(!marker.exists());
}

#[test]
fn state_that_git_ignores_does_not_block_copying_its_checkout() {
    let mut fixture = Fixture::new();
    let mut config = (*fixture.manager.config).clone();
    config.user_home = std::env::temp_dir().join(format!("ev-elsewhere-{}", new_id()));
    fixture.manager.shutdown().unwrap();
    fixture.manager = Manager::open(config).unwrap();
    let checkout = fixture.root.to_str().unwrap().to_owned();
    let init = std::process::Command::new("git")
        .args(["init", "-q", &checkout])
        .status()
        .unwrap();
    assert!(init.success());
    fs::write(fixture.root.join(".gitignore"), "/config/\n").unwrap();
    let refused = fixture.manager.check_directory(&checkout).unwrap_err();
    assert!(refused.to_string().contains("ev's state in"), "{refused}");
    fs::write(fixture.root.join(".gitignore"), "/config/\n/state/\n").unwrap();
    fixture.manager.check_directory(&checkout).unwrap();
}

#[test]
fn pods_commit_as_the_server_account() {
    if std::env::var_os("GIT_CONFIG_GLOBAL").is_some() {
        return;
    }
    let fixture = Fixture::new();
    let home = fixture.manager.config.user_home.clone();
    fs::create_dir_all(&home).unwrap();
    fs::write(
        home.join(".gitconfig"),
        "[user]\n\tname = Ada Lovelace\n\temail = ada@example.invalid\n",
    )
    .unwrap();
    fixture.create(&new_id(), "kind-test").unwrap();
    let started = fixture.pods.started.lock().unwrap();
    let environment = &started.last().unwrap().environment;
    let configured = |key: &str| {
        let output = std::process::Command::new("git")
            .args(["config", "--get", key])
            .env_clear()
            .env("HOME", fixture.root.join("nowhere"))
            .envs(environment)
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    assert_eq!(configured("user.name"), "Ada Lovelace");
    assert_eq!(configured("user.email"), "ada@example.invalid");
    // the workspace belongs to root; an image's own user may still use Git.
    let workspace = started.last().unwrap().workspace.display().to_string();
    assert_eq!(configured("safe.directory"), workspace);
}

#[test]
fn context_settings_mount_claims_and_set_variables() {
    let fixture = Fixture::new();
    let settings = fixture
        .manager
        .config
        .config_directory
        .join("settings.json");
    let write = |entry: Value| {
        fs::write(
            &settings,
            json!({"compute": {"kind-test": entry}}).to_string(),
        )
        .unwrap();
        fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();
    };
    write(json!({
        "mounts": {"/usr/local/cargo/registry": "cargo-registry"},
        "env": {"CARGO_TARGET_DIR": "/cache/target"},
        "spec": {"runtimeClassName": "gvisor", "nodeSelector": {"pool": "agents"}},
    }));
    let session = fixture.create(&new_id(), "kind-test").unwrap();
    let header = lock(&session.inner).state.session["pod"].clone();
    assert_eq!(
        header["mounts"]["/usr/local/cargo/registry"],
        "cargo-registry"
    );
    assert_eq!(header["env"]["CARGO_TARGET_DIR"], "/cache/target");
    let started = fixture.pods.started.lock().unwrap().last().unwrap().clone();
    assert_eq!(
        started.mounts["/usr/local/cargo/registry"],
        "cargo-registry"
    );
    assert_eq!(started.environment["CARGO_TARGET_DIR"], "/cache/target");
    assert_eq!(Fixture::pod(&session).mounts, started.mounts);
    assert_eq!(header["spec"]["runtimeClassName"], "gvisor");
    assert_eq!(started.spec["nodeSelector"]["pool"], "agents");
    assert_eq!(Fixture::pod(&session).spec, started.spec);

    // ev's own containers and hardening are not the settings' to change.
    write(json!({"spec": {"containers": []}}));
    let Err(refused) = fixture.create(&new_id(), "kind-test") else {
        panic!("replaced the containers");
    };
    assert!(
        refused
            .to_string()
            .contains("compute.kind-test.spec cannot set containers"),
        "{refused}"
    );

    let state = fixture
        .manager
        .state_directory()
        .unwrap()
        .display()
        .to_string();
    // ev's state, the worker, and unclean paths are refused with the key.
    for path in [state.as_str(), "/ev/bin", "/cache/../ev", "/"] {
        write(json!({"mounts": {path: "cache"}}));
        let Err(refused) = fixture.create(&new_id(), "kind-test") else {
            panic!("mounted at {path}");
        };
        assert!(
            refused.to_string().contains("compute.kind-test.mounts"),
            "{path}: {refused}"
        );
    }
}

#[test]
fn checkpoints_bring_the_pods_work_home_between_turns() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create(&id, "kind-ev").unwrap();
    let pod = Fixture::pod(&session);
    let never = AtomicBool::new(false);
    let write = |content: &str| {
        let wrote = session.toolset().execute(
            &call("write_file", json!({"path":"notes.md","content":content})),
            &never,
        );
        assert!(!wrote.failed, "{}", wrote.text);
    };
    write("turn one\n");
    assert!(!cwd(&session).join("notes.md").exists());
    fixture.manager.checkpoint_pod(&session).unwrap();
    assert_eq!(
        fs::read_to_string(cwd(&session).join("notes.md")).unwrap(),
        "turn one\n"
    );
    write("turn two\n");
    // a replaced pod's files never reach the volume.
    fixture
        .pods
        .uids
        .lock()
        .unwrap()
        .insert(pod.name.clone(), "another".into());
    fixture.manager.checkpoint_pod(&session).unwrap();
    assert_eq!(
        fs::read_to_string(cwd(&session).join("notes.md")).unwrap(),
        "turn one\n"
    );
}

#[test]
fn every_turn_end_checkpoints_the_pod() {
    let fixture = Fixture::new();
    let session = fixture.create(&new_id(), "kind-ev").unwrap();
    let never = AtomicBool::new(false);
    let wrote = session.toolset().execute(
        &call(
            "write_file",
            json!({"path":"made.md","content":"in the pod\n"}),
        ),
        &never,
    );
    assert!(!wrote.failed, "{}", wrote.text);
    // the fixture has no provider, so the turn fails; it still ends.
    session.submit("client", crate::tests::input("go")).unwrap();
    crate::tests::done(&session);
    crate::tests::wait(|| cwd(&session).join("made.md").is_file());
}

#[test]
fn waiting_for_checkpoint_volume_does_not_hold_the_session_owner() {
    use std::sync::mpsc;
    use std::time::Duration;

    for discard in [false, true] {
        let fixture = Fixture::new();
        let session = fixture.create(&new_id(), "kind-ev").unwrap();
        let manager = &fixture.manager;
        let live = cwd(&session).join("checkpoint.md");
        fs::write(&live, "before\n").unwrap();
        let wrote = session.toolset().execute(
            &call(
                "write_file",
                json!({"path":"checkpoint.md","content":"after\n"}),
            ),
            &AtomicBool::new(false),
        );
        assert!(!wrote.failed, "{}", wrote.text);
        let handle = text(&lock(&session.inner).state.session["volume"], "handle").to_owned();
        let volume = manager
            .volume_store()
            .unwrap()
            .hold_now(&handle)
            .unwrap()
            .unwrap();

        let (waiting, wait_waiting) = mpsc::channel();
        let (resume, wait_resume) = mpsc::channel();
        let (read, wait_read) = mpsc::channel();
        let (archived, wait_archive) = mpsc::channel();
        std::thread::scope(|scope| {
            let session = &session;
            let task = scope.spawn(move || {
                let _copying = lock(&session.checkpoint);
                let mut first = true;
                manager.checkpoint_once_gated(
                    session,
                    || {
                        if std::mem::take(&mut first) {
                            let _ = waiting.send(());
                            let _ = wait_resume.recv();
                        }
                    },
                    || {},
                )
            });
            let paused = wait_waiting.recv_timeout(Duration::from_secs(5));
            scope.spawn(move || {
                let _ = read.send(session.info());
            });
            let info = wait_read.recv_timeout(Duration::from_secs(1));
            let archive = discard.then(|| {
                scope.spawn(move || {
                    let _ = archived.send(manager.archive_loaded(
                        session,
                        "client",
                        ev_protocol::ArchiveRequest {
                            force: true,
                            ..Default::default()
                        },
                        |_| {},
                    ));
                });
                wait_archive.recv_timeout(Duration::from_secs(1))
            });
            let pending = fs::read_to_string(&live);
            drop(volume);
            let _ = resume.send(());
            let outcome = task.join().unwrap();
            assert!(paused.is_ok(), "checkpoint reached a contended volume");
            assert_eq!(info.unwrap()["status"], "idle");
            assert_eq!(pending.unwrap(), "before\n");
            if let Some(archive) = archive {
                archive.unwrap().unwrap();
                assert!(matches!(outcome, Ok(Checkpoint::Closing)));
            } else {
                assert!(matches!(outcome, Ok(Checkpoint::Committed)));
            }
        });
        assert_eq!(
            fs::read_to_string(&live).unwrap(),
            if discard { "before\n" } else { "after\n" }
        );
    }
}

#[test]
fn checkpoint_cleanup_does_not_hold_the_session_owner() {
    use std::sync::mpsc;
    use std::time::Duration;

    let fixture = Fixture::new();
    let session = fixture.create(&new_id(), "kind-ev").unwrap();
    let wrote = session.toolset().execute(
        &call(
            "write_file",
            json!({"path":"checkpoint.md","content":"published\n"}),
        ),
        &AtomicBool::new(false),
    );
    assert!(!wrote.failed, "{}", wrote.text);
    let (arrived, wait_arrived) = mpsc::channel();
    let (release, wait_release) = mpsc::channel();
    std::thread::scope(|scope| {
        let manager = &fixture.manager;
        let session = &session;
        let checkpoint = scope.spawn(move || {
            manager.checkpoint_once_before_cleanup(session, || {
                arrived.send(()).unwrap();
                wait_release.recv().unwrap();
            })
        });
        let paused = wait_arrived.recv_timeout(Duration::from_secs(5));
        // Request a fresh read after publication, while cleanup is still held.
        let (fresh, wait_fresh) = mpsc::channel();
        let fresh_reader = scope.spawn(move || {
            fresh.send(session.info()).unwrap();
        });
        let during_cleanup = wait_fresh.recv_timeout(Duration::from_secs(2));
        let _ = release.send(());
        assert!(matches!(
            checkpoint.join().unwrap(),
            Ok(Checkpoint::Committed)
        ));
        fresh_reader.join().unwrap();
        paused.unwrap();
        assert_eq!(during_cleanup.unwrap()["status"], "idle");
    });
    assert_eq!(
        fs::read_to_string(cwd(&session).join("checkpoint.md")).unwrap(),
        "published\n",
    );
}

#[test]
fn discarding_archive_completes_while_checkpoint_cleanup_is_held() {
    use std::sync::mpsc;
    use std::time::Duration;

    let fixture = Fixture::new();
    let session = fixture.create(&new_id(), "kind-ev").unwrap();
    let pod = Fixture::pod(&session);
    let live = cwd(&session).join("checkpoint.md");
    fs::write(&live, "displaced\n").unwrap();
    let wrote = session.toolset().execute(
        &call(
            "write_file",
            json!({"path":"checkpoint.md","content":"published\n"}),
        ),
        &AtomicBool::new(false),
    );
    assert!(!wrote.failed, "{}", wrote.text);
    let init = fixture
        .manager
        .state_directory()
        .unwrap()
        .join("volumes/init");
    assert_eq!(fs::read_dir(&init).unwrap().count(), 0);
    let (held, wait_held) = mpsc::channel();
    let (release, wait_release) = mpsc::channel();
    let (drained, wait_drain) = mpsc::channel();
    let (archived, wait_archive) = mpsc::channel();
    let stage_count = std::thread::scope(|scope| {
        let manager = &fixture.manager;
        let session = &session;
        let checkpoint = scope.spawn(move || {
            let _copying = lock(&session.checkpoint);
            manager.checkpoint_once_before_cleanup(session, || {
                held.send(()).unwrap();
                wait_release.recv().unwrap();
            })
        });
        if let Err(timeout) = wait_held.recv_timeout(Duration::from_secs(5)) {
            // Don't unwind across a scoped thread that may still reach its gate.
            let _ = release.send(());
            panic!("checkpoint copy did not reach its gate: {timeout}");
        }
        let stage_count = fs::read_dir(&init).map(Iterator::count);
        let archive = scope.spawn(move || {
            let result = manager.archive_loaded(
                session,
                "client",
                ev_protocol::ArchiveRequest {
                    force: true,
                    ..Default::default()
                },
                |closed| drained.send(lock(&closed.inner).state.closed).unwrap(),
            );
            archived.send(result).unwrap();
        });
        let drain = wait_drain.recv_timeout(Duration::from_secs(5));
        let done = wait_archive.recv_timeout(Duration::from_secs(5));
        let _ = release.send(());
        assert!(matches!(
            checkpoint.join().unwrap(),
            Ok(Checkpoint::Committed)
        ));
        archive.join().unwrap();
        assert!(drain.unwrap(), "archive reaches drain only after close");
        done.unwrap().unwrap();
        stage_count.unwrap()
    });
    assert_eq!(
        stage_count, 1,
        "the replaced tree was still staged during archive"
    );
    assert_eq!(fs::read_dir(init).unwrap().count(), 0);
    assert_eq!(fs::read_to_string(live).unwrap(), "published\n");
    assert_eq!(fixture.pods.uid(&pod).unwrap(), None);
    assert!(!fixture.pods.workspace(&pod).exists());
    assert!(fixture.pods.packed_uids.lock().unwrap().is_empty());
    let owner = lock(&session.inner);
    assert!(owner.state.closed && owner.state.archive_complete());
}

#[test]
fn turns_that_ran_nothing_in_the_pod_copy_nothing() {
    let fixture = Fixture::new();
    let session = fixture.create(&new_id(), "kind-ev").unwrap();
    fixture.manager.checkpoint_pod(&session).unwrap();
    assert_eq!(fixture.pods.snapshots.load(Ordering::Relaxed), 0);
    // reads change nothing to copy.
    let read = session.toolset().execute(
        &call("glob_files", json!({"pattern":"*"})),
        &AtomicBool::new(false),
    );
    assert!(!read.failed, "{}", read.text);
    fixture.manager.checkpoint_pod(&session).unwrap();
    assert_eq!(fixture.pods.snapshots.load(Ordering::Relaxed), 0);
    let wrote = session.toolset().execute(
        &call("write_file", json!({"path":"a.md","content":"a\n"})),
        &AtomicBool::new(false),
    );
    assert!(!wrote.failed, "{}", wrote.text);
    // a failed copy stays pending and is tried again.
    fixture.pods.fail_snapshot.store(true, Ordering::Relaxed);
    assert!(fixture.manager.checkpoint_pod(&session).is_err());
    fixture.manager.checkpoint_pod(&session).unwrap();
    assert_eq!(
        fs::read_to_string(cwd(&session).join("a.md")).unwrap(),
        "a\n"
    );
    let copies = fixture.pods.snapshots.load(Ordering::Relaxed);
    fixture.manager.checkpoint_pod(&session).unwrap();
    assert_eq!(fixture.pods.snapshots.load(Ordering::Relaxed), copies);
    // a copy whose ownership check fails stays pending too.
    let wrote = session.toolset().execute(
        &call("write_file", json!({"path":"b.md","content":"b\n"})),
        &AtomicBool::new(false),
    );
    assert!(!wrote.failed, "{}", wrote.text);
    fixture.pods.fail_uid.store(true, Ordering::Relaxed);
    assert!(fixture.manager.checkpoint_pod(&session).is_err());
    assert!(!cwd(&session).join("b.md").exists());
    fixture.manager.checkpoint_pod(&session).unwrap();
    assert!(cwd(&session).join("b.md").is_file());
}

#[test]
fn a_discarding_close_does_not_wait_for_a_checkpoint() {
    let fixture = Fixture::new();
    let id = new_id();
    fixture.create(&id, "kind-ev").unwrap();
    let session = fixture.manager.get(&id).unwrap();
    // a checkpoint stuck on a cluster that stopped answering.
    let copying = lock(&session.checkpoint);
    let manager = fixture.manager.clone();
    let closing = {
        let id = id.clone();
        std::thread::spawn(move || manager.archive(&id, "client", false, true))
    };
    crate::tests::wait(|| closing.is_finished());
    drop(copying);
    closing.join().unwrap().unwrap();
}

#[test]
fn a_session_whose_pod_never_started_reports_provisioning() {
    let fixture = Fixture::new();
    let id = new_id();
    fixture.pods.fail_starts.store(1, Ordering::Relaxed);
    assert!(fixture.create(&id, "kind-ev").is_err());
    let info = fixture.manager.get(&id).unwrap().info();
    assert_eq!(info["status"], "provisioning", "{info}");
    let error = &info["provisioning"]["error"];
    assert!(error.is_object(), "{info}");
    assert!(error.get("code").is_none(), "{error}");
    fixture.create(&id, "kind-ev").unwrap();
    assert_eq!(fixture.manager.get(&id).unwrap().info()["status"], "idle");
}

#[test]
fn pool_capacity_refusal_survives_replay_and_clears_on_retry() {
    let mut fixture = Fixture::new();
    let id = new_id();
    fixture.pods.refuse_capacity.store(true, Ordering::Relaxed);
    let failure = fixture.create(&id, "kind-ev").err().expect("pool full");
    assert_eq!(failure.code, ErrorCode::Unavailable);
    assert_eq!(failure.reason, Some("pool_capacity"));

    let check_summaries = |manager: &Manager, status, ready, error| {
        let row = manager.listed(&id).unwrap();
        let listing = manager.list().unwrap();
        let listed = listing.iter().find(|row| row["id"] == id).unwrap();
        for summary in [row.as_ref(), listed] {
            assert_eq!(summary["id"], id);
            assert_eq!(summary["status"], status, "{summary}");
            assert_eq!(summary["provisioning"]["ready"], ready, "{summary}");
            assert_eq!(summary["provisioning"]["error"], error, "{summary}");
        }
    };
    let refused = json!({
        "phase": "composing",
        "code": "pool_capacity",
        "message": "Volume composition failed: the fake pool has no free slots",
    });
    check_summaries(&fixture.manager, "provisioning", false, refused.clone());
    fixture.reopen();
    assert!(fixture.manager.loaded(&id).is_none());
    check_summaries(&fixture.manager, "provisioning", false, refused);

    fixture.create(&id, "kind-ev").unwrap();
    check_summaries(&fixture.manager, "idle", true, Value::Null);
}

#[test]
fn a_closed_session_that_restarted_its_pod_can_be_forked() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create(&id, "kind-ev").unwrap();
    let pod = Fixture::pod(&session);
    let tools = session.toolset();
    let never = AtomicBool::new(false);
    fixture.pods.delete(&pod).unwrap();
    tools.close();
    let read = tools.execute(
        &call("read_file", json!({"path":"checkout/src/lib.rs"})),
        &never,
    );
    assert!(read.text.starts_with("note:"), "{}", read.text);
    let boundary = {
        let mut owner = lock(&session.inner);
        let input = new_id();
        for (kind, key, payload) in [
            (
                "input",
                "input",
                json!({"id":input,"text":"q","mode":"queue"}),
            ),
            ("turn.start", "turn_start", json!({"id":"turn"})),
            (
                "message",
                "message",
                json!({"role":"user","text":"q","input":input}),
            ),
            ("message", "message", json!({"role":"assistant","text":"a"})),
            ("turn.end", "turn_end", json!({"id":"turn","status":"done"})),
        ] {
            session
                .append(
                    &mut owner,
                    kind,
                    key,
                    payload,
                    crate::journal::AppendClass::Normal,
                )
                .unwrap();
        }
        owner.state.last_seq - 1
    };
    fixture
        .manager
        .archive(&id, "client", false, false)
        .unwrap();
    fixture.manager.fork(&id, &new_id(), boundary).unwrap();
}

#[test]
fn what_a_command_writes_after_its_turn_is_copied_before_idle_deletion() {
    let fixture = Fixture::new();
    let settings = fixture
        .manager
        .config
        .config_directory
        .join("settings.json");
    fs::write(
        &settings,
        json!({"compute": {"kind-test": {"idle": "2s"}}}).to_string(),
    )
    .unwrap();
    fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();
    let session = fixture.create(&new_id(), "kind-test").unwrap();
    let pod = Fixture::pod(&session);
    let tools = session.toolset();
    let never = AtomicBool::new(false);
    // the command ends after the turn's copy but before the idle time.
    let started = tools.execute(
        &call(
            "shell",
            json!({"action":"run","command":"sleep 0.5; echo late > late.md","yield_ms":0}),
        ),
        &never,
    );
    assert!(!started.failed, "{}", started.text);
    session.submit("client", crate::tests::input("go")).unwrap();
    crate::tests::done(&session);
    crate::tests::wait(|| fixture.pods.uid(&pod).unwrap().is_none());
    tools.close();
    // nothing was lost, so no note says otherwise.
    let read = tools.execute(&call("read_file", json!({"path":"late.md"})), &never);
    assert!(!read.text.contains("note:"), "{}", read.text);
    assert!(read.text.contains("late"), "{}", read.text);
}

#[test]
fn an_unavailable_checkpoint_never_retires_the_pod() {
    use std::sync::mpsc;

    for (at_idle, replacement) in [
        (true, Some("replacement")),
        (true, None),
        (false, Some("replacement")),
        (true, Some("unchanged")),
    ] {
        let fixture = Fixture::new();
        fixture.settings(&json!({"kind-test": {"idle": "1s"}}));
        let session = fixture.create(&new_id(), "kind-test").unwrap();
        let pod = Fixture::pod(&session);
        let original = fixture.pods.uid(&pod).unwrap().unwrap();
        let live = cwd(&session).join("uncopied.md");
        let wrote = session.toolset().execute(
            &call(
                "write_file",
                json!({"path":"uncopied.md","content":"must be copied first\n"}),
            ),
            &AtomicBool::new(false),
        );
        assert!(!wrote.failed, "{}", wrote.text);
        let (staged, wait_staged) = mpsc::channel();
        let (resume, wait_resume) = mpsc::channel();
        *fixture.pods.snapshot_gate.lock().unwrap() = Some((staged, wait_resume));
        let current = replacement.map(|uid| {
            if uid == "unchanged" {
                original.as_str()
            } else {
                uid
            }
        });
        std::thread::scope(|scope| {
            let work = scope.spawn(|| {
                if at_idle {
                    fixture.manager.hibernate_when_idle(&session)
                } else {
                    fixture.manager.checkpoint_pod(&session)
                }
            });
            let staged = wait_staged.recv_timeout(Duration::from_secs(5));
            if staged.is_ok() {
                let mut uids = fixture.pods.uids.lock().unwrap();
                match current {
                    Some(uid) => {
                        uids.insert(pod.name.clone(), uid.to_owned());
                    }
                    None => {
                        uids.remove(&pod.name);
                    }
                }
            }
            let _ = resume.send(());
            work.join().unwrap().unwrap();
            staged.unwrap();
        });

        if current == Some(original.as_str()) {
            assert_eq!(fs::read_to_string(&live).unwrap(), "must be copied first\n");
            assert!(!fixture.pods.workspace(&pod).exists());
            assert!(!session.pod_pending.load(Ordering::Acquire));
        } else {
            assert!(!live.exists(), "no successful checkpoint");
            assert!(fixture.pods.workspace(&pod).exists(), "no provider delete");
            assert_eq!(fixture.pods.uid(&pod).unwrap().as_deref(), current);
            assert!(
                session.pod_pending.load(Ordering::Acquire),
                "retry remains pending"
            );
        }
    }
}

#[test]
fn idle_snapshot_skipped_by_archive_leaves_pod_for_final_export() {
    let fixture = Fixture::new();
    let settings = fixture
        .manager
        .config
        .config_directory
        .join("settings.json");
    fs::write(&settings, r#"{"compute":{"kind-test":{"idle":"1s"}}}"#).unwrap();
    fs::set_permissions(settings, fs::Permissions::from_mode(0o600)).unwrap();
    let id = new_id();
    let session = fixture.create(&id, "kind-test").unwrap();
    let pod = Fixture::pod(&session);
    let uid = fixture.pods.uid(&pod).unwrap().unwrap();
    let file = cwd(&session).join("sentinel");
    fs::write(&file, "before").unwrap();
    let result = session.toolset().execute(
        &call("write_file", json!({"path":"sentinel","content":"after"})),
        &AtomicBool::new(false),
    );
    assert!(!result.failed, "{}", result.text);
    let (staged, wait_staged) = std::sync::mpsc::channel();
    let (resume, wait_resume) = std::sync::mpsc::channel();
    *fixture.pods.snapshot_gate.lock().unwrap() = Some((staged, wait_resume));
    fixture.pods.fail_pack.store(true, Ordering::Relaxed);
    std::thread::scope(|scope| {
        let idle = scope.spawn(|| fixture.manager.hibernate_when_idle(&session));
        wait_staged.recv_timeout(Duration::from_secs(5)).unwrap();
        let archive = scope.spawn(|| fixture.manager.archive(&id, "client", false, false));
        crate::tests::wait(|| lock(&session.inner).state.closed);
        resume.send(()).unwrap();
        idle.join().unwrap().unwrap();
        let error = archive.join().unwrap().unwrap_err();
        assert!(
            error.to_string().contains("the exec stream broke"),
            "{error}"
        );
    });
    assert_eq!(fs::read_to_string(&file).unwrap(), "before");
    assert_eq!(fixture.pods.uid(&pod).unwrap().as_ref(), Some(&uid));
    assert_eq!(
        *fixture.pods.packed_uids.lock().unwrap(),
        std::slice::from_ref(&uid)
    );
    fixture
        .manager
        .archive(&id, "client", false, false)
        .unwrap();
    assert_eq!(fs::read_to_string(file).unwrap(), "after");
    assert_eq!(fixture.pods.uid(&pod).unwrap(), None);
    assert_eq!(
        *fixture.pods.packed_uids.lock().unwrap(),
        [uid.clone(), uid]
    );
}

#[test]
fn idle_pods_are_deleted_and_come_back_on_the_next_call() {
    let fixture = Fixture::new();
    let settings = fixture
        .manager
        .config
        .config_directory
        .join("settings.json");
    let configure = |idle: &str| {
        fs::write(
            &settings,
            json!({"compute": {"kind-test": {"idle": idle}}}).to_string(),
        )
        .unwrap();
        fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();
    };
    configure("soon");
    assert!(fixture.create(&new_id(), "kind-test").is_err());
    configure("1s");
    let session = fixture.create(&new_id(), "kind-test").unwrap();
    let pod = Fixture::pod(&session);
    let tools = session.toolset();
    let never = AtomicBool::new(false);
    let wrote = tools.execute(
        &call("write_file", json!({"path":"kept.md","content":"kept\n"})),
        &never,
    );
    assert!(!wrote.failed, "{}", wrote.text);
    // a running command keeps the pod past its idle time.
    let started = tools.execute(
        &call(
            "shell",
            json!({"action":"run","command":"sleep 3; echo late > late.md","yield_ms":0}),
        ),
        &never,
    );
    assert!(!started.failed, "{}", started.text);
    session.submit("client", crate::tests::input("go")).unwrap();
    crate::tests::done(&session);
    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert!(fixture.pods.uid(&pod).unwrap().is_some());

    // once the command ends, the next idle check copies what it wrote
    // and deletes the pod, with no turn in between; the pod returns on use.
    crate::tests::wait(|| fixture.pods.uid(&pod).unwrap().is_none());
    tools.close();
    // nothing was lost, so no note says otherwise.
    let read = tools.execute(&call("read_file", json!({"path":"late.md"})), &never);
    assert!(!read.text.contains("note:"), "{}", read.text);
    assert!(read.text.contains("late"), "{}", read.text);
    let read = tools.execute(&call("read_file", json!({"path":"kept.md"})), &never);
    assert!(read.text.contains("kept"), "{}", read.text);
}

#[test]
fn docker_settings_record_a_container_with_no_namespace() {
    let fixture = Fixture::new();
    let settings = fixture
        .manager
        .config
        .config_directory
        .join("settings.json");
    let write = |entry: Value| {
        fs::write(&settings, json!({"compute": {"colima": entry}}).to_string()).unwrap();
        fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();
    };
    write(
        json!({"provider": "docker", "cpu": "500m", "memory": "1Gi", "mounts": {"/cache": "cargo"}}),
    );
    let session = fixture.create(&new_id(), "colima").unwrap();
    let header = lock(&session.inner).state.session["pod"].clone();
    assert_eq!(header["provider"], "docker");
    assert_eq!(header["namespace"], "");
    let started = fixture.pods.started.lock().unwrap().last().unwrap().clone();
    assert_eq!(started.provider, "docker");
    assert_eq!(Fixture::pod(&session).provider, "docker");

    // every pod records its provider, the default one too.
    for entry in [json!({"provider": "kubernetes"}), json!({})] {
        write(entry);
        let session = fixture.create(&new_id(), "colima").unwrap();
        let header = lock(&session.inner).state.session["pod"].clone();
        assert_eq!(header["provider"], "kubernetes", "{header}");
        assert_eq!(header["namespace"], "ev");
    }

    for (entry, expected) in [
        (
            json!({"provider": "podman"}),
            "compute.colima.provider must be",
        ),
        (
            json!({"provider": "docker", "namespace": "ev"}),
            "apply to Kubernetes only",
        ),
        (
            json!({"provider": "docker", "spec": {"runtimeClassName": "gvisor"}}),
            "apply to Kubernetes only",
        ),
        (
            json!({"provider": "docker", "cpu": "lots"}),
            "compute.colima.cpu must be a CPU quantity",
        ),
        (
            json!({"provider": "docker", "memory": "1.5Gi"}),
            "compute.colima.memory must be a byte quantity",
        ),
        // docker takes no limit as none, and needs a hundredth of a CPU.
        (
            json!({"provider": "docker", "memory": "0"}),
            "compute.colima.memory must be a byte quantity of at least 6Mi",
        ),
        (
            json!({"provider": "docker", "cpu": "1m"}),
            "compute.colima.cpu must be a CPU quantity of at least 10m",
        ),
        (
            json!({"provider": "docker", "mounts": {"/x,type=bind,source=/": "cargo"}}),
            "compute.colima.mounts maps",
        ),
        (
            json!({"provider": "docker", "image": "--privileged"}),
            "one image reference",
        ),
    ] {
        write(entry.clone());
        let Err(refused) = fixture.create(&new_id(), "colima") else {
            panic!("accepted {entry}");
        };
        assert!(refused.to_string().contains(expected), "{entry}: {refused}");
    }
}

#[test]
fn a_pod_being_freed_runs_no_tool_until_it_is_gone() {
    let fixture = Fixture::new();
    let session = fixture.create(&new_id(), "kind-ev").unwrap();
    let freeing = session.pod_freeing.write().unwrap();
    let calling = {
        let session = session.clone();
        std::thread::spawn(move || {
            session.toolset().execute(
                &call("write_file", json!({"path":"late.md","content":"x"})),
                &AtomicBool::new(false),
            )
        })
    };
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(!calling.is_finished());
    drop(freeing);
    let wrote = calling.join().unwrap();
    assert!(!wrote.failed, "{}", wrote.text);
}

#[test]
fn a_cancelled_start_copies_nothing() {
    let fixture = Fixture::new();
    let session = fixture.create(&new_id(), "kind-ev").unwrap();
    let pod = Fixture::pod(&session);
    let handle = text(&lock(&session.inner).state.session["volume"], "handle").to_owned();
    fixture.pods.delete(&pod).unwrap();
    let unpacks = fixture.pods.unpacks.load(Ordering::Relaxed);
    let error = fixture
        .manager
        .start_pod(&pod, &handle, &|_| {}, &|| true)
        .unwrap_err();
    assert!(error.to_string().contains("cancelled"), "{error}");
    assert_eq!(fixture.pods.unpacks.load(Ordering::Relaxed), unpacks);
}

#[test]
fn a_workspace_over_its_limit_says_how_to_close() {
    let fixture = Fixture::new();
    let settings = fixture
        .manager
        .config
        .config_directory
        .join("settings.json");
    fs::write(
        &settings,
        json!({"compute": {"kind-test": {"disk": "1"}}}).to_string(),
    )
    .unwrap();
    fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();
    let id = new_id();
    fixture.create(&id, "kind-test").unwrap();
    let error = fixture
        .manager
        .archive(&id, "client", false, false)
        .unwrap_err();
    assert!(
        error.to_string().contains("close with --discard-workspace"),
        "{error}"
    );
}

impl Fixture {
    /// A fixture whose sessions' model makes `call` once, then is done.
    fn scripted(call: ev_protocol::model::ToolCall) -> (Self, Script) {
        let mut fixture = Self::new();
        let script = Script::default();
        script.reply(ev_protocol::model::Message {
            role: "assistant".into(),
            tool_calls: vec![call],
            ..Default::default()
        });
        let mut config = (*fixture.manager.config).clone();
        config.runtime = Some(Arc::new(script.clone()));
        fixture.manager.shutdown().unwrap();
        fixture.manager = Manager::open(config).unwrap();
        (fixture, script)
    }
}

fn assert_unreadable_recorded_alias(
    session: &Session,
    volume: &Path,
    instance: &Path,
    expected: &str,
) {
    // a recorded name now pointing outside the server copy is no longer readable.
    let saved = volume.join("saved.md");
    let recorded = volume.join("notes.md");
    fs::rename(&recorded, &saved).unwrap();
    std::os::unix::fs::symlink(instance.join("notes.md"), &recorded).unwrap();
    assert_eq!(session.file_change(expected), json!({"files":[]}));
    fs::remove_file(&recorded).unwrap();
    fs::rename(saved, recorded).unwrap();
}

#[test]
fn a_pod_with_a_directory_of_its_own_journals_the_volumes_paths() {
    let (fixture, script) = Fixture::scripted(ev_protocol::model::ToolCall {
        id: "write-notes".into(),
        name: "write_file".into(),
        arguments: json!({"path":"notes.md","content":"from the instance\n"}),
    });
    fixture.settings(&json!({"own-dir": {"provider": "ssh"}}));
    let id = new_id();
    let session = fixture.create(&id, "own-dir").unwrap();

    // the header records the instance's workspace in the provider's
    // directory, which is not the volume's path.
    let home = fixture.pods.homes().join(format!("ev-{id}"));
    let instance = home.join("work");
    let volume = cwd(&session);
    assert!(!instance.starts_with(&volume) && !volume.starts_with(&home));
    let header = lock(&session.inner).state.session["pod"].clone();
    assert_eq!(header["provider"], "ssh");
    assert_eq!(header["namespace"], "");
    assert_eq!(header["workspace"], instance.display().to_string());
    let pod = Fixture::pod(&session);
    assert_eq!(pod.workspace, instance);
    assert_eq!(pod.home, home.display().to_string());
    // the inputs went to the instance's workspace; Git trusts it there.
    assert!(instance.join("checkout/src/lib.rs").is_file());
    let started = fixture.pods.started.lock().unwrap().last().unwrap().clone();
    assert_eq!(started.home, pod.home);
    assert_eq!(started.environment["GIT_CONFIG_KEY_0"], "safe.directory");
    assert_eq!(
        started.environment["GIT_CONFIG_VALUE_0"],
        instance.display().to_string()
    );

    // the model sees and approves the instance's paths.
    session.claim("client").unwrap();
    session
        .submit("client", crate::tests::input("write notes"))
        .unwrap();
    crate::tests::wait(|| text(&session.info(), "status") == "approval");
    let approval = session.info()["approval"].clone();
    assert_eq!(
        approval["effect"],
        format!("write {}", instance.join("notes.md").display())
    );
    session
        .decide(
            "client",
            ev_protocol::Decision {
                approval: text(&approval, "id").into(),
                approved: true,
                reason: String::new(),
            },
        )
        .unwrap();
    crate::tests::done(&session);
    let instructions = script.requests()[0].instructions.clone();
    assert!(
        instructions.contains(&format!("\n\nWorking directory: {}\n", instance.display())),
        "{instructions}"
    );
    assert!(!instructions.contains(&volume.display().to_string()));
    assert!(instance.join("notes.md").is_file());

    // the journal names the file by the volume's path, where it lands.
    let events = session.events();
    let result = events
        .iter()
        .find(|event| text(&event["message"], "tool_call_id") == "write-notes")
        .unwrap();
    let expected = volume.join("notes.md").display().to_string();
    assert_eq!(
        result["message"]["facts"]["edit"]["path"], expected,
        "{result}"
    );
    assert_eq!(
        result["message"]["facts"]["diff"]["path"], expected,
        "{result}"
    );
    crate::tests::wait(|| volume.join("notes.md").is_file());
    assert_eq!(
        fs::read_to_string(volume.join("notes.md")).unwrap(),
        "from the instance\n"
    );
    let changes = session.changes().unwrap();
    assert_eq!(changes["files"][0]["path"], expected, "{changes}");
    assert_eq!(changes["files"][0]["added"], 1, "{changes}");

    assert_eq!(session.file_change(&expected), changes);
    assert_unreadable_recorded_alias(&session, &volume, &instance, &expected);

    // closing brings back what the turn's copy lacks and frees the
    // directory with the pod.
    let late = session.toolset().execute(
        &call("write_file", json!({"path":"late.md","content":"late\n"})),
        &AtomicBool::new(false),
    );
    assert!(!late.failed, "{}", late.text);
    assert!(!volume.join("late.md").exists());
    fixture
        .manager
        .archive(&id, "client", false, false)
        .unwrap();
    assert_eq!(
        fs::read_to_string(volume.join("late.md")).unwrap(),
        "late\n"
    );
    assert!(volume.join("checkout/src/lib.rs").is_file());
    assert!(!home.exists());
}

#[test]
fn pods_without_a_directory_record_and_see_the_volumes_path() {
    let fixture = Fixture::new();
    let session = fixture.create(&new_id(), "kind-ev").unwrap();
    let description = lock(&session.inner).state.session.clone();
    assert!(
        description["pod"].get("workspace").is_none(),
        "{description}"
    );
    let recorded: ev_protocol::SessionPod =
        serde_json::from_value(description["pod"].clone()).unwrap();
    assert_eq!(serde_json::to_value(&recorded).unwrap(), description["pod"]);
    let pod = Fixture::pod(&session);
    assert_eq!(pod.workspace, cwd(&session));
    assert_eq!(pod.home, compute::HOME);
    assert_eq!(*session.toolset().directory(), cwd(&session));
    assert!(
        crate::prompts::compose(&description, &[], None).contains(&format!(
            "\n\nWorking directory: {}\n",
            cwd(&session).display()
        ))
    );
}

#[test]
fn only_ssh_pods_ask_for_a_directory_which_must_be_clean() {
    let fixture = Fixture::new();
    let refused = |context: &str, expected: &str| {
        let id = new_id();
        let Err(error) = fixture.create(&id, context) else {
            panic!("{context} made a session");
        };
        assert!(error.to_string().contains(expected), "{context}: {error}");
        assert!(!fixture.manager.path(&id).exists());
    };
    fixture.settings(&json!({
        "bad-dir": {"provider": "ssh"},
        "no-dir": {"provider": "ssh"},
        "own-dir": {"provider": "ssh", "mounts": {"/cache": "cargo"}},
        "spec": {"provider": "ssh", "spec": {"runtimeClassName": "gvisor"}},
    }));
    refused("bad-dir", "\"relative/dir\"");
    refused("no-dir", "gave the session no directory");
    refused(
        "own-dir",
        "compute.own-dir.mounts apply to Kubernetes and Docker only",
    );
    refused("spec", "compute.spec.spec apply to Kubernetes only");

    // kubectl and docker keep the volume's path, whatever a provider says.
    for provider in ["kubernetes", "docker"] {
        fixture.settings(&json!({"own-dir": {"provider": provider}}));
        let session = fixture.create(&new_id(), "own-dir").unwrap();
        let header = lock(&session.inner).state.session["pod"].clone();
        assert!(header.get("workspace").is_none(), "{header}");
        assert_eq!(Fixture::pod(&session).home, compute::HOME);
    }
}

/// A machine over SSH emulated in a short directory under /tmp: an ssh
/// that runs the remote command line with `sh` there, as sshd would, a
/// uname that says Linux, and a worker that reads what ev sends it and
/// serves for a bounded time.
struct Machine(PathBuf);

impl Machine {
    fn new() -> Self {
        // short, so the session's socket path fits its limit.
        let root = PathBuf::from(format!("/tmp/evs{}", &new_id()[..8]));
        fs::create_dir_all(root.join("bin")).unwrap();
        let d = root.display();
        let write = |name: &str, script: String| {
            let path = root.join(name);
            fs::write(&path, script).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        };
        write(
            "ssh",
            format!(
                "#!/bin/sh\nwhile [ $# -gt 0 ] && [ \"$1\" != -- ]; do shift; done\nshift 2\ncd '{d}' && HOME='{d}' PATH='{d}/bin':$PATH exec sh -c \"$*\"\n"
            ),
        );
        write(
            "bin/uname",
            "#!/bin/sh\ncase $1 in -s) echo Linux ;; *) PATH=${PATH#*:} exec uname \"$@\" ;; esac\n".into(),
        );
        if !std::process::Command::new("sh")
            .args(["-c", "command -v setsid"])
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
        {
            write("bin/setsid", "#!/bin/sh\nexec \"$@\"\n".into());
        }
        if !std::process::Command::new("sh")
            .args(["-c", "command -v flock"])
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
        {
            write("bin/flock", "#!/bin/sh\nexit 0\n".into());
        }
        write(
            "worker",
            "#!/bin/sh\ncase $2 in\nserve) touch \"$4.supervisor\"; i=0; while [ \"$i\" -lt 60 ]; do sleep 1; i=$((i + 1)); done ;;\nunpack) cat > /dev/null && touch \"$4\" ;;\n*) cat > /dev/null ;;\nesac\n".into(),
        );
        Self(root)
    }

    /// The server's pods, through the real providers, with ssh reaching
    /// this machine.
    fn compute(&self) -> Compute {
        Compute {
            providers: Providers {
                ssh: ev_remote::ssh::Ssh::new(self.0.join("ssh")),
                ..Providers::default()
            },
            worker: Worker {
                path: Some(self.0.join("worker")),
                bundle: String::new(),
            },
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            microvm: microvm_startup::MicrovmPools::default(),
        }
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn an_ssh_pod_takes_its_workspace_from_the_machine_through_the_real_provider() {
    let mut fixture = Fixture::new();
    let machine = Machine::new();
    let compute = Arc::new(machine.compute());
    let mut config = (*fixture.manager.config).clone();
    config.pods = compute.clone();
    fixture.manager.shutdown().unwrap();
    fixture.manager = Manager::open(config).unwrap();
    fixture.settings(&json!({"box": {"provider": "ssh"}}));
    let id = new_id();
    let session = fixture.create(&id, "box").unwrap();

    // the machine's ~/.cache/ev/pods, with links resolved.
    let home = fs::canonicalize(&machine.0)
        .unwrap()
        .join(format!(".cache/ev/pods/ev-{id}"));
    let header = lock(&session.inner).state.session["pod"].clone();
    assert_eq!(header["provider"], "ssh");
    assert_eq!(header["context"], "box");
    assert_eq!(header["workspace"], home.join("work").display().to_string());
    let pod = Fixture::pod(&session);
    assert_eq!(pod.home, home.display().to_string());
    assert_eq!(
        fs::read_to_string(home.join("session")).unwrap(),
        format!("{id}\n")
    );
    assert!(home.join("unpacked").exists());
    assert!(recorded_uid(&lock(&session.inner).journal).is_some());
    assert_eq!(
        compute.uid(&pod).unwrap(),
        recorded_uid(&lock(&session.inner).journal)
    );

    compute.delete(&pod).unwrap();
    assert!(!home.exists());
}

/// The Docker context that live tests run pods on: `default`, or the one
/// in `EV_DOCKER_TEST_CONTEXT`, such as `colima`.
fn docker_context() -> String {
    std::env::var("EV_DOCKER_TEST_CONTEXT").unwrap_or_else(|_| "default".into())
}

impl Fixture {
    /// Pods on the real Docker engine of [`docker_context`], in `image`,
    /// with the static worker in `EV_POD_WORKER`.
    fn docker(image: &str) -> Self {
        let mut fixture = Self::new();
        let mut config = (*fixture.manager.config).clone();
        config.pods = Arc::new(Compute::installed());
        fixture.manager.shutdown().unwrap();
        fixture.manager = Manager::open(config).unwrap();
        let settings = fixture
            .manager
            .config
            .config_directory
            .join("settings.json");
        fs::write(
            &settings,
            json!({"compute": {docker_context(): {"provider": "docker", "image": image}}})
                .to_string(),
        )
        .unwrap();
        fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();
        fixture
    }
}

/// `docker` on [`docker_context`], or the program in `EV_DOCKER`, as the
/// server runs it.
fn docker_command(args: &[&str]) -> std::process::Command {
    let program = std::env::var_os("EV_DOCKER").unwrap_or_else(|| "docker".into());
    let mut command = std::process::Command::new(program);
    command.args(["--context", &docker_context()]).args(args);
    command
}

fn docker(args: &[&str]) -> String {
    let output = docker_command(args).output().unwrap();
    assert!(
        output.status.success(),
        "docker {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

/// Removes what a live test left in Docker, even when it fails: the
/// containers of its sessions, and its images.
#[derive(Default)]
struct Leftovers {
    sessions: Mutex<Vec<String>>,
    images: Vec<String>,
}

impl Drop for Leftovers {
    fn drop(&mut self) {
        let sessions = self
            .sessions
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for id in sessions.iter() {
            let label = format!("label=ev.session={id}");
            let Ok(found) = docker_command(&["ps", "-aq", "--filter", &label]).output() else {
                continue;
            };
            for container in String::from_utf8_lossy(&found.stdout).split_whitespace() {
                let _ = docker_command(&["rm", "--force", "--volumes", container]).output();
            }
        }
        for image in &self.images {
            let _ = docker_command(&["image", "rm", "--force", image]).output();
        }
    }
}

/// Needs Docker, which pulls `debian:bookworm-slim` when it is missing,
/// and a static worker in `EV_POD_WORKER`.
#[test]
#[ignore = "needs Docker and a static worker"]
fn live_docker_pods_survive_restarts_and_interrupted_closes() {
    let leftovers = Leftovers::default();
    let fixture = Fixture::docker("debian:bookworm-slim");
    let never = AtomicBool::new(false);
    let start = |id: &str| {
        leftovers.sessions.lock().unwrap().push(id.to_owned());
        let session = fixture.create(id, &docker_context()).unwrap();
        let container = Fixture::pod(&session).name;
        (session, container)
    };
    let run = |session: &Arc<Session>, command: &str| {
        let result = session.toolset().execute(
            &call("shell", json!({"action":"run","command":command})),
            &never,
        );
        assert!(!result.failed, "{command}: {}", result.text);
        result.text
    };
    let uid = |session: &Session| recorded_uid(&lock(&session.inner).journal).unwrap();
    let settled = |id: &str, session: &Session| {
        fixture.manager.archive(id, "client", false, false).unwrap();
        assert_eq!(
            fs::read_to_string(cwd(session).join("out.txt")).unwrap(),
            "built\n"
        );
        let label = format!("label=ev.session={id}");
        assert_eq!(docker(&["ps", "-aq", "--filter", &label]), "");
    };

    // a restarted container keeps its files and its worker.
    let id = new_id();
    let (session, container) = start(&id);
    assert!(run(&session, "cat checkout/src/lib.rs").contains("fn main"));
    run(&session, "echo built > out.txt");
    docker(&["restart", &container]);
    session.toolset().close();
    let restarted = run(&session, "cat out.txt");
    assert!(restarted.contains("built"), "{restarted}");
    // a pack that fails partway has stopped the worker for good: it kills
    // everything but PID 1 and itself, here the shell reading its archive,
    // so its exit status says nothing, and leaves its marker.
    let pack = format!(
        "/ev/ev worker pack {} /ev/sock | head -c 100 > /dev/null",
        cwd(&session).display()
    );
    let _ = docker_command(&["exec", &container, "sh", "-c", &pack]).output();
    docker(&["exec", &container, "test", "-e", "/ev/sock.packing"]);
    // closing still copies back, without waiting for a worker.
    let closing = std::time::Instant::now();
    settled(&id, &session);
    let elapsed = closing.elapsed();
    assert!(
        elapsed < Duration::from_secs(20),
        "closing took {elapsed:?}"
    );

    // a container stopped by hand is started once to copy it back.
    let id = new_id();
    let (session, container) = start(&id);
    run(&session, "echo built > out.txt");
    docker(&["stop", &container]);
    settled(&id, &session);

    // a checkpoint copies a running container's work home; a stopped one
    // starts again on the next call with its files, and a removed one
    // starts anew from the last copy.
    let id = new_id();
    let (session, container) = start(&id);
    let first = uid(&session);
    run(&session, "echo built > out.txt");
    fixture.manager.checkpoint_pod(&session).unwrap();
    assert_eq!(
        fs::read_to_string(cwd(&session).join("out.txt")).unwrap(),
        "built\n"
    );
    run(&session, "echo late > late.txt");
    docker(&["stop", &container]);
    session.toolset().close();
    let resumed = run(&session, "cat late.txt");
    assert!(resumed.contains(r#""output":"late\n""#), "{resumed}");
    assert_eq!(uid(&session), first);
    docker(&["rm", "--force", "--volumes", &container]);
    session.toolset().close();
    let restarted = run(&session, "cat out.txt; ls");
    assert!(
        restarted.starts_with("note: the session's pod was gone"),
        "{restarted}"
    );
    assert!(restarted.contains("built"), "{restarted}");
    assert!(!restarted.contains("late.txt"), "{restarted}");
    assert_ne!(uid(&session), first);
    settled(&id, &session);
}

/// Needs Docker, which pulls `buildpack-deps:stable` when it is missing,
/// and a static worker in `EV_POD_WORKER`.
#[test]
#[ignore = "needs Docker and a static worker"]
fn live_docker_pods_let_the_images_own_user_run_git() {
    // the workspace belongs to root, which git distrusts for other users.
    let id = new_id();
    let image = format!("ev-live-user:{id}");
    let leftovers = Leftovers {
        sessions: Mutex::new(vec![id.clone()]),
        images: vec![image.clone()],
    };
    let mut build = docker_command(&["build", "--quiet", "--tag", &image, "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::io::Write::write_all(
        &mut build.stdin.take().unwrap(),
        b"FROM buildpack-deps:stable\nUSER 1234:1234\n",
    )
    .unwrap();
    assert!(build.wait().unwrap().success());
    let fixture = Fixture::docker(&image);
    let session = fixture.create(&id, &docker_context()).unwrap();
    let result = session.toolset().execute(
        &call(
            "shell",
            json!({"action":"run","command":"id -u; git init -q && git add . && git status --short"}),
        ),
        &AtomicBool::new(false),
    );
    assert!(!result.failed, "{}", result.text);
    let output: Value = serde_json::from_str(&result.text).unwrap();
    assert_eq!(
        output["output"], "1234\nA  checkout/src/lib.rs\n",
        "{}",
        result.text
    );
    fixture
        .manager
        .archive(&id, "client", false, false)
        .unwrap();
    drop(leftovers);
    assert_eq!(docker(&["image", "ls", "--quiet", &image]), "");
}

/// The SSH host live tests use: `EV_SSH_TEST_HOST`, an alias that the
/// server's ssh, or the program in `EV_SSH`, resolves.
fn ssh_host() -> String {
    std::env::var("EV_SSH_TEST_HOST").expect("set EV_SSH_TEST_HOST to an SSH alias")
}

fn ssh_program() -> std::ffi::OsString {
    std::env::var_os("EV_SSH").unwrap_or_else(|| "ssh".into())
}

/// Run `script` with `sh` on the live host: whether it succeeded, and what
/// it printed.
fn on_host(script: &str) -> (bool, String) {
    let quoted = ev_remote::ssh::shell_quote(script);
    let output = std::process::Command::new(ssh_program())
        .args(["-o", "BatchMode=yes", "-n", "--", &ssh_host(), "sh", "-c"])
        .arg(quoted)
        .output()
        .unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
    )
}

impl Fixture {
    /// Pods on the live host's machine, with a context variable that the
    /// remote shell must not expand.
    fn ssh(host: &str) -> Self {
        let mut fixture = Self::new();
        let mut config = (*fixture.manager.config).clone();
        config.pods = Arc::new(Compute::installed());
        fixture.manager.shutdown().unwrap();
        fixture.manager = Manager::open(config).unwrap();
        fixture.settings(&json!({host: {"provider": "ssh",
            "env": {"EV_LIVE": "it's \"q\" $HOME"}}}));
        fixture
    }
}

/// Deletes a live test's directory and worker on its host, even when the
/// test fails.
struct OnHost(Pod);

impl Drop for OnHost {
    fn drop(&mut self) {
        let _ = ev_remote::ssh::Ssh::default().delete(&self.0);
    }
}

/// Needs an SSH host in `EV_SSH_TEST_HOST` whose key is known, a Linux
/// account there, and a static worker for it in `EV_POD_WORKER`.
#[test]
#[ignore = "needs an SSH host and a static worker"]
fn live_ssh_machines_run_tools_revive_their_worker_and_clean_up() {
    let host = ssh_host();
    let fixture = Fixture::ssh(&host);
    let never = AtomicBool::new(false);
    let id = new_id();
    let session = fixture.create(&id, &host).unwrap();
    let pod = Fixture::pod(&session);
    let _cleanup = OnHost(pod.clone());
    let home = pod.home.clone();
    assert!(
        home.ends_with(&format!("/.cache/ev/pods/ev-{id}")),
        "{home}"
    );
    let run = |command: &str| {
        let result = session.toolset().execute(
            &call("shell", json!({"action":"run","command":command})),
            &never,
        );
        assert!(!result.failed, "{command}: {}", result.text);
        result.text
    };
    let uid = || recorded_uid(&lock(&session.inner).journal).unwrap();

    // the tools run in the machine's directory, with the context's
    // variables as values.
    let out = run(
        "pwd; uname -s; cat checkout/src/lib.rs; [ \"$EV_LIVE\" = 'it'\\''s \"q\" $HOME' ] && echo env-ok",
    );
    for expected in [&format!("{home}/work"), "Linux", "fn main", "env-ok"] {
        assert!(out.contains(expected), "{expected}: {out}");
    }
    let wrote = session.toolset().execute(
        &call(
            "write_file",
            json!({"path":"notes.md","content":"from the machine\n"}),
        ),
        &never,
    );
    assert!(!wrote.failed, "{}", wrote.text);
    run("nohup sleep 300 > /dev/null 2>&1 & echo detached");
    fixture.manager.checkpoint_pod(&session).unwrap();
    assert_eq!(
        fs::read_to_string(cwd(&session).join("notes.md")).unwrap(),
        "from the machine\n"
    );

    // a tool worker that dies takes its supervisor's tree with it; the
    // next call starts both again on the same files, under the same UID.
    let first = uid();
    let (_, pid) = on_host(&format!("cat {home}/pid"));
    let pid = pid.trim().to_owned();
    let (killed, _) = on_host(&format!("pkill -KILL -P {pid} -f 'worker serve'"));
    assert!(killed);
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while on_host(&format!("test -d /proc/{pid}")).0 {
        assert!(
            std::time::Instant::now() < deadline,
            "the supervisor stayed"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(
        !on_host("pgrep -x -f 'sleep 300'").0,
        "a detached command stayed"
    );
    session.toolset().close();
    let again = run("cat notes.md");
    assert!(again.contains("from the machine"), "{again}");
    assert_eq!(uid(), first);
    let (_, revived) = on_host(&format!("cat {home}/pid"));
    assert_ne!(revived.trim(), pid);

    // closing copies the work back, stops the tree, and removes the
    // directory.
    run("echo built > out.txt; nohup sleep 301 > /dev/null 2>&1 &");
    fixture
        .manager
        .archive(&id, "client", false, false)
        .unwrap();
    assert_eq!(
        fs::read_to_string(cwd(&session).join("out.txt")).unwrap(),
        "built\n"
    );
    assert!(!on_host(&format!("test -e {home}")).0);
    // a bracket keeps pgrep's own shell, which names the pattern, out.
    assert!(!on_host(&format!("pgrep -f '[{}]{}/'", &home[..1], &home[1..])).0);
    assert!(!on_host("pgrep -x -f 'sleep 301'").0);
    assert!(
        on_host(&format!(
            "test -d {}",
            Path::new(&home).parent().unwrap().display()
        ))
        .0
    );
}

/// Needs what [`live_ssh_machines_run_tools_revive_their_worker_and_clean_up`]
/// needs.
#[test]
#[ignore = "needs an SSH host and a static worker"]
fn live_ssh_refuses_a_host_whose_key_is_not_known() {
    let fixture = Fixture::ssh(&ssh_host());
    let session = fixture.create(&new_id(), &ssh_host()).unwrap();
    let pod = Fixture::pod(&session);
    let _cleanup = OnHost(pod.clone());
    // a host whose key is not known is refused, never admitted.
    let stranger = fixture.root.join("stranger-ssh");
    fs::write(
        &stranger,
        format!(
            "#!/bin/sh\nexec '{}' -o UserKnownHostsFile=/dev/null -o GlobalKnownHostsFile=/dev/null \"$@\"\n",
            Path::new(&ssh_program()).display()
        ),
    )
    .unwrap();
    fs::set_permissions(&stranger, fs::Permissions::from_mode(0o700)).unwrap();
    let error = ev_remote::ssh::Ssh::new(&stranger).check(&pod).unwrap_err();
    assert!(
        error.0.contains("Host key verification failed")
            && error.0.contains("never accepts an unknown"),
        "{error}"
    );
}

/// Needs what [`live_ssh_machines_run_tools_revive_their_worker_and_clean_up`]
/// needs.
#[test]
#[ignore = "needs an SSH host and a static worker"]
fn live_ssh_leaves_nothing_after_its_supervisor_is_killed_outright() {
    let host = ssh_host();
    let fixture = Fixture::ssh(&host);
    let never = AtomicBool::new(false);
    let id = new_id();
    let session = fixture.create(&id, &host).unwrap();
    let pod = Fixture::pod(&session);
    let _cleanup = OnHost(pod.clone());
    let home = pod.home.clone();
    let run = |command: &str| {
        let result = session.toolset().execute(
            &call("shell", json!({"action":"run","command":command})),
            &never,
        );
        assert!(!result.failed, "{command}: {}", result.text);
        result.text
    };
    // processes of the account by command line; the bracket keeps the
    // asking shell, which names the pattern, out.
    let left = |pattern: &str| {
        let (_, out) = on_host(&format!(
            "pgrep -u \"$(id -u)\" -f '[{}]{}' || true",
            &pattern[..1],
            &pattern[1..]
        ));
        out.split_whitespace().count()
    };
    let marked = || {
        let (_, out) = on_host(&format!(
            "for f in /proc/[0-9]*/environ; do tr '\\0' '\\n' 2>/dev/null < \"$f\" | grep -qxF 'EV_POD_HOME={home}' && echo \"$f\"; done; true"
        ));
        out.split_whitespace().count()
    };

    run("(sleep 311 > /dev/null 2>&1 &); echo detached");
    assert_eq!(left("sleep 311"), 1);
    // nothing tears down a tree whose supervisor is killed outright; its
    // orphans keep the session's mark.
    let (killed, _) = on_host(&format!(
        "kill -9 $(cat {home}/pid); pkill -9 -f '[{}]{}/ev worker'; true",
        &home[..1],
        &home[1..]
    ));
    assert!(killed);
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while left(&format!("{home}/ev worker serve")) > 0 {
        assert!(std::time::Instant::now() < deadline, "the tree stayed");
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(left("sleep 311"), 1);
    session.toolset().close();
    // starting the worker again sweeps them.
    run("(sleep 312 > /dev/null 2>&1 &); echo again");
    assert_eq!(left("sleep 311"), 0);
    assert_eq!(left("sleep 312"), 1);

    fixture
        .manager
        .archive(&id, "client", false, false)
        .unwrap();
    assert!(!on_host(&format!("test -e {home}")).0);
    assert_eq!(left("sleep 31"), 0);
    assert_eq!(left(&format!("{home}/")), 0);
    assert_eq!(marked(), 0);
}

#[test]
fn pools_on_one_context_plan_the_same_pod_apart_from_their_names() {
    let fixture = Fixture::new();
    let entry = json!({"image": "rust:1", "cpu": "1", "memory": "2Gi", "idle": "5m",
        "env": {"CARGO_HOME": "/cache/home"}, "spec": {"runtimeClassName": "gvisor"}});
    let plan = |context: &str| {
        let request = ev_protocol::PodRequest {
            context: context.into(),
            ..ev_protocol::PodRequest::default()
        };
        let pool = fixture.manager.request_pool(&request, false)?;
        fixture.manager.plan_pod(&"a".repeat(32), &request, &pool)
    };
    fixture.settings_json(&json!({"compute": {"kind-test": entry}}));
    let listed = plan("kind-test").unwrap();
    assert_eq!(
        (listed.pool.as_str(), listed.provider.as_str()),
        ("kind-test", "kubernetes")
    );
    assert_eq!(listed.image, "rust:1");

    // a pool of its own name on the context, and another one sharing it.
    let mut own = entry.clone();
    own["provider"] = json!("kubernetes");
    let mut gpu = entry.clone();
    gpu["context"] = json!("kind-test");
    gpu["labels"] = json!({"accelerator": "l4", "arch": "amd64"});
    gpu["explicit"] = json!(true);
    fixture.settings_json(&json!({"compute": {"kind-test": own, "gpu": gpu}}));
    for name in ["kind-test", "gpu"] {
        let mut computed = plan(name).unwrap();
        assert_eq!(computed.pool, name);
        assert_eq!(computed.context, "kind-test");
        "kind-test".clone_into(&mut computed.pool);
        assert_eq!(computed, listed, "{name}");
    }

    // a pool's errors name its key; a context no pool names gets defaults
    // and records itself as its pool.
    fixture.settings_json(&json!({"compute": {"gpu": {"context": "kind-test", "idle": "soon"}}}));
    assert_eq!(
        plan("gpu").unwrap_err().to_string(),
        "settings compute.gpu.idle must be a duration such as 90s, 30m, or 2h"
    );
    let defaults = plan("kind-test").unwrap();
    assert_eq!(
        (defaults.pool.as_str(), defaults.image.as_str()),
        ("kind-test", IMAGE)
    );
    // the pool's context is the one checked.
    fixture.settings_json(&json!({"compute": {"far": {"context": "unreachable"}}}));
    assert!(
        plan("far")
            .unwrap_err()
            .to_string()
            .contains("cannot reach")
    );
}

/// Use the session's pod, so its worker answers, and end a turn.
fn use_and_end_a_turn(session: &Arc<Session>) {
    let wrote = session.toolset().execute(
        &call("write_file", json!({"path":"kept.md","content":"kept\n"})),
        &AtomicBool::new(false),
    );
    assert!(!wrote.failed, "{}", wrote.text);
    session.submit("client", crate::tests::input("go")).unwrap();
    crate::tests::done(session);
}

#[test]
fn pools_on_one_context_each_free_their_pods_on_their_own_idle_time() {
    let fixture = Fixture::new();
    fixture.settings_json(&json!({"compute": {
        "quick": {"context": "kind-test", "idle": "1s"},
        "patient": {"context": "kind-test", "idle": "1h"},
        "kind-test": {},
    }}));
    let quick = fixture.create(&new_id(), "quick").unwrap();
    let patient = fixture.create(&new_id(), "patient").unwrap();
    let listed = fixture.create(&new_id(), "kind-test").unwrap();
    for session in [&quick, &patient, &listed] {
        use_and_end_a_turn(session);
    }
    crate::tests::wait(|| fixture.pods.uid(&Fixture::pod(&quick)).unwrap().is_none());
    std::thread::sleep(Duration::from_millis(1500));
    for session in [&patient, &listed] {
        assert!(fixture.pods.uid(&Fixture::pod(session)).unwrap().is_some());
    }
}

#[test]
fn a_restarted_server_finds_a_pods_settings_by_its_recorded_pool() {
    let mut fixture = Fixture::new();
    // the context's own entry has no idle time; the pool's has.
    fixture.settings_json(&json!({"compute": {
        "quick": {"context": "kind-test", "idle": "1s"},
        "kind-test": {},
    }}));
    let id = new_id();
    let session = fixture.create(&id, "quick").unwrap();
    let header = lock(&session.inner).state.session["pod"].clone();
    assert_eq!(
        (header["pool"].as_str(), header["context"].as_str()),
        (Some("quick"), Some("kind-test"))
    );
    drop(session);
    fixture.reopen();
    let session = fixture.manager.get(&id).unwrap();
    let description = lock(&session.inner).state.session.clone();
    assert_eq!(session_pool(&description), "quick");
    assert_eq!(Fixture::pod(&session).context, "kind-test");
    use_and_end_a_turn(&session);
    let pod = Fixture::pod(&session);
    crate::tests::wait(|| fixture.pods.uid(&pod).unwrap().is_none());
}

#[test]
fn hibernating_a_recovered_pod_keeps_uncopied_work() {
    let mut fixture = Fixture::new();
    fixture.settings(&json!({"kind-test": {"idle": "1s"}}));
    let id = new_id();
    let session = fixture.create(&id, "kind-test").unwrap();
    let pod = Fixture::pod(&session);
    let never = AtomicBool::new(false);
    let wrote = session.toolset().execute(
        &call(
            "write_file",
            json!({"path":"uncopied.md","content":"before restart\n"}),
        ),
        &never,
    );
    assert!(!wrote.failed, "{}", wrote.text);
    let uid = fixture.pods.uid(&pod).unwrap().unwrap();
    assert!(!cwd(&session).join("uncopied.md").exists());
    drop(session);
    fixture.reopen();

    let session = fixture.manager.get(&id).unwrap();
    let volume_file = cwd(&session).join("uncopied.md");
    assert!(!volume_file.exists());
    let read = session
        .toolset()
        .execute(&call("read_file", json!({"path":"uncopied.md"})), &never);
    assert!(!read.failed, "{}", read.text);
    assert!(read.text.contains("before restart"));
    assert_eq!(
        fixture.pods.uid(&pod).unwrap().as_deref(),
        Some(uid.as_str())
    );

    // A failed copy must leave the pod available for retry, not destroy it.
    fixture.pods.fail_snapshot.store(true, Ordering::Relaxed);
    assert!(fixture.manager.hibernate_when_idle(&session).is_err());
    assert_eq!(
        fixture.pods.uid(&pod).unwrap().as_deref(),
        Some(uid.as_str())
    );
    assert!(!volume_file.exists());

    session.submit("client", crate::tests::input("go")).unwrap();
    crate::tests::done(&session);
    crate::tests::wait(|| fixture.pods.uid(&pod).unwrap().is_none());
    assert_eq!(fs::read(&volume_file).unwrap(), b"before restart\n");
    let restored = session
        .toolset()
        .execute(&call("read_file", json!({"path":"uncopied.md"})), &never);
    assert!(!restored.failed, "{}", restored.text);
    assert!(restored.text.contains("before restart"));
}

#[test]
fn an_unlisted_context_records_itself_as_the_pool_whose_settings_apply() {
    let fixture = Fixture::new();
    let session = fixture.create(&new_id(), "kind-test").unwrap();
    let pod = Fixture::pod(&session);
    let header = lock(&session.inner).state.session["pod"].clone();
    assert_eq!(
        (header["pool"].as_str(), header["provider"].as_str()),
        (Some("kind-test"), Some("kubernetes"))
    );
    // a pool listed later under that name is the pod's pool.
    fixture.settings_json(&json!({"compute": {"kind-test": {"idle": "1s"}}}));
    use_and_end_a_turn(&session);
    crate::tests::wait(|| fixture.pods.uid(&pod).unwrap().is_none());
}

#[test]
fn editing_a_pools_labels_keeps_its_running_pods_idle_time() {
    let fixture = Fixture::new();
    fixture.settings_json(&json!({"compute": {"quick": {"context": "kind-test", "idle": "1s"}}}));
    let session = fixture.create(&new_id(), "quick").unwrap();
    let pod = Fixture::pod(&session);
    fixture.settings_json(
        &json!({"compute": {"quick": {"context": "kind-test", "idle": "1s",
        "labels": {"os": "darwin"}}}}),
    );
    assert!(fixture.create(&new_id(), "quick").is_err());
    use_and_end_a_turn(&session);
    crate::tests::wait(|| fixture.pods.uid(&pod).unwrap().is_none());
}

/// Create a session whose pod request is `pod`.
fn create_with(fixture: &Fixture, id: &str, pod: &Value) -> Result<Arc<Session>> {
    fixture.manager.create_volumes(
        json!({"id":id,"inputs":[{"name":"checkout","directory":fixture.checkout}],
            "settings":{"provider":"codex","model":"test-model","permissions":"ask"},
            "pod":pod}),
        Vec::new(),
        false,
        &CancellationToken::new(),
        &|_| {},
    )
}

#[test]
fn labels_choose_a_pool_which_the_session_records_as_a_named_one() {
    let fixture = Fixture::new();
    fixture.settings_json(&json!({"compute": {
        "gpu": {"context": "kind-test", "image": "rust:1", "labels": {"gpu": "l4"}},
        "kind-dev": {},
    }}));
    let session = create_with(&fixture, &new_id(), &json!({"on": {"gpu": "l4"}})).unwrap();
    let header = lock(&session.inner).state.session["pod"].clone();
    assert_eq!(
        (header["pool"].as_str(), header["context"].as_str()),
        (Some("gpu"), Some("kind-test"))
    );
    assert_eq!(header["image"], "rust:1");
    // a pool chosen by its name records it too.
    let session = create_with(&fixture, &new_id(), &json!({"on": {"pool": "kind-dev"}})).unwrap();
    let header = lock(&session.inner).state.session["pod"].clone();
    assert_eq!(
        (header["pool"].as_str(), header["context"].as_str()),
        (Some("kind-dev"), Some("kind-dev"))
    );
    let Err(both) = create_with(
        &fixture,
        &new_id(),
        &json!({"context": "gpu", "on": {"gpu": "l4"}}),
    ) else {
        panic!("took a name and labels");
    };
    assert!(both.to_string().contains("not both"), "{both}");
}

#[test]
fn a_chosen_pool_that_fails_does_not_move_the_session_to_the_next() {
    let fixture = Fixture::new();
    fixture.settings_json(&json!({"compute": {
        "a": {"context": "unreachable", "labels": {"gpu": "l4"}},
        "b": {"context": "kind-test", "labels": {"gpu": "l4"}},
    }}));
    let id = new_id();
    let Err(error) = create_with(&fixture, &id, &json!({"on": {"gpu": "l4"}})) else {
        panic!("started a pod");
    };
    assert!(
        error
            .to_string()
            .starts_with("--on chose pool a: cannot reach"),
        "{error}"
    );
    assert!(!fixture.manager.path(&id).exists());
    assert!(fixture.pods.started.lock().unwrap().is_empty());
}

#[test]
fn a_retry_resumes_the_session_its_labels_chose_without_choosing_again() {
    let fixture = Fixture::new();
    fixture.settings_json(
        &json!({"compute": {"gpu": {"context": "kind-test", "labels": {"gpu": "l4"}}}}),
    );
    let id = new_id();
    let pod = json!({"on": {"gpu": "l4"}});
    create_with(&fixture, &id, &pod).unwrap();
    // nothing matches now; the retry still finds what the first chose.
    fixture.settings_json(&json!({"compute": {"kind-test": {}}}));
    let session = create_with(&fixture, &id, &pod).unwrap();
    assert_eq!(lock(&session.inner).state.session["pod"]["pool"], "gpu");
    let Err(error) = create_with(&fixture, &new_id(), &pod) else {
        panic!("chose a pool without the label");
    };
    assert!(
        error.to_string().starts_with("no pool matches --on gpu=l4"),
        "{error}"
    );
}

#[test]
fn the_compute_listing_counts_the_managers_open_sessions() {
    let fixture = Fixture::new();
    fixture.settings_json(&json!({"compute": {
        "gpu": {"context": "kind-test"},
        "far": {"context": "unreachable"},
        // what placement refuses before it reaches a cluster.
        "late": {"context": "kind-test", "idle": "soon"},
        "small": {"context": "kind-test", "cpu": "a lot"},
        "image": {"context": "kind-test", "image": "--privileged"},
        "hidden": {"context": "kind-test", "mounts": {"/ev": "cache"}},
    }}));
    let id = new_id();
    fixture.create(&id, "gpu").unwrap();
    let listed = fixture.manager.compute_pools(true).unwrap();
    let pool = |name: &str| listed.iter().find(|pool| pool.name == name).unwrap();
    assert_eq!(
        (pool("gpu").status.as_str(), pool("gpu").sessions),
        ("ok", 1)
    );
    assert_eq!(pool("far").status, "cannot reach context unreachable");
    assert_eq!(
        pool("late").status,
        "settings compute.late.idle must be a duration such as 90s, 30m, or 2h"
    );
    assert_eq!(
        pool("small").status,
        "settings compute.small.cpu must be a Kubernetes quantity such as 2 or 4Gi"
    );
    assert_eq!(
        pool("image").status,
        "the pod image must be one image reference"
    );
    assert!(
        pool("hidden")
            .status
            .starts_with("settings compute.hidden.mounts maps"),
        "{}",
        pool("hidden").status
    );
    // a closed session uses nothing.
    fixture
        .manager
        .archive(&id, "client", false, false)
        .unwrap();
    assert_eq!(fixture.manager.compute_pools(false).unwrap(), listed);
    let listed = fixture.manager.compute_pools(true).unwrap();
    assert_eq!(
        listed
            .iter()
            .find(|pool| pool.name == "gpu")
            .unwrap()
            .sessions,
        0
    );
}

#[test]
fn removed_ordinary_pool_retry_does_not_replay_dormant_session() {
    let mut fixture = Fixture::new();
    fixture.settings(&json!({"peer":{"provider":"docker","image":"base"}}));
    let id = new_id();
    let session = fixture.create(&id, "peer").unwrap();
    drop(session);
    fixture.reopen();
    fixture.settings(&json!({}));
    assert!(fixture.manager.loaded(&id).is_none());
    let error = fixture
        .manager
        .create_volumes(
            json!({"id":id,"inputs":[{"name":"checkout","directory":fixture.checkout}],
            "settings":{"provider":"codex","model":"test-model","permissions":"ask"},
            "pod":{"context":"peer"}}),
            Vec::new(),
            true,
            &CancellationToken::new(),
            &|_| {},
        )
        .err()
        .expect("unlisted pool unexpectedly admitted a retry");
    assert!(
        error.to_string().contains("list peer under compute"),
        "{error}"
    );
    assert!(fixture.manager.loaded(&id).is_none());
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn missing_microvm_owner_refuses_roots_and_never_falls_back() {
    let compute = Compute::installed();
    let recorded = json!({"id":new_id(),"pod":{
        "provider":"microvm", "context":"not-installed",
        "workspace":ev_protocol::MICROVM_WORKSPACE,
    }});
    let pod = session_pod(&recorded).unwrap();
    let check = compute.check(&pod).unwrap_err();
    assert!(
        check.contains("recorded microVM pool is unavailable"),
        "{check}"
    );
    let start = compute.start(&pod, &|_| {}, &|| false).err().unwrap();
    assert_eq!(start, SessionError::unavailable(&check));
    let connection = compute.connect(&pod).err().unwrap().to_string();
    assert_eq!(check, connection);
    let finalized = compute
        .finish_microvm(&pod, "some-generation", &mut |_| {
            panic!("missing owner must not publish a workspace")
        })
        .unwrap_err();
    assert!(finalized.to_string().contains(&check));
}
