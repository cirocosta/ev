use super::*;
use crate::{Arc, BTreeMap, Config, fs, json, new_id};
use ev_tools::worker::serve_socket;
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt as _;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Guests as local directories, each with a socket worker on a thread.
#[derive(Default)]
struct Fake {
    root: PathBuf,
    uids: Mutex<HashMap<String, String>>,
    /// Guests that exist but do not run.
    stopped: Mutex<Vec<String>>,
    resumes: AtomicUsize,
    fail_starts: AtomicUsize,
    unpacks: AtomicUsize,
    /// Make the next pack fail after streaming its archive.
    fail_pack: AtomicBool,
    /// Each guest started, as the runtime was asked for it.
    started: Mutex<Vec<Guest>>,
    snapshots: AtomicUsize,
    /// Make the next snapshot fail.
    fail_snapshot: AtomicBool,
}

impl Fake {
    fn guest_dir(&self, guest: &Guest) -> PathBuf {
        self.root.join(guest.name())
    }
    fn workspace(&self, guest: &Guest) -> PathBuf {
        self.guest_dir(guest).join("workspace")
    }
    fn uid(&self, guest: &Guest) -> Option<String> {
        self.uids.lock().unwrap().get(guest.name()).cloned()
    }
    /// The last pod started.
    fn last_pod(&self) -> Pod {
        match self.started.lock().unwrap().last() {
            Some(Guest::Pod(pod)) => pod.clone(),
            other => panic!("not a pod: {other:?}"),
        }
    }
}

impl Guests for Fake {
    fn check(
        &self,
        guest: &Guest,
        _: &dyn Fn(&str),
        _: &dyn Fn() -> bool,
    ) -> std::result::Result<(), String> {
        if guest.context() == "unreachable" {
            return Err("cannot reach context unreachable".into());
        }
        if matches!(guest, Guest::Container(container) if container.image == "no/such:image") {
            return Err("cannot pull no/such:image".into());
        }
        Ok(())
    }
    fn start(
        &self,
        guest: &Guest,
        progress: &dyn Fn(&str),
        _: &dyn Fn() -> bool,
    ) -> std::result::Result<String, String> {
        if self.fail_starts.load(Ordering::Relaxed) > 0 {
            self.fail_starts.fetch_sub(1, Ordering::Relaxed);
            return Err("the cluster is unreachable".into());
        }
        progress("starting the fake guest");
        self.started.lock().unwrap().push(guest.clone());
        let mut uids = self.uids.lock().unwrap();
        if let Some(uid) = uids.get(guest.name()) {
            return Ok(uid.clone());
        }
        let workspace = self.workspace(guest);
        fs::create_dir_all(&workspace).map_err(|e| e.to_string())?;
        let socket = self.guest_dir(guest).join("sock");
        std::thread::spawn(move || {
            let _ = serve_socket(ev_tools::ToolSet::new(workspace, BTreeMap::new()), &socket);
        });
        while !self.guest_dir(guest).join("sock").exists() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let uid = match guest {
            Guest::Pod(_) => new_id(),
            Guest::Container(_) => format!("{}{}", new_id(), new_id()),
        };
        uids.insert(guest.name().into(), uid.clone());
        Ok(uid)
    }
    fn unpacked(&self, guest: &Guest) -> std::result::Result<bool, String> {
        // as docker: every start makes a fresh container.
        Ok(matches!(guest, Guest::Pod(_)) && self.guest_dir(guest).join("unpacked").exists())
    }
    fn unpack(
        &self,
        guest: &Guest,
        _: &str,
        archive: &mut dyn Read,
    ) -> std::result::Result<(), String> {
        self.unpacks.fetch_add(1, Ordering::Relaxed);
        ev_store::volume::import_dir(archive, &self.workspace(guest), false)
            .map_err(|e| e.to_string())?;
        fs::write(self.guest_dir(guest).join("unpacked"), b"").map_err(|e| e.to_string())
    }
    fn state(&self, guest: &Guest, id: &str) -> std::result::Result<GuestState, String> {
        Ok(match self.uid(guest) {
            None => GuestState::Missing,
            Some(uid) if uid != id => GuestState::Replaced,
            Some(_)
                if self
                    .stopped
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|name| name == guest.name()) =>
            {
                GuestState::Stopped("exited, exit code 137".into())
            }
            Some(_) => GuestState::Running,
        })
    }
    fn resume(&self, guest: &Guest, _: &str) -> std::result::Result<(), String> {
        self.resumes.fetch_add(1, Ordering::Relaxed);
        self.stopped
            .lock()
            .unwrap()
            .retain(|name| name != guest.name());
        Ok(())
    }
    fn connect(&self, guest: &Guest, _: &str) -> io::Result<Link> {
        let stream = std::os::unix::net::UnixStream::connect(self.guest_dir(guest).join("sock"))?;
        Ok(Link {
            reader: Box::new(BufReader::new(stream.try_clone()?)),
            writer: Box::new(stream),
            guard: Box::new(()),
        })
    }
    fn pack(
        &self,
        guest: &Guest,
        _: &str,
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String> {
        let mut archive = Vec::new();
        ev_store::volume::export_dir(
            &self.workspace(guest),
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
        guest: &Guest,
        _: &str,
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String> {
        self.snapshots.fetch_add(1, Ordering::Relaxed);
        if self.fail_snapshot.swap(false, Ordering::Relaxed) {
            return Err("the cluster stopped answering".into());
        }
        // as docker exec, a stopped guest runs nothing.
        if self
            .stopped
            .lock()
            .unwrap()
            .iter()
            .any(|name| name == guest.name())
        {
            return Err("the container is not running".into());
        }
        let mut archive = Vec::new();
        ev_store::volume::snapshot_dir(
            &self.workspace(guest),
            &std::collections::BTreeSet::new(),
            &mut archive,
        )
        .map_err(|e| e.to_string())?;
        consume(&mut archive.as_slice())
    }
    fn gone(&self, guest: &Guest, _: Duration) -> std::result::Result<bool, String> {
        Ok(!self.uids.lock().unwrap().contains_key(guest.name()))
    }
    fn delete(&self, guest: &Guest) -> std::result::Result<(), String> {
        // a deleted guest takes its workspace and worker with it.
        self.uids.lock().unwrap().remove(guest.name());
        self.stopped
            .lock()
            .unwrap()
            .retain(|name| name != guest.name());
        let _ = fs::remove_dir_all(self.guest_dir(guest));
        Ok(())
    }
}

struct Fixture {
    root: PathBuf,
    manager: Manager,
    guests: Arc<Fake>,
    checkout: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("ev-pods-{}", new_id()));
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
        let guests = Arc::new(Fake {
            root: root.join("cluster"),
            ..Fake::default()
        });
        config.guests = guests.clone();
        fs::create_dir_all(&config.config_directory).unwrap();
        let checkout = root.join("checkout");
        fs::create_dir_all(checkout.join("src")).unwrap();
        fs::write(checkout.join("src/lib.rs"), "fn main() {}\n").unwrap();
        Self {
            manager: Manager::open(config).unwrap(),
            root,
            guests,
            checkout,
        }
    }

    fn create(&self, id: &str, context: &str) -> Result<Arc<Session>> {
        self.create_in(id, "pod", context)
    }

    /// Create a session whose tools run in a `kind` guest of `context`.
    fn create_in(&self, id: &str, kind: &str, context: &str) -> Result<Arc<Session>> {
        let mut request = json!({"id":id,"inputs":[{"name":".","directory":self.checkout}],
            "settings":{"provider":"codex","model":"test-model","permissions":"ask"}});
        request[kind] = json!({"context":context});
        self.manager
            .create_volumes(request, Vec::new(), &CancellationToken::new(), &|_| {})
    }

    fn guest(session: &Session) -> Guest {
        let description = lock(&session.inner).state.session.clone();
        session_guest(&description).unwrap()
    }

    fn pod(session: &Session) -> Pod {
        match Self::guest(session) {
            Guest::Pod(pod) => pod,
            other @ Guest::Container(_) => panic!("not a pod: {other:?}"),
        }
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

/// The identity of the session's guest, as last recorded.
fn recorded(session: &Session) -> Option<String> {
    let owner = lock(&session.inner);
    guest_id(&owner.state)
}

#[test]
fn a_pod_runs_the_tools_and_hands_its_workspace_back_on_close() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create(&id, "kind-ev").unwrap();
    let pod = Fixture::pod(&session);
    let guest = Fixture::guest(&session);
    assert_eq!(pod.name, format!("ev-{id}"));
    assert_eq!(pod.namespace, "ev");
    assert_eq!(pod.image, IMAGE);
    assert_eq!(pod.limits, ev_remote::pod::Limits::default());
    assert!(lock(&session.inner).state.runnable());
    assert!(recorded(&session).is_some());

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
        &call("shell", json!({"action":"run","command":"ls src"})),
        &never,
    );
    assert!(shell.text.contains("lib.rs"), "{}", shell.text);
    // the files live in the pod until the session closes.
    assert!(fixture.guests.workspace(&guest).join("notes.md").is_file());
    assert!(!cwd(&session).join("notes.md").exists());
    assert!(!tools.specs().iter().any(|spec| spec.name == "subagent"));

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
    assert!(cwd(&session).join("src/lib.rs").is_file());
    assert_eq!(fixture.guests.uid(&guest), None);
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
    let guest = Fixture::guest(&session);
    let first = recorded(&session).unwrap();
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
    fixture.manager.checkpoint_guest(&session).unwrap();
    write("late.md");
    fixture.guests.delete(&guest).unwrap();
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
    let second = recorded(&session).unwrap();
    assert_ne!(first, second);

    // a pod this session never used is replaced, not used.
    fixture
        .guests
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
fn a_failed_start_is_resumed_by_the_same_request() {
    let fixture = Fixture::new();
    let id = new_id();
    fixture.guests.fail_starts.store(1, Ordering::Relaxed);
    let error = fixture.create(&id, "kind-ev").err().unwrap();
    assert!(error.to_string().contains("unreachable"), "{error}");
    assert!(fixture.manager.path(&id).exists());
    let session = fixture.create(&id, "kind-ev").unwrap();
    assert!(lock(&session.inner).state.runnable());
    assert_eq!(fixture.guests.unpacks.load(Ordering::Relaxed), 1);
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
    fixture.guests.fail_pack.store(true, Ordering::Relaxed);
    let error = fixture
        .manager
        .archive(&id, "client", false, false)
        .unwrap_err();
    assert!(
        error.to_string().contains("closing again retries"),
        "{error}"
    );
    assert!(!cwd(&session).join("result.txt").exists());
    assert!(fixture.guests.uid(&Fixture::guest(&session)).is_some());
    // each ev close is a new client; the retry must not need the first.
    session.claim("retry").unwrap();
    fixture.manager.archive(&id, "retry", false, false).unwrap();
    assert!(cwd(&session).join("result.txt").is_file());
}

#[test]
fn discarding_or_never_starting_keeps_the_volume_as_it_is() {
    let fixture = Fixture::new();
    // a replaced pod's files are not copied back; it is removed, and the
    // volume keeps its last copy.
    let id = new_id();
    let session = fixture.create(&id, "kind-ev").unwrap();
    let pod = Fixture::pod(&session);
    let guest = Fixture::guest(&session);
    fixture
        .guests
        .uids
        .lock()
        .unwrap()
        .insert(pod.name.clone(), new_id());
    fixture
        .manager
        .archive(&id, "client", false, false)
        .unwrap();
    assert!(fixture.guests.uid(&guest).is_none());
    assert!(cwd(&session).join("src/lib.rs").is_file());

    // a session whose pod never became ready closes without a copy back.
    let id = new_id();
    fixture.guests.fail_starts.store(1, Ordering::Relaxed);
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
            json!({"id":id,"inputs":[{"name":".","directory":directory}],
                "settings":{"provider":"codex","model":"test-model","permissions":"ask"},
                "pod":{"context":"kind-ev"}}),
            Vec::new(),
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
            json!({"id":new_id(),"inputs":[{"name":".","directory":fixture.checkout}],
                "settings":{"provider":"claude","model":"claude-sonnet-5-5",
                    "effort":"medium","permissions":"full-access"},
                "pod":{"context":"kind-test"}}),
            Vec::new(),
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
    let started = fixture.guests.last_pod();
    let environment = &started.environment;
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
        fs::write(&settings, json!({"pods": {"kind-test": entry}}).to_string()).unwrap();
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
    let started = fixture.guests.last_pod();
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
            .contains("pods.kind-test.spec cannot set containers"),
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
            refused.to_string().contains("pods.kind-test.mounts"),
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
    fixture.manager.checkpoint_guest(&session).unwrap();
    assert_eq!(
        fs::read_to_string(cwd(&session).join("notes.md")).unwrap(),
        "turn one\n"
    );
    write("turn two\n");
    // a replaced pod's files never reach the volume.
    fixture
        .guests
        .uids
        .lock()
        .unwrap()
        .insert(pod.name.clone(), "another".into());
    fixture.manager.checkpoint_guest(&session).unwrap();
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
fn turns_that_ran_nothing_in_the_pod_copy_nothing() {
    let fixture = Fixture::new();
    let session = fixture.create(&new_id(), "kind-ev").unwrap();
    fixture.manager.checkpoint_guest(&session).unwrap();
    assert_eq!(fixture.guests.snapshots.load(Ordering::Relaxed), 0);
    // reads change nothing to copy.
    let read = session.toolset().execute(
        &call("glob_files", json!({"pattern":"*"})),
        &AtomicBool::new(false),
    );
    assert!(!read.failed, "{}", read.text);
    fixture.manager.checkpoint_guest(&session).unwrap();
    assert_eq!(fixture.guests.snapshots.load(Ordering::Relaxed), 0);
    let wrote = session.toolset().execute(
        &call("write_file", json!({"path":"a.md","content":"a\n"})),
        &AtomicBool::new(false),
    );
    assert!(!wrote.failed, "{}", wrote.text);
    // a failed copy stays pending and is tried again.
    fixture.guests.fail_snapshot.store(true, Ordering::Relaxed);
    assert!(fixture.manager.checkpoint_guest(&session).is_err());
    fixture.manager.checkpoint_guest(&session).unwrap();
    assert_eq!(
        fs::read_to_string(cwd(&session).join("a.md")).unwrap(),
        "a\n"
    );
    let copies = fixture.guests.snapshots.load(Ordering::Relaxed);
    fixture.manager.checkpoint_guest(&session).unwrap();
    assert_eq!(fixture.guests.snapshots.load(Ordering::Relaxed), copies);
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
    fixture.guests.fail_starts.store(1, Ordering::Relaxed);
    assert!(fixture.create(&id, "kind-ev").is_err());
    let info = fixture.manager.get(&id).unwrap().info();
    assert_eq!(info["status"], "provisioning", "{info}");
    assert!(info["provisioning"]["error"].is_object(), "{info}");
    fixture.create(&id, "kind-ev").unwrap();
    assert_eq!(fixture.manager.get(&id).unwrap().info()["status"], "idle");
}

#[test]
fn a_closed_session_that_restarted_its_pod_can_be_forked() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create(&id, "kind-ev").unwrap();

    let guest = Fixture::guest(&session);
    let tools = session.toolset();
    let never = AtomicBool::new(false);
    fixture.guests.delete(&guest).unwrap();
    tools.close();
    let read = tools.execute(&call("read_file", json!({"path":"src/lib.rs"})), &never);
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
            json!({"pods": {"kind-test": {"idle": idle}}}).to_string(),
        )
        .unwrap();
        fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();
    };
    configure("soon");
    assert!(fixture.create(&new_id(), "kind-test").is_err());
    configure("1s");
    let session = fixture.create(&new_id(), "kind-test").unwrap();

    let guest = Fixture::guest(&session);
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
            json!({"action":"run","command":"sleep 3","yield_ms":0}),
        ),
        &never,
    );
    assert!(!started.failed, "{}", started.text);
    session.submit("client", crate::tests::input("go")).unwrap();
    crate::tests::done(&session);
    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert!(fixture.guests.uid(&guest).is_some());

    // once idle with nothing running, the pod goes, and returns on use.
    // the worker is asked, so a command that ended after the last call
    // no longer holds the pod.
    std::thread::sleep(std::time::Duration::from_secs(2));
    session
        .submit("client", crate::tests::input("again"))
        .unwrap();
    crate::tests::wait(|| fixture.guests.uid(&guest).is_none());
    tools.close();
    let read = tools.execute(&call("read_file", json!({"path":"kept.md"})), &never);
    assert!(read.text.starts_with("note:"), "{}", read.text);
    assert!(read.text.contains("kept"), "{}", read.text);
}

#[test]
fn a_container_runs_the_tools_and_hands_its_workspace_back_on_close() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create_in(&id, "container", "default").unwrap();
    let container = Fixture::guest(&session);
    let Guest::Container(described) = &container else {
        panic!("not a container: {container:?}");
    };
    assert_eq!(described.name, format!("ev-{id}"));
    assert_eq!(
        (described.image.as_str(), described.memory.as_str()),
        (IMAGE, "4g")
    );
    assert_eq!(recorded(&session).unwrap().len(), 64);
    // the same identity asking for a pod is another request.
    let other = fixture.create(&id, "default").err().unwrap();
    assert!(other.message.contains("different"), "{other}");

    let tools = session.toolset();
    let never = AtomicBool::new(false);
    let wrote = tools.execute(
        &call("write_file", json!({"path":"out.txt","content":"built\n"})),
        &never,
    );
    assert!(!wrote.failed, "{}", wrote.text);
    assert!(!cwd(&session).join("out.txt").exists());
    assert!(!tools.specs().iter().any(|spec| spec.name == "subagent"));
    let refused = session
        .save_file("client", json!({"path":"x","content":"y","version":""}))
        .unwrap_err();
    assert!(refused.message.contains("container"), "{refused}");

    fixture
        .manager
        .archive(&id, "client", false, false)
        .unwrap();
    assert_eq!(
        fs::read_to_string(cwd(&session).join("out.txt")).unwrap(),
        "built\n"
    );
    assert_eq!(fixture.guests.uid(&container), None);
}

#[test]
fn a_stopped_container_is_started_again_by_tools_and_by_close() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create_in(&id, "container", "default").unwrap();
    let container = Fixture::guest(&session);
    let first = recorded(&session).unwrap();
    let tools = session.toolset();
    let never = AtomicBool::new(false);
    tools.execute(
        &call("write_file", json!({"path":"kept.txt","content":"x"})),
        &never,
    );
    let stop = || {
        // dropping the link makes the next call reconnect, as after a stop.
        tools.close();
        fixture
            .guests
            .stopped
            .lock()
            .unwrap()
            .push(container.name().into());
    };
    stop();
    // its files are intact, so it starts again rather than anew.
    let read = tools.execute(&call("read_file", json!({"path":"kept.txt"})), &never);
    assert!(!read.failed, "{}", read.text);
    assert!(
        read.text
            .starts_with("note: the session's container had stopped"),
        "{}",
        read.text
    );
    assert_eq!(recorded(&session).unwrap(), first);
    stop();
    fixture
        .manager
        .archive(&id, "client", false, false)
        .unwrap();
    assert_eq!(fixture.guests.resumes.load(Ordering::Relaxed), 2);
    assert!(cwd(&session).join("kept.txt").is_file());
}

#[test]
fn a_lost_container_starts_again_from_the_last_copy() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create_in(&id, "container", "default").unwrap();
    let container = Fixture::guest(&session);
    let first = recorded(&session).unwrap();
    let tools = session.toolset();
    let never = AtomicBool::new(false);
    let wrote = tools.execute(
        &call("write_file", json!({"path":"turn.md","content":"kept\n"})),
        &never,
    );
    assert!(!wrote.failed, "{}", wrote.text);
    fixture.manager.checkpoint_guest(&session).unwrap();
    fixture.guests.delete(&container).unwrap();
    tools.close();
    let read = tools.execute(&call("read_file", json!({"path":"turn.md"})), &never);
    assert!(
        read.text
            .starts_with("note: the session's container was gone"),
        "{}",
        read.text
    );
    assert!(read.text.contains("kept"), "{}", read.text);
    let second = recorded(&session).unwrap();
    assert_ne!(first, second);
    assert_eq!(second.len(), 64);
    assert!(
        lock(&session.inner)
            .journal
            .records
            .iter()
            .any(|record| record["type"] == "container.restart")
    );
    fixture
        .manager
        .archive(&id, "client", false, false)
        .unwrap();
    assert!(cwd(&session).join("turn.md").is_file());
}

#[test]
fn container_settings_must_name_a_docker_size_and_a_duration() {
    let fixture = Fixture::new();
    let settings = fixture
        .manager
        .config
        .config_directory
        .join("settings.json");
    for (entry, expected) in [
        (json!({"memory":"4Gi"}), "Docker size"),
        (json!({"idle":"soon"}), "containers.default.idle"),
    ] {
        fs::write(
            &settings,
            json!({"containers": {"default": entry}}).to_string(),
        )
        .unwrap();
        fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();
        let id = new_id();
        let error = fixture
            .create_in(&id, "container", "default")
            .err()
            .unwrap();
        assert!(error.to_string().contains(expected), "{error}");
        assert!(!fixture.manager.path(&id).exists());
    }
}

#[test]
fn idle_containers_are_freed_only_once_their_turn_came_home() {
    let fixture = Fixture::new();
    let settings = fixture
        .manager
        .config
        .config_directory
        .join("settings.json");
    fs::write(
        &settings,
        json!({"containers": {"default": {"idle": "1s"}}}).to_string(),
    )
    .unwrap();
    fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();
    let session = fixture
        .create_in(&new_id(), "container", "default")
        .unwrap();
    let container = Fixture::guest(&session);
    let tools = session.toolset();
    let never = AtomicBool::new(false);
    let wrote = tools.execute(
        &call("write_file", json!({"path":"turn.md","content":"kept\n"})),
        &never,
    );
    assert!(!wrote.failed, "{}", wrote.text);
    // a stopped container runs no checkpoint, so it holds the turn's only
    // copy and is kept past its idle time.
    tools.close();
    fixture
        .guests
        .stopped
        .lock()
        .unwrap()
        .push(container.name().into());
    session.submit("client", crate::tests::input("go")).unwrap();
    crate::tests::done(&session);
    std::thread::sleep(std::time::Duration::from_millis(2500));
    assert!(fixture.guests.uid(&container).is_some());
    assert!(!cwd(&session).join("turn.md").exists());

    // once a checkpoint brings the turn home, the idle container goes.
    let read = tools.execute(&call("read_file", json!({"path":"turn.md"})), &never);
    assert!(read.text.starts_with("note:"), "{}", read.text);
    session
        .submit("client", crate::tests::input("again"))
        .unwrap();
    crate::tests::wait(|| fixture.guests.uid(&container).is_none());
    assert!(cwd(&session).join("turn.md").is_file());
    // nothing of the workspace was lost, and the note says so.
    tools.close();
    let read = tools.execute(&call("read_file", json!({"path":"turn.md"})), &never);
    assert!(
        read.text
            .starts_with("note: the session's container was freed while idle"),
        "{}",
        read.text
    );
}

#[test]
fn what_a_command_writes_after_the_turn_survives_an_idle_free() {
    let fixture = Fixture::new();
    let settings = fixture
        .manager
        .config
        .config_directory
        .join("settings.json");
    fs::write(
        &settings,
        json!({"containers": {"default": {"idle": "3s"}}}).to_string(),
    )
    .unwrap();
    fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();
    let session = fixture
        .create_in(&new_id(), "container", "default")
        .unwrap();
    let container = Fixture::guest(&session);
    let tools = session.toolset();
    let never = AtomicBool::new(false);
    // the command is still running when the turn's copy is made.
    let started = tools.execute(
        &call(
            "shell",
            json!({"action":"run","command":"sleep 1; echo late > late.md","yield_ms":0}),
        ),
        &never,
    );
    assert!(!started.failed, "{}", started.text);
    session.submit("client", crate::tests::input("go")).unwrap();
    crate::tests::done(&session);
    crate::tests::wait(|| fixture.guests.uid(&container).is_none());
    tools.close();
    let read = tools.execute(&call("read_file", json!({"path":"late.md"})), &never);
    assert!(read.text.contains("late"), "{}", read.text);
}

#[test]
fn containers_commit_as_the_server_account() {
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
    fixture
        .create_in(&new_id(), "container", "default")
        .unwrap();
    let started = fixture.guests.started.lock().unwrap().last().cloned();
    let Some(Guest::Container(container)) = started else {
        panic!("no container started: {started:?}");
    };
    assert_eq!(container.environment["GIT_CONFIG_VALUE_0"], "Ada Lovelace");
}

#[test]
fn docker_memory_sizes() {
    for value in ["512m", "8g", "4G", "6291456"] {
        assert!(docker_memory(value), "should accept {value:?}");
    }
    for value in ["4Gi", "1.5g", "", "-1g", "g", "0", "0g", "1024", "1b", "5m"] {
        assert!(!docker_memory(value), "should reject {value:?}");
    }
}

/// Container sessions on a real Docker daemon. Needs Docker, which pulls
/// `debian:bookworm-slim` when it is missing, and a static worker in
/// `EV_POD_WORKER`.
#[test]
#[ignore = "needs Docker and a static worker"]
fn live_containers_survive_restarts_and_interrupted_closes() {
    let mut fixture = Fixture::new();
    let mut config = (*fixture.manager.config).clone();
    config.guests = Arc::new(Installed::new());
    fixture.manager.shutdown().unwrap();
    fixture.manager = Manager::open(config).unwrap();
    let docker = |args: &[&str]| {
        let output = std::process::Command::new("docker")
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "docker {args:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let never = AtomicBool::new(false);
    let start = |id: &str| {
        let session = fixture
            .manager
            .create_volumes(
                json!({"id":id,"inputs":[{"name":".","directory":fixture.checkout}],
                    "settings":{"provider":"codex","model":"test-model","permissions":"ask"},
                    "container":{"context":"default","image":"debian:bookworm-slim"}}),
                Vec::new(),
                &CancellationToken::new(),
                &|step| eprintln!("{step}"),
            )
            .unwrap();
        let container = recorded(&session).unwrap();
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
    let settled = |id: &str, session: &Session| {
        fixture.manager.archive(id, "client", false, false).unwrap();
        assert_eq!(
            fs::read_to_string(cwd(session).join("out.txt")).unwrap(),
            "built\n"
        );
        let label = format!("label=ev.session={id}");
        assert_eq!(docker(&["ps", "-aq", "--filter", &label]), "");
        assert_eq!(docker(&["volume", "ls", "-q", "--filter", &label]), "");
    };

    // a restart empties /ev; the next connection places the worker again.
    let id = new_id();
    let (session, container) = start(&id);
    assert!(run(&session, "cat src/lib.rs").contains("fn main"));
    run(&session, "echo built > out.txt");
    docker(&["restart", &container]);
    session.toolset().close();
    assert!(run(&session, "cat out.txt").contains("built"));
    // a pack cut short has stopped the worker; closing still copies back.
    let pack = format!(
        "/ev/ev worker pack {} /ev/sock | head -c 100 > /dev/null",
        cwd(&session).display()
    );
    // pack kills everything but PID 1 and itself, this shell included, so
    // its exit status says nothing.
    let _ = std::process::Command::new("docker")
        .args(["exec", &container, "sh", "-c", &pack])
        .output();
    settled(&id, &session);

    // a container stopped by hand is started once to copy it back.
    let id = new_id();
    let (session, container) = start(&id);
    run(&session, "echo built > out.txt");
    docker(&["stop", &container]);
    settled(&id, &session);

    // a checkpoint copies a running container's work home; a stopped one
    // starts again on the next call, and a removed one starts anew from
    // the last copy.
    let id = new_id();
    let (session, first) = start(&id);
    run(&session, "echo built > out.txt");
    fixture.manager.checkpoint_guest(&session).unwrap();
    assert_eq!(
        fs::read_to_string(cwd(&session).join("out.txt")).unwrap(),
        "built\n"
    );
    docker(&["stop", &first]);
    session.toolset().close();
    let resumed = run(&session, "cat out.txt");
    assert!(
        resumed.starts_with("note: the session's container had stopped"),
        "{resumed}"
    );
    assert_eq!(recorded(&session).unwrap(), first);
    run(&session, "echo late > late.txt");
    docker(&["rm", "--force", "--volumes", &first]);
    session.toolset().close();
    let restarted = run(&session, "cat out.txt; ls");
    assert!(
        restarted.starts_with("note: the session's container was gone"),
        "{restarted}"
    );
    assert!(!restarted.contains("late.txt"), "{restarted}");
    assert_ne!(recorded(&session).unwrap(), first);
    settled(&id, &session);
}

#[test]
fn a_container_whose_image_cannot_be_pulled_records_nothing() {
    let fixture = Fixture::new();
    let id = new_id();
    let error = fixture
        .manager
        .create_volumes(
            json!({"id":id,"inputs":[{"name":".","directory":fixture.checkout}],
                "settings":{"provider":"codex","model":"test-model","permissions":"ask"},
                "container":{"context":"default","image":"no/such:image"}}),
            Vec::new(),
            &CancellationToken::new(),
            &|_| {},
        )
        .err()
        .unwrap();
    assert!(error.message.contains("cannot pull"), "{error}");
    assert!(!fixture.manager.path(&id).exists());
}
