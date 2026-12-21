//! Server-owned volume starts. A response body observes a job, never owns it.
use super::{App, Response, ServerError, Value, failed, heartbeat, json, line, ndjson, send_bytes};
use axum::body::Bytes;
use axum::http::StatusCode;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{Notify, mpsc, watch};
use tokio_util::sync::CancellationToken;

const STEPS: usize = 32;
const DEADLINE: Duration = Duration::from_mins(20);

#[derive(Default)]
pub(crate) struct Jobs {
    active: Mutex<HashMap<String, Job>>,
    stopping: CancellationToken,
    removed: Notify,
}

struct Job {
    intent: Intent,
    updates: watch::Sender<State>,
}

#[derive(PartialEq)]
struct Intent {
    request: Value,
    listed_only: bool,
    environment: BTreeMap<String, String>,
}

trait Work:
    FnOnce(
        &CancellationToken,
        &(dyn Fn(&str) + Sync),
        &dyn Fn(&Value),
    ) -> Result<Value, ServerError>
    + Send
    + 'static
{
}
impl<T> Work for T where
    T: FnOnce(
            &CancellationToken,
            &(dyn Fn(&str) + Sync),
            &dyn Fn(&Value),
        ) -> Result<Value, ServerError>
        + Send
        + 'static
{
}

#[derive(Default)]
struct State {
    steps: VecDeque<(usize, Bytes)>,
    next: usize,
    /// The session, once a start that asked for it early recorded it. Kept
    /// apart from the steps, which drop their oldest.
    recorded: Option<Bytes>,
    terminal: Option<Bytes>,
}

impl State {
    /// A progress frame that also carries the session: a client that does
    /// not know the field reads on to the result.
    fn recorded(&mut self, session: &Value) {
        self.recorded =
            line(&json!({"type":"progress","message":"Session recorded","session":session}))
                .ok()
                .map(Into::into);
    }

    fn progress(&mut self, message: &str) {
        let message = &message[..message.floor_char_boundary(1024)];
        if let Ok(frame) = line(&json!({"type":"progress","message":message})) {
            if self.steps.len() == STEPS {
                self.steps.pop_front();
            }
            self.steps.push_back((self.next, frame.into()));
            self.next += 1;
        }
    }
}

impl Jobs {
    fn active(&self) -> MutexGuard<'_, HashMap<String, Job>> {
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) async fn shutdown(&self) {
        self.stopping.cancel();
        while !self.active().is_empty() {
            self.removed.notified().await;
        }
    }
}

fn unavailable(code: &str, message: &str) -> ServerError {
    ServerError::new(StatusCode::SERVICE_UNAVAILABLE, code, message)
}

pub(crate) fn start(
    app: &App,
    raw: Value,
    environment: Vec<String>,
    early: bool,
) -> Result<Response, ServerError> {
    let (id, request) = ev_session::Manager::volume_launch_intent(raw)?;
    let launch = request.clone();
    let listed_only = !app.trusted;
    let manager = app.sessions.clone();
    let effective_environment: BTreeMap<_, _> = environment
        .iter()
        .filter_map(|entry| entry.split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    let job = Intent {
        request,
        listed_only,
        environment: effective_environment,
    };
    register(app, id, job, DEADLINE, move |cancel, progress, recorded| {
        let permissions = launch["settings"]["permissions"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let session = if early {
            manager.create_volumes_early(
                launch,
                environment,
                listed_only,
                cancel,
                progress,
                &|session| {
                    // a refusal here comes again with the result.
                    if let Ok(info) = session.created(&permissions) {
                        recorded(&info);
                    }
                },
            )
        } else {
            manager.create_volumes(launch, environment, listed_only, cancel, progress)
        };
        session?.created(&permissions).map_err(Into::into)
    })
}

fn register(
    app: &App,
    id: String,
    intent: Intent,
    deadline: Duration,
    work: impl Work,
) -> Result<Response, ServerError> {
    let mut jobs = app.volume_jobs.active();
    if app.volume_jobs.stopping.is_cancelled() || *app.shutdown.borrow() {
        return Err(unavailable("source_unavailable", "server is shutting down"));
    }
    if let Some(job) = jobs.get(&id) {
        if job.intent != intent {
            return Err(ServerError::conflict(
                "session id belongs to a different active request",
            ));
        }
        return Ok(observe(job.updates.subscribe()));
    }
    if jobs.len() >= crate::api::LONG_WORKERS {
        return Err(unavailable(
            "busy",
            "too many volume starts; retry the same request",
        ));
    }
    let mut state = State::default();
    state.progress("Waiting for a workspace preparation slot");
    let (updates, observer) = watch::channel(state);
    jobs.insert(
        id.clone(),
        Job {
            intent,
            updates: updates.clone(),
        },
    );
    let app = app.clone();
    tokio::spawn(async move {
        let result = run(&app, deadline, updates.clone(), work).await;
        let frame = match result {
            Ok(result) => json!({"type":"result","result":result}),
            Err(error) => failed(error),
        };
        let mut jobs = app.volume_jobs.active();
        updates.send_modify(|state| state.terminal = Some(line(&frame).unwrap_or_default().into()));
        jobs.remove(&id);
        app.volume_jobs.removed.notify_one();
    });
    Ok(observe(observer))
}

async fn run(
    app: &App,
    deadline: Duration,
    updates: watch::Sender<State>,
    work: impl Work,
) -> Result<Value, ServerError> {
    let cancel = app.volume_jobs.stopping.child_token();
    let stopped = || {
        unavailable(
            "source_unavailable",
            "server is shutting down; retry the same request",
        )
    };
    let permit = tokio::select! {
        biased;
        () = cancel.cancelled() => return Err(stopped()),
        permit = app.transfers.clone().acquire_owned() => permit.map_err(|_| stopped())?,
    };
    let worker_cancel = cancel.clone();
    let mut worker = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let progress = |message: &str| updates.send_modify(|state| state.progress(message));
        progress("Preparing workspace inputs");
        let recorded = |session: &Value| updates.send_modify(|state| state.recorded(session));
        work(&worker_cancel, &progress, &recorded)
    });
    tokio::select! {
        result = &mut worker => result?,
        () = tokio::time::sleep(deadline) => {
            cancel.cancel();
            // The worker knows whether it reached the journal. Preserve its outcome.
            worker.await?
        }
    }
}

fn observe(mut updates: watch::Receiver<State>) -> Response {
    let (sender, receiver) = mpsc::channel(8);
    tokio::spawn(async move {
        let mut cursor = 0;
        let mut told = false;
        let mut ping = heartbeat(&mut ev_protocol::Jitter::new());
        loop {
            let (steps, recorded, terminal) = {
                let state = updates.borrow_and_update();
                (
                    state
                        .steps
                        .iter()
                        .filter(|(seq, _)| *seq >= cursor)
                        .cloned()
                        .collect::<Vec<_>>(),
                    state.recorded.clone().filter(|_| !told),
                    state.terminal.clone(),
                )
            };
            for (seq, frame) in steps {
                if !send_bytes(&sender, frame).await {
                    return;
                }
                cursor = seq + 1;
            }
            if let Some(frame) = recorded {
                if !send_bytes(&sender, frame).await {
                    return;
                }
                told = true;
            }
            if let Some(frame) = terminal {
                send_bytes(&sender, frame).await;
                return;
            }
            tokio::select! {
                () = sender.closed() => return,
                changed = updates.changed() => if changed.is_err() { return; },
                _ = ping.tick() => if !send_bytes(&sender, Bytes::from_static(b"{\"type\":\"ping\"}\n")).await { return; },
            }
        }
    });
    ndjson(receiver)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use tokio::sync::oneshot;
    use tokio::time::timeout;

    const WAIT: Duration = Duration::from_secs(5);

    fn intent() -> Intent {
        Intent {
            request: json!({}),
            listed_only: false,
            environment: BTreeMap::new(),
        }
    }

    async fn frames(response: Response) -> Vec<Value> {
        let bytes = timeout(WAIT, to_bytes(response.into_body(), 1 << 20))
            .await
            .unwrap()
            .unwrap();
        bytes
            .split(|b| *b == b'\n')
            .filter(|s| !s.is_empty())
            .map(|s| serde_json::from_slice(s).unwrap())
            .collect()
    }

    #[tokio::test]
    async fn volume_failures_report_the_journal_boundary_not_progress() {
        let (root, app) = crate::api::tests::fixture(true);
        let source = root.path().join("source");
        let moved = root.path().join("moved");
        std::fs::create_dir(&source).unwrap();
        let id = "c".repeat(32);
        let request = json!({"id":id,"inputs":[{"name":"input","directory":source}]});
        for before_journal in [true, false] {
            let manager = app.sessions.clone();
            let launch = request.clone();
            let source = source.clone();
            let moved = moved.clone();
            let response = register(
                &app,
                id.clone(),
                intent(),
                WAIT,
                move |cancel: &CancellationToken,
                      progress: &(dyn Fn(&str) + Sync),
                      _: &dyn Fn(&Value)| {
                    if before_journal {
                        cancel.cancel();
                    }
                    manager.create_volumes(launch, Vec::new(), false, cancel, &|step| {
                        progress(step);
                        if !before_journal && step == "Creating workspace" {
                            std::fs::rename(&source, &moved).unwrap();
                            std::os::unix::fs::symlink(&moved, &source).unwrap();
                        }
                    })?;
                    Ok(json!("unexpected success"))
                },
            )
            .unwrap();
            let received = frames(response).await;
            assert!(received.iter().any(|frame| frame["type"] == "progress"));
            let terminal = received.last().unwrap();
            assert_eq!(terminal["type"], "error", "{terminal}");
            assert_eq!(
                terminal["code"],
                if before_journal {
                    "source_unavailable"
                } else {
                    "unavailable"
                },
                "{terminal}"
            );
            assert_eq!(app.sessions.get(&id).is_ok(), !before_journal);
        }
        std::fs::remove_file(&source).unwrap();
        std::fs::rename(&moved, &source).unwrap();
        let retried = start(&app, request, Vec::new(), false).unwrap();
        assert_eq!(frames(retried).await.last().unwrap()["type"], "result");
    }

    #[tokio::test]
    async fn an_early_start_answers_the_session_before_its_sources() {
        let (root, app) = crate::api::tests::fixture(true);
        // an unreachable source: the session exists all the same.
        let missing = format!("file://{}", root.path().join("missing").display());
        let id = "d".repeat(32);
        let request = json!({"id":id,"inputs":[{"name":"app","repository":missing,"branch":"main"}],
            "settings":{"provider":"codex","model":"test-model"}});
        for early in [true, false] {
            let received = frames(start(&app, request.clone(), Vec::new(), early).unwrap()).await;
            let sessions: Vec<_> = received
                .iter()
                .filter(|frame| frame["session"].is_object())
                .collect();
            assert_eq!(sessions.len(), usize::from(early), "{received:?}");
            for frame in sessions {
                assert_eq!(frame["type"], "progress");
                assert_eq!(frame["session"]["id"], id.as_str());
                assert_eq!(frame["session"]["provisioning"]["ready"], false);
            }
            assert_eq!(received.last().unwrap()["type"], "error");
        }
        let info = app.sessions.get(&id).unwrap().info();
        assert_eq!(info["provisioning"]["error"]["phase"], "sources");
    }

    #[tokio::test]
    async fn a_slow_observer_never_holds_a_finished_worker_or_loses_its_terminal() {
        let (_root, app) = crate::api::tests::fixture(true);
        let response = register(
            &app,
            "slow".into(),
            intent(),
            WAIT,
            |_: &CancellationToken, progress: &(dyn Fn(&str) + Sync), _: &dyn Fn(&Value)| {
                for step in 0..100 {
                    progress(&format!("step {step}"));
                }
                Ok(json!("done"))
            },
        )
        .unwrap();
        timeout(WAIT, async {
            loop {
                if app.volume_jobs.active().is_empty() {
                    break;
                }
                app.volume_jobs.removed.notified().await;
            }
        })
        .await
        .unwrap();
        let received = frames(response).await;
        assert!(received.iter().any(|frame| frame["message"] == "step 99"));
        assert_eq!(
            received.last(),
            Some(&json!({"type":"result", "result":"done"}))
        );
        assert_eq!(
            received
                .iter()
                .filter(|frame| frame["type"] == "result")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn deadline_preserves_the_workers_pre_journal_error() {
        let (_root, app) = crate::api::tests::fixture(true);
        let response = register(
            &app,
            "held".into(),
            intent(),
            Duration::from_millis(10),
            |cancel: &CancellationToken, _: &(dyn Fn(&str) + Sync), _: &dyn Fn(&Value)| {
                let start = std::time::Instant::now();
                while !cancel.is_cancelled() {
                    assert!(start.elapsed() < WAIT);
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(unavailable("source_unavailable", "input read cancelled"))
            },
        )
        .unwrap();
        assert_eq!(
            frames(response).await.last().unwrap()["code"],
            "source_unavailable"
        );
    }

    #[tokio::test]
    async fn timeout_and_shutdown_keep_running_jobs_until_the_worker_exits() {
        for shutdown in [false, true] {
            let (_root, mut app) = crate::api::tests::fixture(true);
            app.shared_mut().transfers = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
            let (started, entered) = oneshot::channel();
            let (cancelled, stopped) = oneshot::channel();
            let (release, released) = std::sync::mpsc::channel();
            let deadline = if shutdown {
                WAIT
            } else {
                Duration::from_millis(100)
            };
            let response = register(
                &app,
                "held".into(),
                intent(),
                deadline,
                move |cancel: &CancellationToken, _: &(dyn Fn(&str) + Sync), _: &dyn Fn(&Value)| {
                    started.send(()).unwrap();
                    let start = std::time::Instant::now();
                    while !cancel.is_cancelled() {
                        assert!(start.elapsed() < WAIT);
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    cancelled.send(()).unwrap();
                    released.recv_timeout(WAIT).unwrap();
                    if shutdown {
                        Err(unavailable("unavailable", "stopped"))
                    } else {
                        Ok(json!("committed"))
                    }
                },
            )
            .unwrap();
            timeout(WAIT, entered).await.unwrap().unwrap();
            let drain = shutdown.then(|| {
                let app = app.clone();
                tokio::spawn(async move { app.volume_jobs.shutdown().await })
            });
            timeout(WAIT, stopped).await.unwrap().unwrap();
            assert!(app.volume_jobs.active().contains_key("held"));
            assert_eq!(app.transfers.available_permits(), 0);
            if let Some(drain) = &drain {
                assert!(!drain.is_finished());
            }
            release.send(()).unwrap();
            if let Some(drain) = drain {
                timeout(WAIT, drain).await.unwrap().unwrap();
            }
            let received = frames(response).await;
            if shutdown {
                assert_eq!(received.last().unwrap()["type"], "error");
            } else {
                assert_eq!(
                    received.last(),
                    Some(&json!({"type":"result", "result":"committed"}))
                );
            }
            assert!(app.volume_jobs.active().is_empty());
            assert_eq!(app.transfers.available_permits(), 1);
        }
    }
}
