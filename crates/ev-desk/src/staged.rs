//! Staged worlds for the screenshots: a source that lists the sessions
//! it is given and replays hand-made journals into them. The firehose
//! writes plausible sessions; these are the ones that show a feature (a
//! long prompt, a tall older answer, marks in the sidebar) in a known
//! state.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use ev_live::{
    BoxFuture, DirectoryUpdate, MachineStatus, SessionKey, SessionStatus, Signal, Source, Summary,
};
use serde_json::json;
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

/// The id of the one session of the messages world that has a journal.
pub const MESSAGES_ID: &str = "0123456789abcdef0123456789abcdef";

/// A source of a directory and of journals.
pub struct Staged {
    updates: Vec<DirectoryUpdate>,
    journals: HashMap<String, Vec<ev_protocol::Event>>,
    /// The lines of those journals as a server has them, for a page that
    /// shows them to the letter.
    recorded: HashMap<String, Vec<serde_json::Value>>,
    /// The client that controls every session, as the live frame says.
    controller: String,
    /// The blobs the sessions keep, by reference.
    blobs: HashMap<String, Arc<[u8]>>,
    /// What the notification stream of every machine starts with, when
    /// the world has one.
    notices: Option<Vec<ev_live::Notification>>,
    /// What the memory store of every machine lists: its facts and the
    /// open proposals, when the world has one.
    memory: Option<(Arc<ev_live::MemoryList>, Arc<[ev_live::Proposal]>)>,
    /// Counts the asks of a server's host, which a world with memory
    /// reports (the machine page's poses): its load follows them.
    infos: Arc<std::sync::atomic::AtomicU64>,
    /// The text the model streams in every session's running turn, as
    /// the live frame carries it.
    streaming: String,
    /// After the chart's first dozen reports, the explicit check is
    /// held or refused for the Refresh showcase poses.
    machine_refresh: Option<bool>,
    /// the dedicated approvals world accepts requests without a journal update.
    approval_requests: bool,
    /// a dedicated missing-session world returns this on every attempt.
    missing_reason: Option<Arc<str>>,
    home_folders: usize,
    /// The assistants of the machines that have one.
    assistants: Vec<SessionKey>,
    #[cfg(all(test, target_os = "macos"))]
    fork: Option<CaptureFork>,
}

#[cfg(all(test, target_os = "macos"))]
struct CaptureFork {
    release: tokio::sync::watch::Receiver<bool>,
    target: std::sync::Mutex<Option<SessionKey>>,
}

impl Staged {
    /// A source that lists `updates` and replays `journals` by session id.
    pub fn new(
        updates: Vec<DirectoryUpdate>,
        journals: HashMap<String, Vec<ev_protocol::Event>>,
    ) -> Self {
        Self {
            updates,
            journals,
            recorded: HashMap::new(),
            controller: String::new(),
            blobs: HashMap::new(),
            notices: None,
            memory: None,
            infos: Arc::default(),
            streaming: String::new(),
            machine_refresh: None,
            approval_requests: false,
            missing_reason: None,
            home_folders: 0,
            assistants: Vec::new(),
            #[cfg(all(test, target_os = "macos"))]
            fork: None,
        }
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn capture_fork_target(&self) -> Option<SessionKey> {
        self.fork.as_ref()?.target.lock().unwrap().clone()
    }

    /// accept only control/decision requests, leaving their journal unsettled.
    pub(crate) fn accepting_approvals(mut self) -> Self {
        self.approval_requests = true;
        self
    }

    #[cfg(any(test, target_os = "macos"))]
    pub(crate) fn missing_reason(mut self, why: &str) -> Self {
        self.missing_reason = Some(why.into());
        self
    }

    /// The same source whose sessions' running turns stream `text`.
    #[must_use]
    pub fn streaming(mut self, text: &str) -> Self {
        text.clone_into(&mut self.streaming);
        self
    }

    /// The same source whose memory store lists `facts` and `proposals`
    /// and keeps every write it is sent from happening.
    #[must_use]
    pub fn with_memory(
        mut self,
        facts: ev_live::MemoryList,
        proposals: Vec<ev_live::Proposal>,
    ) -> Self {
        self.memory = Some((Arc::new(facts), proposals.into()));
        self
    }

    /// A machine-page refresh pose: false holds discovery, true refuses
    /// it, after enough good reports to draw the chart history.
    #[must_use]
    pub fn with_machine_refresh(mut self, refused: bool) -> Self {
        self.machine_refresh = Some(refused);
        self
    }

    /// The same source whose servers stream `notices` as their snapshot.
    #[must_use]
    pub fn with_notifications(mut self, notices: Vec<ev_live::Notification>) -> Self {
        self.notices = Some(notices);
        self
    }

    /// The same source with `client` controlling its sessions.
    #[must_use]
    pub fn controlled_by(mut self, client: &str) -> Self {
        client.clone_into(&mut self.controller);
        self
    }

    /// The same source whose machines have these assistants.
    #[must_use]
    pub fn with_assistants(mut self, assistants: Vec<SessionKey>) -> Self {
        self.assistants = assistants;
        self
    }

    /// The same source keeping `blobs` (reference, bytes).
    #[must_use]
    pub fn with_blobs(mut self, blobs: impl IntoIterator<Item = (String, Vec<u8>)>) -> Self {
        self.blobs = blobs
            .into_iter()
            .map(|(reference, bytes)| (reference, Arc::from(bytes)))
            .collect();
        self
    }
}

/// A names-only Home fixture for the native capture and window timing.
#[cfg(any(all(test, target_os = "macos"), feature = "perf"))]
pub(crate) fn home_folders(folders: usize) -> Staged {
    let mut world = Staged::new(
        vec![DirectoryUpdate::Listing {
            machine: "local".into(),
            sessions: Vec::new(),
        }],
        HashMap::new(),
    );
    world.home_folders = folders;
    world
}

impl Source for Staged {
    fn has_assistant(
        &self,
        machine: Arc<str>,
    ) -> BoxFuture<'static, Result<bool, ev_live::RequestError>> {
        let has = self.assistants.iter().any(|key| key.machine == machine);
        Box::pin(async move { Ok(has) })
    }

    fn assistant(
        &self,
        machine: Arc<str>,
    ) -> BoxFuture<'static, Result<ev_live::CreatedSession, ev_live::RequestError>> {
        let key = self.assistants.iter().find(|key| key.machine == machine);
        let key = key.cloned();
        Box::pin(async move {
            key.map(|key| ev_live::CreatedSession {
                key,
                incarnation: None,
            })
            .ok_or_else(|| ev_live::RequestError::new("no assistant"))
        })
    }

    fn host_directories(
        &self,
        machine: Arc<str>,
        path: String,
    ) -> BoxFuture<'static, Result<ev_live::HostDirectoryReply, ev_live::RequestError>> {
        let count = self.home_folders;
        Box::pin(async move {
            if count == 0 || &*machine != "local" {
                return Err(ev_live::RequestError::new("folder listing unavailable"));
            }
            let names = match path.as_str() {
                "~/workspace/" if count == 2_000 => {
                    (0..count).map(|i| format!("project-{i:04}")).collect()
                }
                "~/workspace/" => ["docs", "ev", "ev-website", "notes", "scratch", "tools"]
                    .into_iter()
                    .map(ToString::to_string)
                    .collect(),
                "~/workspace/ev/" => ["crates", "docs", "scripts"]
                    .into_iter()
                    .map(ToString::to_string)
                    .collect(),
                "~/" => ["Documents", "workspace"]
                    .into_iter()
                    .map(ToString::to_string)
                    .collect(),
                _ => Vec::new(),
            };
            Ok(ev_protocol::HostDirectories {
                names,
                truncated: false,
            }
            .into())
        })
    }

    #[cfg(all(test, target_os = "macos"))]
    fn fork(
        &self,
        source: SessionKey,
        request: ev_live::ForkRequest,
    ) -> BoxFuture<'static, Result<ev_live::Forked, ev_live::RequestError>> {
        let Some(fork) = &self.fork else {
            return Box::pin(async { Err(ev_live::RequestError::new("no staged fork")) });
        };
        assert!(
            request.input.is_none(),
            "capture stages a fork without input"
        );
        let target = SessionKey::new(&source.machine, &request.target);
        *fork.target.lock().unwrap() = Some(target.clone());
        let mut release = fork.release.clone();
        Box::pin(async move {
            release
                .wait_for(|ready| *ready)
                .await
                .map_err(|_| ev_live::RequestError::new("staged fork gate closed"))?;
            Ok(ev_live::Forked {
                target,
                incarnation: Some("staged".into()),
                first_input: Ok(()),
            })
        })
    }

    fn request(
        &self,
        _: SessionKey,
        command: ev_live::Command,
    ) -> BoxFuture<'static, Result<(), ev_live::RequestError>> {
        let accepted = self.approval_requests
            && matches!(
                command,
                ev_live::Command::Claim | ev_live::Command::Decide { .. }
            );
        Box::pin(async move {
            if accepted {
                Ok(())
            } else {
                Err(ev_live::RequestError::new("this source sends no commands"))
            }
        })
    }

    fn refresh_machine(
        &self,
        _: Arc<str>,
    ) -> BoxFuture<'static, Result<(), ev_live::RequestError>> {
        let pose = self
            .machine_refresh
            .filter(|_| self.infos.load(std::sync::atomic::Ordering::Relaxed) >= 12);
        Box::pin(async move {
            match pose {
                Some(true) => Err(ev_live::RequestError::new("connection refused")),
                Some(false) => std::future::pending().await,
                None => Ok(()),
            }
        })
    }

    /// A world with memory reports a host whose load waves with each
    /// ask, so the machine page's charts show a history; others refuse,
    /// as before.
    fn info(
        &self,
        machine: Arc<str>,
    ) -> BoxFuture<'static, Result<ev_client::Info, ev_live::RequestError>> {
        let n = self
            .infos
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let hosted = self.memory.is_some();
        Box::pin(async move {
            if !hosted {
                return Err(ev_live::RequestError::new(
                    "this source has no server information",
                ));
            }
            let wave = [3.0, 4.2, 5.1, 4.4, 2.9, 1.8, 2.6, 6.3, 5.0, 3.7, 2.2, 3.4];
            let load = wave[usize::try_from(n % 12).unwrap_or(0)];
            let info = json!({
                "api": 4, "name": &*machine, "build": "2026.11.15-staged",
                "defaults": {"model": "synthetic", "effort": "medium", "permissions": "ask"},
                "host": {"os": "macos", "arch": "arm64", "cpus": 8, "load1": load,
                    "mem_total": 32u64 << 30, "mem_available": (10u64 + n % 6) << 30,
                    "uptime": 3 * 86_400 + 4 * 3600, "shells": 2,
                    "disk": {"path": "/", "total": 1000u64 << 30, "available": 412u64 << 30}},
            });
            serde_json::from_value(info).map_err(|e| ev_live::RequestError::new(&e.to_string()))
        })
    }

    fn machine_report(
        &self,
        _machine: Arc<str>,
    ) -> BoxFuture<'static, Result<ev_client::MachineReport, ev_live::RequestError>> {
        Box::pin(async { Ok(ev_client::MachineReport::default()) })
    }

    fn follow(
        &self,
        session: SessionKey,
        _after: u64,
        cancel: CancellationToken,
        out: Sender<ev_live::Batch>,
    ) -> BoxFuture<'static, ()> {
        if let Some(why) = self.missing_reason.clone() {
            return Box::pin(async move {
                let _ = out
                    .send(ev_live::Batch::now(vec![Signal::MissingReason(why)]))
                    .await;
            });
        }
        let events = self.journals.get(&*session.id).cloned();
        #[cfg(all(test, target_os = "macos"))]
        let events = events.or_else(|| {
            let fork = self.fork.as_ref()?;
            (fork.target.lock().unwrap().as_ref() == Some(&session))
                .then(|| capture_journal(&session.id, "Rollback fork", CAPTURE_DEPLOY))
        });
        let controller = self.controller.clone();
        let streaming = self.streaming.clone();
        Box::pin(async move {
            let Some(events) = events else {
                let _ = out.send(ev_live::Batch::now(vec![Signal::Missing])).await;
                cancel.cancelled().await;
                return;
            };
            let (origin, _retire) = ev_live::DirectoryRoute::staged();
            let mut signals = vec![
                Signal::Connected,
                Signal::FollowOrigin(Arc::new(origin)),
                Signal::Lineage("staged".into()),
            ];
            signals.extend(events.into_iter().map(|e| Signal::Event(Box::new(e))));
            let live = serde_json::from_value(json!({
                "seq": 0, "time": "2026-10-18T12:00:00+02:00", "type": "live",
                "live": {"status": {"activity": ""}, "controller": controller, "text": streaming}}))
            .expect("a live frame");
            signals.push(Signal::Event(Box::new(live)));
            let _ = out.send(ev_live::Batch::now(signals)).await;
            cancel.cancelled().await;
        })
    }

    fn transcript_route(
        &self,
        _machine: &str,
        origin: &ev_live::DirectoryRoute,
    ) -> Option<ev_live::DirectoryRoute> {
        Some(origin.clone())
    }

    fn records(
        &self,
        session: SessionKey,
        _expected: String,
        _route: ev_live::DirectoryRoute,
        after: u64,
    ) -> BoxFuture<'static, Result<bytes::Bytes, ev_live::RequestError>> {
        if let Some(lines) = self.recorded.get(&*session.id) {
            let at = usize::try_from(after).unwrap_or(usize::MAX);
            let page: Vec<u8> = lines
                .iter()
                .skip(at)
                .flat_map(|line| format!("{line}\n").into_bytes())
                .collect();
            return Box::pin(async { Ok(page.into()) });
        }
        let mut lines = Vec::new();
        for event in self.journals.get(&*session.id).into_iter().flatten() {
            if event.seq > after {
                serde_json::to_writer(&mut lines, event).expect("a staged event");
                lines.push(b'\n');
            }
        }
        Box::pin(async { Ok(lines.into()) })
    }

    fn list_dir(
        &self,
        _session: SessionKey,
        path: String,
    ) -> BoxFuture<'static, Result<ev_live::DirectoryListing, ev_live::RequestError>> {
        Box::pin(async move { Ok(workspace(&path)) })
    }

    fn file_status(
        &self,
        _session: SessionKey,
        path: String,
    ) -> BoxFuture<'static, Result<ev_live::DirectoryStatus, ev_live::RequestError>> {
        let entries = match path.as_str() {
            "crates/app" => HashMap::from([
                ("main.rs".to_owned(), "M".to_owned()),
                ("notes.md".to_owned(), "?".to_owned()),
            ]),
            _ => HashMap::new(),
        };
        Box::pin(async move { Ok(ev_live::DirectoryStatus { path, entries }) })
    }

    fn blob(
        &self,
        _session: SessionKey,
        reference: Arc<str>,
    ) -> BoxFuture<'static, Result<Arc<[u8]>, ev_live::RequestError>> {
        let held = self.blobs.get(&*reference).cloned();
        Box::pin(async move { held.ok_or_else(|| ev_live::RequestError::new("no such blob")) })
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        let updates = self.updates.clone();
        Box::pin(async move {
            for update in updates {
                let _ = out.send(update).await;
            }
            cancel.cancelled().await;
        })
    }

    fn models(
        &self,
        _machine: Arc<str>,
    ) -> BoxFuture<'static, Result<ev_live::Models, ev_live::RequestError>> {
        Box::pin(async { Ok(models()) })
    }

    fn memory(
        &self,
        _machine: Arc<str>,
        request: ev_live::MemoryRequest,
    ) -> BoxFuture<'static, Result<ev_live::MemoryAnswer, ev_live::RequestError>> {
        let memory = self.memory.clone();
        Box::pin(async move {
            let Some((facts, proposals)) = memory else {
                return Err(ev_live::RequestError::new("this world keeps no memory"));
            };
            match request {
                ev_live::MemoryRequest::Session(_) => Ok(ev_live::MemoryAnswer::List(facts)),
                // a machine's or a project's facts: those of its level
                ev_live::MemoryRequest::Scope { level, .. } => {
                    let mut list = (*facts).clone();
                    list.facts.retain(|f| f.level == level && !f.forgotten);
                    Ok(ev_live::MemoryAnswer::List(Arc::new(list)))
                }
                ev_live::MemoryRequest::Proposals => {
                    Ok(ev_live::MemoryAnswer::Proposals(proposals))
                }
                _ => Err(ev_live::RequestError::new("this world is read-only")),
            }
        })
    }

    fn watch_notifications(
        &self,
        machine: Arc<str>,
        out: tokio::sync::mpsc::UnboundedSender<ev_live::NotifySignal>,
    ) -> BoxFuture<'static, Result<(), ev_live::RequestError>> {
        let notices = self.notices.clone();
        Box::pin(async move {
            let Some(notices) = notices else {
                return Err(ev_live::RequestError::new(
                    "this world has no notifications",
                ));
            };
            // the notifications belong to the first machine only
            let mine = if &*machine == "alpha" {
                notices
            } else {
                Vec::new()
            };
            let _ = out.send(ev_live::NotifySignal::Snapshot(mine));
            std::future::pending::<()>().await;
            Ok(())
        })
    }
}

/// The notifications of the inbox world: an approval, a failed turn, a
/// finished one and a quiet note from today, and one from two days ago.
pub fn notifications() -> Vec<ev_live::Notification> {
    let now = crate::showcase::NOW_MS;
    let at = |minutes: i64| {
        chrono::DateTime::from_timestamp_millis(now - minutes * 60_000)
            .map(|t| t.to_rfc3339())
            .unwrap_or_default()
    };
    let note = |id: &str,
                kind: &str,
                level: &str,
                title: &str,
                detail: &str,
                ago: i64,
                actions: serde_json::Value| {
        serde_json::from_value(json!({
            "id": id, "kind": kind, "level": level, "title": title, "detail": detail,
            "state": "s", "created": at(ago), "updated": at(ago),
            "target": {"session": "p0000001", "repo": "github.com/acme/atlas"},
            "actions": actions,
        }))
        .unwrap_or_else(|e| panic!("a notification: {e}"))
    };
    vec![
        note(
            "n1",
            "approval",
            "important",
            "Approval needed",
            "Fix the flaky scheduler test: shell rm -rf build",
            2,
            json!([{"id": "approve", "label": "Approve", "effect": "approve", "primary": true},
                   {"id": "deny", "label": "Deny", "effect": "deny"}]),
        ),
        note(
            "n2",
            "failed",
            "important",
            "Turn failed",
            "Port the label routine: context deadline exceeded",
            3,
            json!([{"id": "retry", "label": "Retry", "effect": "retry", "primary": true}]),
        ),
        note(
            "n3",
            "finished",
            "normal",
            "Finished",
            "Review the scheduler design",
            4,
            json!([]),
        ),
        note(
            "n4",
            "subagents",
            "quiet",
            "3 subagents finished",
            "Read the scheduler",
            5,
            json!([]),
        ),
        note(
            "n5",
            "jev",
            "important",
            "Jev: not done",
            "Add the parser: the checks the request calls for were not shown to pass",
            2 * 24 * 60,
            json!([{"id": "continue", "label": "Continue", "effect": "steer", "primary": true},
                   {"id": "dismiss", "label": "Dismiss", "effect": "dismiss"}]),
        ),
    ]
}

/// What the staged server offers the pickers.
fn models() -> ev_live::Models {
    let list = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
    ev_live::Models {
        models: list(&["gpt-6.1-sol", "gpt-6.1-terra"]),
        efforts: list(&["minimal", "low", "medium", "high"]),
        providers: vec![
            ev_live::Provider {
                name: "codex".into(),
                models: list(&["gpt-6.1-sol", "gpt-6.1-terra", "gpt-6.1-luna"]),
                efforts: None,
                ..Default::default()
            },
            ev_live::Provider {
                name: "claude".into(),
                models: list(&["claude-sonnet-5-5", "claude-opus-5"]),
                efforts: Some(list(&["low", "medium", "high"])),
                ..Default::default()
            },
            ev_live::Provider {
                name: "openrouter".into(),
                models: list(&["deepseek-r2"]),
                efforts: None,
                ..Default::default()
            },
        ],
    }
}

/// A small workspace the Files tab lists in the screenshots: folders
/// first, git status on some names, and one folder whose status comes in
/// a second request.
fn workspace(path: &str) -> ev_live::DirectoryListing {
    let entry = |name: &str, directory: bool, git: &str| ev_live::FileEntry {
        name: name.into(),
        directory,
        git_status: git.into(),
    };
    let (entries, git_deferred) = match path {
        "" => (
            vec![
                entry("crates", true, "M"),
                entry("docs", true, ""),
                entry("scripts", true, ""),
                entry("Cargo.toml", false, "M"),
                entry("README.md", false, ""),
                entry("deploy.sh", false, "A"),
            ],
            false,
        ),
        "crates" => (vec![entry("app", true, "M"), entry("lib", true, "")], false),
        "crates/app" => (
            vec![
                entry("main.rs", false, ""),
                entry("notes.md", false, ""),
                entry("util.rs", false, ""),
            ],
            true,
        ),
        _ => (Vec::new(), false),
    };
    ev_live::DirectoryListing {
        path: path.into(),
        entries,
        truncated: false,
        git_deferred,
    }
}

/// The events of a journal of `turns` (prompt, answer), as the server
/// writes them.
fn journal(turns: &[(String, String)]) -> Vec<ev_protocol::Event> {
    lines_to_events(journal_lines(
        MESSAGES_ID,
        "Review the deploy script",
        turns,
    ))
}

/// The lines of a journal of `turns` for session `id`.
fn journal_lines(id: &str, title: &str, turns: &[(String, String)]) -> Vec<serde_json::Value> {
    let mut lines = vec![
        json!({"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{
        "id": id, "cwd": "/work/deploy", "title": title,
        "settings": {"model": "gpt-6.1-sol", "effort": "high", "permissions": "ask"}}}),
    ];
    let mut seq = 1;
    for (n, (prompt, answer)) in turns.iter().enumerate() {
        let (input, turn) = (format!("i{n}"), format!("t{n}"));
        let minute = 10 + n;
        let mut push = |kind: &str, body: serde_json::Value| {
            seq += 1;
            let mut line =
                json!({"seq": seq, "time": format!("2026-10-18T10:{minute:02}:00Z"), "type": kind});
            line[kind.replace('.', "_")] = body;
            lines.push(line);
        };
        push(
            "input",
            json!({"id": input, "text": prompt, "mode": "queue"}),
        );
        push("turn.start", json!({"id": turn}));
        push(
            "message",
            json!({"role": "user", "text": prompt, "input": input}),
        );
        push("message", json!({"role": "assistant", "text": answer}));
        push(
            "turn.end",
            json!({"id": turn, "status": "done", "usage": {"input_tokens": 2400, "output_tokens": 310}}),
        );
    }
    lines
}

fn summary(
    machine: &str,
    id: &str,
    title: &str,
    status: SessionStatus,
    updated_ms: i64,
) -> Summary {
    Summary {
        key: SessionKey::new(machine, id),
        title: title.into(),
        status,
        updated_ms,
        parent: None,
        depth: 0,
        cwd: "".into(),
        activity: "".into(),
        last_turn: None,
        project: None,
        extra: None,
    }
}

/// A long answer: a heading, a list, and paragraphs that talk of the
/// deploy script, so a search finds it often.
fn long_answer() -> String {
    let mut text = String::from("## What the deploy script does\n\n");
    text.push_str("The deploy script builds the image, pushes it and restarts the service. ");
    text.push_str("I read it top to bottom and found these things:\n\n");
    for item in [
        "it never checks the exit code of the deploy step",
        "the rollback path is untested, so a failed deploy leaves the service down",
        "the image tag comes from the branch name, which can collide",
        "secrets are read from the environment of the deploy host",
    ] {
        text.push_str("- ");
        text.push_str(item);
        text.push('\n');
    }
    for n in 1..=8 {
        let _ = write!(
            text,
            "\nStep {n} of the deploy: the script runs `make release` and waits for the health check to \
             pass before it moves on to the next host, which takes about a minute on each of them.\n"
        );
    }
    text
}

/// The messages world: one session of three turns. The first answer is
/// long, the second turn is short, and the last prompt is long: a reader
/// who opens it lands on a prompt that is cut, with an older answer taller
/// than 240 px above it.
pub fn messages() -> (Staged, SessionKey) {
    let prompt: String = [
        "The deploy failed on the third host. This is what I see in the log:",
        "",
        "  host-3: pushing image registry.example/app:feature-x",
        "  host-3: restarting service app",
        "  host-3: health check failed (attempt 1 of 5)",
        "  host-3: health check failed (attempt 2 of 5)",
        "  host-3: health check failed (attempt 3 of 5)",
        "  host-3: health check failed (attempt 4 of 5)",
        "  host-3: health check failed (attempt 5 of 5)",
        "  host-3: rollback started",
        "",
        "Why did it not roll back to the previous image, and what should the deploy script do?",
    ]
    .join("\n");
    let turns = vec![
        ("Review the deploy script".to_owned(), long_answer()),
        ("Thanks. Is the health check enough?".to_owned(), "Not on its own: it only proves the process answers, not that the new image serves traffic.".to_owned()),
        (prompt, "The rollback needs the previous tag, and the script does not save it. Save it before the push, and roll back to it when the deploy step fails.".to_owned()),
    ];
    let key = SessionKey::new("alpha", MESSAGES_ID);
    let listing = DirectoryUpdate::Listing {
        machine: "alpha".into(),
        sessions: vec![
            summary(
                "alpha",
                MESSAGES_ID,
                "Review the deploy script",
                SessionStatus::Idle,
                crate::showcase::NOW_MS - 3_600_000,
            ),
            summary(
                "alpha",
                "aaaa0001",
                "Explain the retry policy",
                SessionStatus::Idle,
                crate::showcase::NOW_MS - 7_200_000,
            ),
        ],
    };
    let mut journals = HashMap::new();
    journals.insert(MESSAGES_ID.to_owned(), journal(&turns));
    (Staged::new(vec![listing], journals), key)
}

#[cfg(all(test, target_os = "macos"))]
const CAPTURE_DEPLOY: (&str, &str) = (
    "How should we handle a failed deploy?",
    "Save the previous image tag before pushing. Restore it if the health check fails.",
);

#[cfg(all(test, target_os = "macos"))]
fn capture_journal(id: &str, title: &str, turn: (&str, &str)) -> Vec<ev_protocol::Event> {
    lines_to_events(journal_lines(id, title, &[(turn.0.into(), turn.1.into())]))
}

/// Two idle sessions and a gated, synthetic fork reply for the Metal capture.
#[cfg(all(test, target_os = "macos"))]
pub(crate) fn fork_capture(
    release: tokio::sync::watch::Receiver<bool>,
) -> (Staged, SessionKey, SessionKey) {
    let source = SessionKey::new("alpha", MESSAGES_ID);
    let right = SessionKey::new("alpha", "abcdef0123456789abcdef0123456789");
    let journals = HashMap::from([
        (
            source.id.to_string(),
            capture_journal(&source.id, "Deploy review", CAPTURE_DEPLOY),
        ),
        (
            right.id.to_string(),
            capture_journal(
                &right.id,
                "Retry policy",
                (
                    "When should we retry a failed health check?",
                    "Retry transient failures. Roll back if the service stays unhealthy.",
                ),
            ),
        ),
    ]);
    let mut staged = Staged::new(Vec::new(), journals);
    staged.fork = Some(CaptureFork {
        release,
        target: std::sync::Mutex::new(None),
    });
    (staged, source, right)
}

/// The roster world: sessions in every mark of the sidebar, on a machine
/// that answers and one that does not.
pub fn roster() -> Staged {
    let now = crate::showcase::NOW_MS;
    let mut child = summary(
        "alpha",
        "c0000001",
        "Check the flaky test on CI",
        SessionStatus::Running,
        now - 60_000,
    );
    child.parent = Some(SessionKey::new("alpha", "p0000001"));
    child.depth = 1;
    let alpha = DirectoryUpdate::Listing {
        machine: "alpha".into(),
        sessions: vec![
            summary(
                "alpha",
                "p0000001",
                "Fix the flaky scheduler test",
                SessionStatus::Running,
                now - 30_000,
            ),
            child,
            summary(
                "alpha",
                "p0000002",
                "Approve the schema migration",
                SessionStatus::Approval,
                now - 600_000,
            ),
            summary(
                "alpha",
                "p0000003",
                "Which database for the queue?",
                SessionStatus::Question,
                now - 900_000,
            ),
            summary(
                "alpha",
                "p0000004",
                "Write the release notes",
                SessionStatus::Idle,
                now - 2_400_000,
            ),
            summary(
                "alpha",
                "p0000005",
                "Refactor the auth middleware",
                SessionStatus::Idle,
                now - 3 * 86_400_000,
            ),
            summary(
                "alpha",
                "p0000006",
                "Explore the profiler output",
                SessionStatus::Idle,
                now - 5_400_000,
            ),
        ],
    };
    let beta = DirectoryUpdate::Listing {
        machine: "beta".into(),
        sessions: vec![
            summary(
                "beta",
                "q0000001",
                "Tune the build cache",
                SessionStatus::Idle,
                now - 4_000_000,
            ),
            summary(
                "beta",
                "q0000002",
                "Port the importer to async",
                SessionStatus::Running,
                now - 1_200_000,
            ),
        ],
    };
    let lost = DirectoryUpdate::Machine {
        machine: "beta".into(),
        status: MachineStatus::Lost(Arc::from("connection refused")),
    };
    Staged::new(vec![alpha, beta, lost], HashMap::new())
}

/// The roster on machines that have an assistant: alpha's works, beta's
/// was never opened.
pub fn assistants() -> Staged {
    let now = crate::showcase::NOW_MS;
    let mut world = roster();
    let mut open = summary(
        "alpha",
        "a0000001",
        "Assistant",
        SessionStatus::Running,
        now - 20_000,
    );
    open.extra = Some(Arc::new(ev_live::Extra {
        assistant: true,
        ..ev_live::Extra::default()
    }));
    if let Some(DirectoryUpdate::Listing { sessions, .. }) = world.updates.first_mut() {
        sessions.push(open);
    }
    // both machines answer
    world.updates.truncate(2);
    world.with_assistants(vec![
        SessionKey::new("alpha", "a0000001"),
        SessionKey::new("beta", "a0000002"),
    ])
}

/// The id of the session of the approval worlds.
pub const ASK_ID: &str = "fedcba9876543210fedcba9876543210";

/// A session that waits for an approval: a shell command about 300
/// characters long, with pipes and a long path (`edit` false), or an
/// edit of a file with a long path (`edit` true).
pub fn approval(edit: bool, decided: bool) -> (Staged, SessionKey) {
    let command = "cd /Users/dev/workspace/platform/services/billing-gateway && grep -rhoE 'host-[0-9]+: (pushing|restarting|rollback)[^\\n]*' /var/log/deploy/2026-11/*.log | sort | uniq -c | sort -rn | awk '$1 > 3 {print $2, $3}' | head -n 50 | xargs -I{} sh -c 'echo checking {}; ssh {} uptime'";
    let (prompt, call, effect) = if edit {
        (
            "Rename the retry helper everywhere it is used.",
            json!({"id": "call_edit", "name": "edit_file", "arguments": {
                "path": "/Users/dev/workspace/platform/services/billing-gateway/internal/retry/backoff_policy_test_helpers.go",
                "old_string": "func retryWithBackoff(", "new_string": "func retryWithJitter("}}),
            "edit /Users/dev/workspace/platform/services/billing-gateway/internal/retry/backoff_policy_test_helpers.go".to_owned(),
        )
    } else {
        (
            "Find out which hosts the failed deploy touched.",
            json!({"id": "call_shell", "name": "shell", "arguments": {"action": "run", "command": command,
                "yield_ms": 1000}}),
            format!("run {command} in /Users/dev/workspace/platform/services/billing-gateway"),
        )
    };
    let mut lines = vec![
        json!({"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{
            "id": ASK_ID, "cwd": "/Users/dev/workspace/platform",
            "settings": {"model": "gpt-6.1-sol", "effort": "high", "permissions": "ask"}}}),
        json!({"seq":2,"time":"2026-10-18T10:00:00Z","type":"input","input":{"id":"i0","text":prompt,"mode":"queue"}}),
        json!({"seq":3,"time":"2026-10-18T10:00:00Z","type":"turn.start","turn_start":{"id":"t0"}}),
        json!({"seq":4,"time":"2026-10-18T10:00:00Z","type":"message","message":{"role":"user","text":prompt,"input":"i0"}}),
        json!({"seq":5,"time":"2026-10-18T10:00:05Z","type":"message","message":{"role":"assistant",
            "tool_calls":[call.clone()]}}),
        json!({"seq":6,"time":"2026-10-18T10:00:06Z","type":"approval","approval":{
            "id":"a0","call_id": call["id"], "tool": call["name"], "effect": effect}}),
    ];
    if decided {
        lines.push(
            json!({"seq":7,"time":"2026-10-18T10:00:10Z","type":"decision",
            "decision":{"approval":"a0","approved":true}}),
        );
    }
    let events: Vec<ev_protocol::Event> = lines
        .into_iter()
        .map(|line| serde_json::from_value(line).expect("an event"))
        .collect();
    let key = SessionKey::new("alpha", ASK_ID);
    let listing = DirectoryUpdate::Listing {
        machine: "alpha".into(),
        sessions: vec![summary(
            "alpha",
            ASK_ID,
            prompt,
            SessionStatus::Approval,
            crate::showcase::NOW_MS - 60_000,
        )],
    };
    let mut journals = HashMap::new();
    journals.insert(ASK_ID.to_owned(), events);
    (Staged::new(vec![listing], journals), key)
}

// ---- worlds for the pictures, the shell surfaces and the composer ----

/// The events of the JSON lines `text`, and the id of the session they
/// are of.
pub(crate) fn read(text: &str) -> (String, Vec<ev_protocol::Event>) {
    let lines: Vec<serde_json::Value> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("a line of JSON"))
        .collect();
    let id = lines[0]["session"]["id"]
        .as_str()
        .expect("a session event first")
        .to_owned();
    (id, lines_to_events(lines))
}

fn lines_to_events(lines: Vec<serde_json::Value>) -> Vec<ev_protocol::Event> {
    lines
        .into_iter()
        .map(|line| serde_json::from_value(line).expect("an event"))
        .collect()
}

/// One session of `events`, listed under `title` on machine `alpha`.
pub(crate) fn single(
    (id, events): (String, Vec<ev_protocol::Event>),
    title: &str,
    status: SessionStatus,
) -> (Staged, SessionKey) {
    let key = SessionKey::new("alpha", &id);
    let mut row = summary(
        "alpha",
        &id,
        title,
        status,
        crate::showcase::NOW_MS - 60_000,
    );
    // the listing carries the directory, which the details panel shows
    row.cwd = "/work/deploy".into();
    let listing = DirectoryUpdate::Listing {
        machine: "alpha".into(),
        sessions: vec![row],
    };
    let mut journals = HashMap::new();
    journals.insert(id, events);
    (Staged::new(vec![listing], journals), key)
}

/// A shell process followed over several turns: one surface, its
/// observations folded under it, and a failure with test results.
pub fn shell() -> (Staged, SessionKey) {
    let text = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../ev-protocol/tests/fixtures/continuous-shell.jsonl"
    ));
    single(read(text), "Follow the terminal study", SessionStatus::Idle)
}

/// The references of the images of [`attachments`] and their sizes.
const PICTURES: [(&str, u32, u32); 4] = [
    (
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        640,
        480,
    ),
    (
        "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210",
        800,
        600,
    ),
    (
        "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff",
        1280,
        720,
    ),
    (
        "aabbccddeeff00112233445566778899aabbccddeeff00112233445566778899",
        300,
        200,
    ),
];

/// A picture of `width` by `height` pixels that is not a flat color: a
/// sky, a hill and a few rectangles, tinted by `seed`, so a thumbnail
/// shows that it is cropped from something.
fn picture(width: u32, height: u32, seed: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("a png header");
    let tint = u8::try_from(seed % 120).unwrap_or(0);
    let data: Vec<u8> = (0..height)
        .flat_map(|y| {
            (0..width).flat_map(move |x| {
                let (fx, fy) = (x * 255 / width, y * 255 / height);
                let horizon = height * 3 / 5 + ((x * 7 / 5) % 23);
                let window = (x / 40 + y / 40) % 7 == 0 && y > height / 4;
                let byte = |v: u32| u8::try_from(v.min(255)).unwrap_or(255);
                if y > horizon {
                    // the ground
                    [byte(40 + u32::from(tint) / 2), byte(120 + fy / 3), byte(70)]
                } else if window {
                    [byte(240), byte(200), byte(90 + u32::from(tint))]
                } else {
                    [
                        byte(60 + fx / 3),
                        byte(110 + fy / 2),
                        byte(170 + u32::from(tint)),
                    ]
                }
            })
        })
        .collect();
    writer.write_image_data(&data).expect("png data");
    drop(writer);
    out
}

/// Two messages with images, a tool result with one, and a file chip,
/// with the images the blobs hold.
pub fn attachments() -> (Staged, SessionKey) {
    let text = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../ev-live/tests/fixtures/attachments.jsonl"
    ));
    let mut lines: Vec<serde_json::Value> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("a line of JSON"))
        .collect();
    lines[2]["message"]["attachments"]
        .as_array_mut()
        .expect("attachments")
        .push(
            json!({"ref": "1111111111111111111111111111111111111111111111111111111111111111",
            "name": "notes.txt", "mime": "text/plain", "size": 1536}),
        );
    let id = lines[0]["session"]["id"].as_str().expect("id").to_owned();
    let (staged, key) = single(
        (id, lines_to_events(lines)),
        "Compare the screenshots",
        SessionStatus::Idle,
    );
    let blobs = PICTURES
        .iter()
        .enumerate()
        .map(|(n, (reference, w, h))| {
            (
                (*reference).to_owned(),
                picture(*w, *h, u32::try_from(n).unwrap_or(0) * 40),
            )
        })
        .collect::<Vec<_>>();
    (staged.with_blobs(blobs), key)
}

/// The id of the session of [`diagrams`].
pub const DIAGRAMS_ID: &str = "dddddddddddddddddddddddddddddddd";

/// An answer with a Mermaid diagram, a wide one, and an SVG picture.
pub fn diagrams() -> (Staged, SessionKey) {
    let answer = "## How a request travels\n\nThe gateway checks the token, then the router picks a worker:\n\n\
```mermaid\nflowchart LR\n  C[Client] --> G{Gateway}\n  G -->|valid| R[Router]\n  G -->|expired| E[Refuse]\n  R --> W1[Worker A]\n  R --> W2[Worker B]\n```\n\n\
A slower path, with every stage named:\n\n\
```mermaid\nflowchart LR\n  A[Receive the request] --> B[Check the token] --> C[Find the tenant] --> D[Pick a worker] --> E[Run the handler] --> F[Write the audit entry] --> G[Send the response]\n```\n\n\
And the load, as a picture:\n\n\
```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"360\" height=\"120\"><rect width=\"360\" height=\"120\" rx=\"10\" fill=\"#243b55\"/><rect x=\"24\" y=\"60\" width=\"40\" height=\"40\" fill=\"#4aa3a2\"/><rect x=\"84\" y=\"40\" width=\"40\" height=\"60\" fill=\"#4aa3a2\"/><rect x=\"144\" y=\"24\" width=\"40\" height=\"76\" fill=\"#e8b04a\"/><rect x=\"204\" y=\"50\" width=\"40\" height=\"50\" fill=\"#4aa3a2\"/><rect x=\"264\" y=\"70\" width=\"40\" height=\"30\" fill=\"#4aa3a2\"/></svg>\n```\n";
    let turns = vec![("Draw the request path".to_owned(), answer.to_owned())];
    let events = lines_to_events(journal_lines(DIAGRAMS_ID, "Draw the request path", &turns));
    single(
        (DIAGRAMS_ID.to_owned(), events),
        "Draw the request path",
        SessionStatus::Idle,
    )
}

/// The id of the session of [`running`].
pub const RUNNING_ID: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

/// A session whose turn runs, controlled by `controller` (empty: nobody).
pub fn running(controller: &str) -> (Staged, SessionKey) {
    running_with(controller, &[])
}

/// A running session with two inputs the server recorded that no turn has
/// read yet: one steers, one queues.
pub fn waiting() -> (Staged, SessionKey) {
    running_with(
        "",
        &[
            (
                "w1",
                "steer",
                "Also check that the previous image is still tagged",
            ),
            (
                "w2",
                "queue",
                "After that, update the runbook with what you found\nand list the open questions",
            ),
        ],
    )
}

fn running_with(controller: &str, queued: &[(&str, &str, &str)]) -> (Staged, SessionKey) {
    let mut lines = vec![
        json!({"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{
            "id": RUNNING_ID, "incarnation": "staged", "cwd": "/work/deploy", "title": "Check the rollback path",
            "settings": {"model": "gpt-6.1-sol", "effort": "high", "permissions": "ask"}}}),
        json!({"seq":2,"time":"2026-10-18T10:00:00Z","type":"input","input":{"id":"i0","text":"Check that the rollback path restores the previous image.","mode":"queue"}}),
        json!({"seq":3,"time":"2026-10-18T10:00:00Z","type":"turn.start","turn_start":{"id":"t0"}}),
        json!({"seq":4,"time":"2026-10-18T10:00:00Z","type":"message","message":{"role":"user","text":"Check that the rollback path restores the previous image.","input":"i0"}}),
        json!({"seq":5,"time":"2026-10-18T10:00:08Z","type":"message","message":{"role":"assistant","text":"I am reading the deploy script and the rollback function now."}}),
    ];
    for (at, (id, mode, text)) in queued.iter().enumerate() {
        lines.push(
            json!({"seq": 6 + at, "time": "2026-10-18T10:00:09Z", "type": "input",
            "input": {"id": id, "text": text, "mode": mode}}),
        );
    }
    let (staged, key) = single(
        (RUNNING_ID.to_owned(), lines_to_events(lines)),
        "Check the rollback path",
        SessionStatus::Running,
    );
    (staged.controlled_by(controller), key)
}

/// A finished turn of file reads, edits and a command, for the details
/// panel: with `goal`, a goal the session works towards.
pub fn detailed(goal: bool) -> (Staged, SessionKey) {
    let text = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../ev-protocol/tests/fixtures/facts.jsonl"
    ));
    let (id, mut events) = read(text);
    if goal {
        events.extend(lines_to_events(vec![
            json!({"seq":17,"time":"2026-10-18T21:43:00+02:00","type":"goal","goal":{
                "action":"set","id":"g1","budget":6,
                "objective":"Keep `hello.txt` at two lines and **verify** it after each change."}}),
        ]));
    }
    single((id, events), "Create hello.txt", SessionStatus::Idle)
}

/// The detailed session after it went into Plan mode, and the model
/// presented a plan (version `v1` of the draft): the Plan line, the
/// box's tint and the separator of the mode change.
pub fn planning() -> (Staged, SessionKey) {
    let text = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../ev-protocol/tests/fixtures/facts.jsonl"
    ));
    let (id, mut events) = read(text);
    events.extend(lines_to_events(vec![
        json!({"seq":17,"time":"2026-10-18T21:43:00+02:00","type":"planning",
            "planning":{"enabled":true}}),
        json!({"seq":18,"time":"2026-10-18T21:43:10+02:00","type":"input",
            "input":{"id":"plan-in","text":"Plan how to rename hello.txt","mode":"queue"}}),
        json!({"seq":19,"time":"2026-10-18T21:43:11+02:00","type":"turn.start",
            "turn_start":{"id":"turn-plan"}}),
        json!({"seq":20,"time":"2026-10-18T21:43:12+02:00","type":"message",
            "message":{"role":"user","text":"Plan how to rename hello.txt","input":"plan-in"}}),
        json!({"seq":21,"time":"2026-10-18T21:43:20+02:00","type":"message",
            "message":{"role":"assistant","tool_calls":[
                {"id":"present","name":"present_plan","arguments":{}}]}}),
        json!({"seq":22,"time":"2026-10-18T21:43:21+02:00","type":"message",
            "message":{"role":"tool","tool_call_id":"present","text":"presented",
                "facts":{"proposal":{"version":"v1"}}}}),
        json!({"seq":23,"time":"2026-10-18T21:43:22+02:00","type":"message",
            "message":{"role":"assistant","text":"The plan is saved and ready for your review."}}),
        json!({"seq":24,"time":"2026-10-18T21:43:23+02:00","type":"turn.end",
            "turn_end":{"id":"turn-plan","status":"done"}}),
    ]));
    single((id, events), "Create hello.txt", SessionStatus::Idle)
}

/// An answer with two tables: one whose columns hold numbers, and one
/// whose header is wider than its cells.
pub fn tabled() -> (Staged, SessionKey) {
    let answer = "## Evidence\n\n\
        | Run | Workers | Same tenant | Failures |\n|---|---|---|---|\n\
        | local, production dump | 1 | n/a | 0 of 40 |\n\
        | local, `-workers 4` | 4 | yes | 9 of 40 |\n\
        | staging, last 14 nights | 4 | yes | 3 of 14 |\n\n\
        And the per-worker numbers:\n\n\
        | Worker | s | Rate per second |\n|---|---|---|\n\
        | w-1 | 12 | 3.5 |\n| w-2 | 9 | 40% |\n| w-3 | 1,024 | 2.25 |\n\n\
        That is all.";
    let turns = [(
        "Explain the root cause of the failing nightly import.".to_owned(),
        answer.to_owned(),
    )];
    let lines = journal_lines(MESSAGES_ID, "Summarize the ledger", &turns);
    single(
        (MESSAGES_ID.to_owned(), lines_to_events(lines)),
        "Summarize the ledger",
        SessionStatus::Idle,
    )
}

/// A session that finished its turn and was closed.
pub fn closed() -> (Staged, SessionKey) {
    let lines = vec![
        json!({"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{
            "id": RUNNING_ID, "incarnation": "staged", "cwd": "/work/deploy", "title": "Check the rollback path",
            "settings": {"model": "gpt-6.1-sol", "effort": "high", "permissions": "ask"}}}),
        json!({"seq":2,"time":"2026-10-18T10:00:00Z","type":"input","input":{"id":"i0","text":"Check that the rollback path restores the previous image.","mode":"queue"}}),
        json!({"seq":3,"time":"2026-10-18T10:00:00Z","type":"turn.start","turn_start":{"id":"t0"}}),
        json!({"seq":4,"time":"2026-10-18T10:00:00Z","type":"message","message":{"role":"user","text":"Check that the rollback path restores the previous image.","input":"i0"}}),
        json!({"seq":5,"time":"2026-10-18T10:00:08Z","type":"message","message":{"role":"assistant","text":"The rollback path restores the previous image."}}),
        json!({"seq":6,"time":"2026-10-18T10:00:09Z","type":"turn.end","turn_end":{"id":"t0","status":"done","usage":{"input_tokens":100,"output_tokens":10}}}),
        json!({"seq":7,"time":"2026-10-18T10:05:00Z","type":"close"}),
    ];
    single(
        (RUNNING_ID.to_owned(), lines_to_events(lines)),
        "Check the rollback path",
        SessionStatus::Idle,
    )
}

/// A session of two turns whose requests have instructions, tools, skills
/// and a growing conversation: what the Transcript page shows.
#[allow(clippy::too_many_lines)] // one conversation, line by line
pub fn prompted() -> (Staged, SessionKey) {
    let mut lines = Vec::new();
    let mut add = |kind: &str, body: serde_json::Value| {
        let seq = lines.len() + 1;
        let mut line = json!({"seq":seq,"time":format!("2026-10-18T10:{:02}:{:02}Z", seq / 6, seq * 10 % 60),"type":kind});
        line[kind.replace('.', "_")] = body;
        lines.push(line);
    };
    let reply = |text: &str, call: serde_json::Value, end: u64, usage: (u64, u64, u64)| {
        let mut message = json!({"role":"assistant","text":text,"call":{
            "start":"2026-10-18T10:00:00Z","model":"gpt-6.1-sol","record_end":end,
            "usage":{"input_tokens":usage.0,"cached_input_tokens":usage.1,"output_tokens":usage.2}}});
        if !call.is_null() {
            message["tool_calls"] = json!([call]);
        }
        message
    };
    let shell = |id: &str, command: &str| json!({"id":id,"name":"shell","arguments":{"action":"run","command":command}});
    let result = |id: &str, text: &str| json!({"role":"tool","tool_call_id":id,"text":text});
    let tool = |name: &str, about: &str| {
        json!({"name":name,"description":about,"parameters":{"type":"object",
            "properties":{"command":{"type":"string","description":"What to run"}},"required":["command"]}})
    };
    add(
        "session",
        json!({"id":RUNNING_ID,"incarnation":"staged","cwd":"/work/deploy",
            "title":"Check the rollback path",
            "settings":{"provider":"codex","model":"gpt-6.1-sol","effort":"high","permissions":"full-access"},
            "instruction_sources":[{"path":"/work/deploy/AGENTS.md","text":"Run the tests before you finish."}],
            "skills":[
                {"name":"release","path":"/home/me/.ev/skills/release/SKILL.md","description":"Cut a release"},
                {"name":"triage-issues","path":"/home/me/.ev/skills/triage-issues/SKILL.md","description":"Sort new issues"}]}),
    );
    add(
        "input",
        json!({"id":"i0","text":"Check that the rollback path restores the previous image.","mode":"queue"}),
    );
    add("turn.start", json!({"id":"t0"}));
    add(
        "message",
        json!({"role":"user","text":"Check that the rollback path restores the previous image.","input":"i0"}),
    );
    add(
        "prompt",
        json!({"turn":"t0","scope":"system",
            "instructions":"You are ev, a coding agent.\nWork in the session's workspace.\n\n# Project instructions\n\nRun the tests before you finish.\n\n# Skills\n\n- release: Cut a release\n- triage-issues: Sort new issues",
            "tools":[tool("shell", "Run a command"), tool("read_file", "Read a file"), tool("edit_file", "Change a file")]}),
    );
    add(
        "message",
        reply(
            "I'll find where the rollback picks its image.",
            shell("c1", "rg -n previous_image deploy/"),
            1,
            (4_212, 0, 58),
        ),
    );
    add(
        "message",
        result(
            "c1",
            "deploy/rollback.rs:41:    let image = state.previous_image()?;\ndeploy/state.rs:88:    pub fn previous_image(&self) -> Result<Image> {",
        ),
    );
    add(
        "message",
        reply(
            "",
            shell("c2", "sed -n 70,120p deploy/state.rs"),
            3,
            (4_371, 4_096, 41),
        ),
    );
    add(
        "message",
        result(
            "c2",
            "    pub fn previous_image(&self) -> Result<Image> {\n        self.history.iter().rev().nth(1).cloned().ok_or(Error::NoHistory)\n    }",
        ),
    );
    add(
        "message",
        reply(
            "The history keeps the order of deployment, so the second entry from the end is the previous image. I'll run the test that covers it.",
            shell("c3", "cargo test rollback"),
            5,
            (4_702, 4_352, 96),
        ),
    );
    add(
        "message",
        result(
            "c3",
            "test rollback::restores_the_previous_image ... ok\n\ntest result: ok. 1 passed; 0 failed",
        ),
    );
    add(
        "message",
        reply(
            "The rollback path restores the previous image: `previous_image` takes the entry before the current one, and `restores_the_previous_image` passes.",
            serde_json::Value::Null,
            7,
            (5_016, 4_608, 64),
        ),
    );
    add(
        "turn.end",
        json!({"id":"t0","status":"done","usage":{"input_tokens":18_301,"output_tokens":259}}),
    );
    add(
        "input",
        json!({"id":"i1","text":"What if there was only one deployment?","mode":"queue"}),
    );
    add("turn.start", json!({"id":"t1"}));
    add(
        "message",
        json!({"role":"user","text":"What if there was only one deployment?","input":"i1"}),
    );
    add(
        "message",
        reply(
            "",
            shell("c4", "rg -n NoHistory deploy/"),
            9,
            (5_148, 4_864, 33),
        ),
    );
    add(
        "message",
        result(
            "c4",
            "deploy/state.rs:12:    NoHistory,\ndeploy/rollback.rs:44:        Err(Error::NoHistory) => return Ok(Outcome::NothingToRestore),",
        ),
    );
    add(
        "message",
        reply(
            "Then `previous_image` returns `NoHistory`, and the rollback ends with `NothingToRestore`. Nothing is changed.",
            serde_json::Value::Null,
            11,
            (5_290, 5_120, 47),
        ),
    );
    add(
        "turn.end",
        json!({"id":"t1","status":"done","usage":{"input_tokens":10_438,"output_tokens":80}}),
    );
    let (mut source, key) = single(
        (RUNNING_ID.to_owned(), lines_to_events(lines.clone())),
        "Check the rollback path",
        SessionStatus::Idle,
    );
    source.recorded.insert(RUNNING_ID.to_owned(), lines);
    (source, key)
}

/// A session that waits for the answers to two questions: options with
/// descriptions, a recommended one, a hint, and a multiple choice.
pub fn asking() -> (Staged, SessionKey) {
    let queries = json!([
        {"question": "Which framework should the settings page use?",
         "hint": "The app has no front end yet.",
         "options": [
            {"title": "React", "description": "Hooks, a router, and the widest choice of libraries"},
            {"title": "Vue", "description": "Single-file components and a smaller runtime"},
            {"title": "Plain HTML", "description": "No build step; forms post to the server"}]},
        {"question": "Which settings should it expose?", "multiple": true,
         "options": [
            {"title": "Theme", "description": "Light, dark, or follow the system", "recommended": true},
            {"title": "Account", "description": "Name, email, and the sign-in methods"},
            {"title": "Notifications", "description": "What interrupts you, and when"},
            {"title": "Keyboard"}]}
    ]);
    let lines = vec![
        json!({"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{
            "id": RUNNING_ID, "cwd": "/work/app", "title": "Add a settings page",
            "settings": {"model": "gpt-6.1-sol", "effort": "high", "permissions": "ask"}}}),
        json!({"seq":2,"time":"2026-10-18T10:00:00Z","type":"input","input":{"id":"i0","text":"Add a settings page","mode":"queue"}}),
        json!({"seq":3,"time":"2026-10-18T10:00:00Z","type":"turn.start","turn_start":{"id":"t0"}}),
        json!({"seq":4,"time":"2026-10-18T10:00:00Z","type":"message","message":{"role":"user","text":"Add a settings page","input":"i0"}}),
        json!({"seq":5,"time":"2026-10-18T10:00:04Z","type":"message","message":{"role":"assistant","tool_calls":[
            {"id":"c1","name":"ask","arguments":{"questions": queries.clone()}}]}}),
        json!({"seq":6,"time":"2026-10-18T10:00:05Z","type":"question","question":{
            "id":"q1","call_id":"c1","questions": queries}}),
    ];
    single(
        (RUNNING_ID.to_owned(), lines_to_events(lines)),
        "Add a settings page",
        SessionStatus::Running,
    )
}

/// An answer whose links the server marked: a shell run far above it, a
/// file, a session, and a reference it could not resolve.
pub fn refs() -> (Staged, SessionKey) {
    let text = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../ev-live/tests/fixtures/refs.jsonl"
    ));
    let lines: Vec<serde_json::Value> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("a line of JSON"))
        .collect();
    let id = lines[0]["session"]["id"].as_str().expect("id").to_owned();
    let mut out: Vec<serde_json::Value> = lines[..5].to_vec();
    for n in 0..14 {
        out.push(json!({"type": "message", "time": "2026-10-20T12:00:02Z",
            "message": {"role": "assistant",
                "text": format!("While that ran I read part {n} of the module and found nothing else that fails.")}}));
    }
    out.extend(lines[5..].iter().cloned());
    for (n, line) in out.iter_mut().enumerate() {
        line["seq"] = (n + 1).into();
    }
    single(
        (id, lines_to_events(out)),
        "Run the tests",
        SessionStatus::Idle,
    )
}

/// The archive world: a session that is not archived, and the records of
/// the library in each state: reviewed with a summary and labels,
/// reviewed with its workspace cleanup pending, and not reviewed.
pub fn archived() -> Staged {
    let now = crate::showcase::NOW_MS;
    let day = 86_400_000;
    let line = |reviewed: bool, pending: bool, text: &str, labels: &[&str], repo: &str| {
        Some(Arc::new(ev_live::Extra {
            archive: Some(Arc::new(ev_live::ArchiveLine {
                reviewed,
                cleanup_pending: pending,
                workspace_removed: reviewed && !pending,
                summary: text.into(),
                labels: labels.iter().map(|l| Arc::<str>::from(*l)).collect(),
                repo: repo.into(),
                ..ev_live::ArchiveLine::default()
            })),
            ..ev_live::Extra::default()
        }))
    };
    let record = |id: &str, title: &str, age: i64, extra| {
        let mut s = summary("alpha", id, title, SessionStatus::Closed, now - age);
        s.extra = extra;
        s
    };
    let sessions = vec![
        summary(
            "alpha",
            "a0000001",
            "Fix the flaky scheduler test",
            SessionStatus::Running,
            now - 30_000,
        ),
        record(
            "r0000001",
            "Make concurrent requests idempotent",
            day,
            line(
                true,
                false,
                "Concurrent requests with the same key now return the first response. \
                 The retry middleware no longer replays a request that already reached \
                 the server, and the regression suite covers cancellation mid-flight.",
                &["reliability", "networking"],
                "github.com/acme/atlas",
            ),
        ),
        record(
            "r0000002",
            "Speed up the CI build",
            2 * day,
            line(
                true,
                true,
                "Caching the toolchain halves the build.",
                &["ci"],
                "github.com/acme/atlas",
            ),
        ),
        record("r0000003", "Explore the profiler output", 3 * day, None),
        record(
            "r0000004",
            "Write the release notes",
            9 * day,
            line(
                true,
                false,
                "The notes list the three breaking changes first.",
                &["docs"],
                "github.com/acme/atlas",
            ),
        ),
        record("r0000005", "Which database for the queue?", 20 * day, None),
    ];
    Staged::new(
        vec![DirectoryUpdate::Listing {
            machine: "alpha".into(),
            sessions,
        }],
        HashMap::new(),
    )
}

/// A session that recalled three facts (one forgotten since, one tidied
/// by consolidation) and keeps two of its own, one of which consolidation
/// suggests moving to the project; with `empty`, a session that met none
/// and keeps none.
pub fn remembering(empty: bool) -> (Staged, SessionKey) {
    let project = "github.com/acme/atlas";
    let recalled = if empty {
        json!([])
    } else {
        json!([
            {"id": "p1", "level": "project", "scope": project,
                "text": "Tests need UTC: run `TZ=UTC make test`; scripts/check.sh fails in other time zones."},
            {"id": "m1", "level": "machine",
                "text": "The deploy host is reached over the VPN; `ssh deploy` fails without it."},
            {"id": "p2", "level": "project", "scope": project,
                "text": "The staging database is reset every night at 02:00 UTC."},
        ])
    };
    let lines = vec![
        json!({"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{
            "id": RUNNING_ID, "incarnation": "staged", "cwd": "/work/deploy", "title": "Check the rollback path",
            "settings": {"model": "gpt-6.1-sol", "effort": "high", "permissions": "ask"}}}),
        json!({"seq":2,"time":"2026-10-18T10:00:00Z","type":"input","input":{"id":"i0","text":"Check that the rollback path restores the previous image.","mode":"queue"}}),
        json!({"seq":3,"time":"2026-10-18T10:00:00Z","type":"turn.start","turn_start":{"id":"t0"}}),
        json!({"seq":4,"time":"2026-10-18T10:00:00Z","type":"message","message":{"role":"user",
            "text":"[ev memory] Notes kept from earlier work.","memory":{"facts": recalled}}}),
        json!({"seq":5,"time":"2026-10-18T10:00:00Z","type":"message","message":{"role":"user","text":"Check that the rollback path restores the previous image.","input":"i0"}}),
        json!({"seq":6,"time":"2026-10-18T10:00:08Z","type":"message","message":{"role":"assistant","text":"The rollback path restores the previous image."}}),
        json!({"seq":7,"time":"2026-10-18T10:00:09Z","type":"turn.end","turn_end":{"id":"t0","status":"done","usage":{"input_tokens":100,"output_tokens":10}}}),
    ];
    let (staged, key) = single(
        (RUNNING_ID.to_owned(), lines_to_events(lines)),
        "Check the rollback path",
        SessionStatus::Idle,
    );
    if empty {
        return (
            staged.with_memory(ev_live::MemoryList::default(), Vec::new()),
            key,
        );
    }
    let fact = |value: serde_json::Value| -> ev_live::Fact {
        serde_json::from_value(value).expect("a fact")
    };
    let facts = vec![
        fact(json!({"id": "s1", "level": "session", "scope": RUNNING_ID,
            "text": "Keep the old greeting until the copy review is done.",
            "source": {"client": "ev-view"}})),
        fact(json!({"id": "s2", "level": "session", "scope": RUNNING_ID,
            "text": "hello.txt must stay at two lines.",
            "source": {"session": RUNNING_ID}})),
        fact(json!({"id": "p1", "level": "project", "scope": project,
            "text": "Tests need UTC: run `TZ=UTC make test`; scripts/check.sh fails in other time zones."})),
        fact(json!({"id": "m1", "level": "machine",
            "text": "The deploy host is reached over the VPN; `ssh deploy` fails without it."})),
        fact(
            json!({"id": "p2", "level": "project", "scope": project, "forgotten": true,
            "text": "The staging database is reset every night at 02:00 UTC."}),
        ),
    ];
    let list = ev_live::MemoryList {
        facts,
        seq: 1,
        machine: "alpha".into(),
        project: project.into(),
        tidied: HashMap::from([(
            "m1".to_owned(),
            ev_live::Tidy {
                reason: "two notes about the VPN".into(),
                merged: vec!["m0".into()],
            },
        )]),
        ..ev_live::MemoryList::default()
    };
    let proposals = vec![ev_live::Proposal {
        id: "q1".into(),
        kind: "promote".into(),
        fact: "s2".into(),
        session: RUNNING_ID.into(),
        level: "project".into(),
        scope: project.into(),
        text: "hello.txt must stay at two lines.".into(),
        reason: "Every session of the project checks hello.txt.".into(),
        created: None,
    }];
    (staged.with_memory(list, proposals), key)
}

/// The id of the session of the timeline's worlds.
pub const TIMELINE_ID: &str = "7ac1e0f0aa5c4b2e9d6f3a1b2c3d4e5f";

/// Which Timeline world to stage.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TimelineWorld {
    /// Two finished turns with an idle gap between them: model calls,
    /// reads, edits, shell commands, a wait on an approval and a subagent.
    Normal,
    /// The same, and a third turn that runs: its model call answered and
    /// a test run that has not.
    Running,
    /// A session that has done nothing yet.
    Empty,
    /// A fixed journal of 100,000 spans, for whole-session overview poses.
    Dense,
}

/// A journal written step by step: each event at `at` seconds after the
/// world's start.
struct Writer {
    lines: Vec<serde_json::Value>,
    base: i64,
}

impl Writer {
    fn time(&self, at: f64) -> String {
        #[allow(clippy::cast_possible_truncation)] // seconds of a staged session
        let ms = self.base + (at * 1000.0) as i64;
        chrono::DateTime::from_timestamp_millis(ms)
            .unwrap_or_default()
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    }

    fn push(&mut self, at: f64, kind: &str, payload: serde_json::Value) {
        let mut event = json!({"seq": self.lines.len() + 1, "time": self.time(at), "type": kind});
        event[kind.replace('.', "_")] = payload;
        self.lines.push(event);
    }

    /// An assistant message at `end` whose model call started at `start`,
    /// with `calls` (id, tool, arguments) or `text`.
    fn answer(
        &mut self,
        start: f64,
        end: f64,
        calls: &[(&str, &str, serde_json::Value)],
        text: &str,
    ) {
        #[allow(clippy::cast_possible_truncation)]
        let duration = ((end - start) * 1000.0) as i64;
        let call = json!({"start": self.time(start), "duration_ms": duration,
            "first_output_ms": duration * 2 / 3,
            "usage": {"input_tokens": 3200, "output_tokens": 140}});
        let mut message = json!({"role": "assistant", "call": call});
        if calls.is_empty() {
            message["text"] = json!(text);
        } else {
            message["tool_calls"] = json!(
                calls
                    .iter()
                    .map(|(id, name, arguments)| json!({"id": id, "name": name, "arguments": arguments}))
                    .collect::<Vec<_>>()
            );
        }
        self.push(end, "message", message);
    }

    /// A tool's result for call `id` that ran from `start` to `end`.
    fn result(&mut self, id: &str, start: f64, end: f64, text: &str) {
        #[allow(clippy::cast_possible_truncation)]
        let duration = ((end - start) * 1000.0) as i64;
        self.push(
            end,
            "message",
            json!({"role": "tool", "tool_call_id": id, "text": text,
                "run": {"start": self.time(start), "duration_ms": duration}}),
        );
    }

    fn turn(&mut self, at: f64, id: &str, prompt: &str) {
        self.push(at, "turn.start", json!({"id": id}));
        self.push(at, "message", json!({"role": "user", "text": prompt}));
    }

    fn end(&mut self, at: f64, id: &str) {
        self.push(
            at,
            "turn.end",
            json!({"id": id, "status": "done",
                "usage": {"input_tokens": 41_000, "output_tokens": 2_300}}),
        );
    }
}

/// A session whose time the Timeline shows.
#[allow(clippy::too_many_lines)] // one journal, event by event
pub fn timeline(world: TimelineWorld) -> (Staged, SessionKey) {
    let title = "Make the timeline a tab";
    // the running world's open turn ends at the showcase's clock
    let base = crate::showcase::NOW_MS
        - if world == TimelineWorld::Dense {
            100_000_000
        } else {
            1_100_000
        };
    let mut w = Writer {
        lines: Vec::new(),
        base,
    };
    w.push(
        0.0,
        "session",
        json!({"id": TIMELINE_ID, "cwd": "/work/ev", "title": title,
            "settings": {"model": "gpt-6.1-sol", "effort": "high", "permissions": "ask"}}),
    );
    if world == TimelineWorld::Dense {
        for n in 0..25_000 {
            let start = f64::from(n) * 4.0;
            let id = format!("dense-{n}");
            let call = format!("shell-{n}");
            w.turn(
                start,
                &id,
                "Inspect a synthetic overview; nothing is executed",
            );
            w.answer(
                start,
                start + 0.5,
                &[(
                    &call,
                    "shell",
                    json!({"action":"run","command":"cargo test"}),
                )],
                "",
            );
            w.result(&call, start + 0.5, start + 2.5, "synthetic result");
            w.answer(start + 2.5, start + 3.0, &[], "done");
            w.end(start + 3.0, &id);
        }
        return single(
            (TIMELINE_ID.to_owned(), lines_to_events(w.lines)),
            "Inspect 100,000 synthetic spans",
            SessionStatus::Idle,
        );
    }
    let child = ev_protocol::child_id(TIMELINE_ID, "sub");
    let mut kid = Writer {
        lines: Vec::new(),
        base,
    };
    if world != TimelineWorld::Empty {
        w.turn(
            0.0,
            "t1",
            "Show where a long turn spent its time, as a tab beside Changes",
        );
        let read = |path: &str| json!({"path": path});
        w.answer(
            0.0,
            6.2,
            &[
                (
                    "r1",
                    "read_file",
                    read("/work/ev/crates/ev-desk/src/views.rs"),
                ),
                (
                    "r2",
                    "read_file",
                    read("/work/ev/crates/ev-live/src/changes.rs"),
                ),
            ],
            "",
        );
        w.result("r1", 6.3, 6.6, "views");
        w.result("r2", 6.6, 7.0, "changes");
        w.answer(
            7.0,
            14.5,
            &[("g1", "grep_files", json!({"pattern": "watch_changes"}))],
            "",
        );
        w.result("g1", 14.6, 15.4, "3 matches");
        w.answer(
            15.4,
            31.0,
            &[(
                "e1",
                "edit_file",
                json!({"path": "/work/ev/crates/ev-live/src/timeline.rs", "old": "a", "new": "b"}),
            )],
            "",
        );
        w.result("e1", 31.1, 31.5, "edited");
        w.answer(
            31.5,
            36.0,
            &[(
                "s1",
                "shell",
                json!({"action": "run", "command": "cargo build -p ev-live"}),
            )],
            "",
        );
        w.result(
            "s1",
            36.1,
            82.0,
            "{\"id\":\"sh1\",\"running\":false,\"exit_code\":0,\"output\":\"\"}",
        );
        w.answer(
            82.0,
            88.0,
            &[(
                "s2",
                "shell",
                json!({"action": "run", "command": "cargo test -p ev-live --lib timeline"}),
            )],
            "",
        );
        w.push(
            88.4,
            "approval",
            json!({"id": "a1", "call_id": "s2", "tool": "shell",
                "effect": "run cargo test -p ev-live --lib timeline"}),
        );
        w.push(
            104.0,
            "decision",
            json!({"approval": "a1", "approved": true}),
        );
        w.result(
            "s2",
            104.2,
            151.0,
            "{\"id\":\"sh2\",\"running\":false,\"exit_code\":0,\"output\":\"\"}",
        );
        w.answer(
            151.0,
            158.0,
            &[(
                "sub",
                "subagent",
                json!({"task": "Document the timeline breakdown"}),
            )],
            "",
        );
        w.push(
            158.2,
            "delegation",
            json!({"action": "start", "child": child, "call": "sub",
                "task": "Document the timeline breakdown", "permissions": "ask", "status": "running"}),
        );
        w.result("sub", 158.3, 236.0, "subagent done: the guide is updated");
        w.answer(
            236.0,
            251.0,
            &[],
            "The spans are derived on the runtime and laid out in rows.",
        );
        w.end(251.5, "t1");
        // the child's own work, under the call with details on
        kid.push(
            158.2,
            "session",
            json!({"id": child, "cwd": "/work/ev", "title": "Document the timeline breakdown",
                "parent": {"session": TIMELINE_ID, "call": "sub"},
                "settings": {"model": "gpt-6.1-sol", "permissions": "ask"}}),
        );
        kid.turn(158.3, "c1", "Document the timeline breakdown");
        kid.answer(
            158.3,
            171.0,
            &[("k1", "read_file", json!({"path": "/work/ev/docs/desk.md"}))],
            "",
        );
        kid.result("k1", 171.1, 171.6, "rows");
        kid.answer(
            171.6,
            204.0,
            &[(
                "k2",
                "edit_file",
                json!({"path": "/work/ev/docs/desk.md", "old": "a", "new": "b"}),
            )],
            "",
        );
        kid.result("k2", 204.1, 204.5, "edited");
        kid.answer(204.5, 234.0, &[], "Breakdown documented.");
        kid.end(235.0, "c1");
        // seven minutes idle, then a short second turn
        w.turn(680.0, "t2", "Run the window tests once more");
        w.answer(
            680.0,
            686.0,
            &[(
                "s3",
                "shell",
                json!({"action": "run", "command": "cargo test -p ev-desk --test desk timeline"}),
            )],
            "",
        );
        w.result(
            "s3",
            686.1,
            804.0,
            "{\"id\":\"sh3\",\"running\":false,\"exit_code\":0,\"output\":\"\"}",
        );
        w.answer(804.0, 812.0, &[], "All pass.");
        w.end(812.4, "t2");
    }
    if world == TimelineWorld::Running {
        w.turn(1_000.0, "t3", "Measure a pan over 50,000 spans");
        w.answer(
            1_000.0,
            1_009.0,
            &[(
                "s4",
                "shell",
                json!({"action": "run", "command": "cargo run --release -p ev-desk -- perf desk.timeline"}),
            )],
            "",
        );
    }
    let mut journals = HashMap::new();
    journals.insert(TIMELINE_ID.to_owned(), lines_to_events(w.lines));
    if !kid.lines.is_empty() {
        journals.insert(child, lines_to_events(kid.lines));
    }
    let status = if world == TimelineWorld::Running {
        SessionStatus::Running
    } else {
        SessionStatus::Idle
    };
    let (mut staged, key) = single((TIMELINE_ID.to_owned(), Vec::new()), title, status);
    staged.journals = journals;
    (staged, key)
}

#[cfg(test)]
mod missing_tests {
    use super::*;
    use std::task::{Context, Poll, Waker};

    fn session() -> ev_protocol::Event {
        let event: ev_protocol::Event = serde_json::from_value(json!({
            "seq":1,"time":"2026-10-18T10:00:00Z","type":"session",
            "session":{"id":MESSAGES_ID,"settings":{"model":"m","permissions":"ask"}}
        }))
        .expect("session");
        ev_protocol::State::default()
            .apply(&event)
            .expect("valid journal");
        event
    }

    #[test]
    fn the_missing_world_returns_only_its_reason_on_each_attempt_and_refuses_effects() {
        let (staged, key) = single(
            (MESSAGES_ID.to_owned(), vec![session()]),
            "synthetic",
            SessionStatus::Idle,
        );
        let source = staged.missing_reason("synthetic refusal (404)");
        let mut cx = Context::from_waker(Waker::noop());
        for after in [0, 17] {
            let (out, mut received) = tokio::sync::mpsc::channel(1);
            let mut run = source.follow(key.clone(), after, CancellationToken::new(), out);
            assert_eq!(
                run.as_mut().poll(&mut cx),
                Poll::Ready(()),
                "return lets the normal supervisor retry"
            );
            let batch = received.try_recv().expect("one reason batch");
            let [Signal::MissingReason(why)] = batch.signals.as_slice() else {
                panic!("unexpected signals: {:?}", batch.signals);
            };
            assert!(Arc::ptr_eq(
                why,
                source.missing_reason.as_ref().expect("original reason")
            ));
            assert_eq!(&**why, "synthetic refusal (404)");
            assert_eq!(
                received.try_recv().expect_err("no journal/Connected/Live"),
                tokio::sync::mpsc::error::TryRecvError::Disconnected
            );
        }
        for command in [
            ev_live::Command::Claim,
            ev_live::Command::Decide {
                approval: "synthetic".into(),
                approved: true,
                reason: String::new(),
            },
            ev_live::Command::Submit {
                id: "synthetic".into(),
                text: "must not send".into(),
                mode: ev_live::SubmitMode::Steer,
                attachments: Vec::new(),
                take_control: false,
            },
        ] {
            let mut request = source.request(key.clone(), command);
            let Poll::Ready(answer) = request.as_mut().poll(&mut cx) else {
                panic!("default refusal pending");
            };
            assert_eq!(
                answer.expect_err("effects refused").to_string(),
                "this source sends no commands"
            );
        }
    }

    #[test]
    fn ordinary_journal_and_unknown_session_worlds_keep_their_original_follow_paths() {
        for known in [false, true] {
            let (source, key) = single(
                (MESSAGES_ID.to_owned(), vec![session()]),
                "ordinary",
                SessionStatus::Idle,
            );
            let key = if known {
                key
            } else {
                SessionKey::new("alpha", "missing")
            };
            let cancel = CancellationToken::new();
            let (out, mut received) = tokio::sync::mpsc::channel(1);
            let mut run = source.follow(key, 0, cancel.clone(), out);
            let mut cx = Context::from_waker(Waker::noop());
            assert!(run.as_mut().poll(&mut cx).is_pending());
            let batch = received.try_recv().expect("initial batch");
            if known {
                assert_eq!(batch.signals.len(), 5);
                assert_eq!(batch.signals[0], Signal::Connected);
                // whose journal it is, for the page that reads its lines
                assert!(matches!(&batch.signals[1], Signal::FollowOrigin(_)));
                assert!(matches!(&batch.signals[2], Signal::Lineage(_)));
                assert!(
                    matches!(&batch.signals[3], Signal::Event(e) if e.kind == "session" && e.seq == 1)
                );
                assert!(
                    matches!(&batch.signals[4], Signal::Event(e) if e.kind == "live" && e.live.is_some())
                );
            } else {
                assert_eq!(batch.signals, [Signal::Missing]);
            }
            cancel.cancel();
            assert_eq!(run.as_mut().poll(&mut cx), Poll::Ready(()));
        }
    }
}
