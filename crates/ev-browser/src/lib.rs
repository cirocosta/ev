//! A lazy, session-owned Chrome browser. Page content is untrusted input.
mod request;
mod runtime;
pub use request::Request;
use std::fmt::Write as _;
use std::{
    collections::BTreeMap,
    fmt,
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    Local,
    Transport,
    Deadline,
    Cleanup,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionOutcome {
    Unchanged,
    Unknown,
    Completed,
}
#[derive(Debug)]
pub struct Error {
    pub message: String,
    pub kind: FailureKind,
    pub outcome: ActionOutcome,
}
impl Error {
    pub fn is_transport(&self) -> bool {
        matches!(
            self.kind,
            FailureKind::Transport | FailureKind::Deadline | FailureKind::Cleanup
        )
    }
    pub fn is_completed(&self) -> bool {
        self.outcome == ActionOutcome::Completed
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self {
        err(value.to_string())
    }
}
pub type Result<T> = std::result::Result<T, Error>;
fn err(message: impl Into<String>) -> Error {
    Error {
        message: message.into(),
        kind: FailureKind::Local,
        outcome: ActionOutcome::Unchanged,
    }
}
fn transport(message: impl Into<String>) -> Error {
    Error {
        message: message.into(),
        kind: FailureKind::Transport,
        outcome: ActionOutcome::Unknown,
    }
}
fn cleanup(message: impl Into<String>) -> Error {
    Error {
        message: message.into(),
        kind: FailureKind::Cleanup,
        outcome: ActionOutcome::Unknown,
    }
}
fn deadline(message: impl Into<String>) -> Error {
    Error {
        message: message.into(),
        kind: FailureKind::Deadline,
        outcome: ActionOutcome::Unknown,
    }
}
fn completed(mut error: Error) -> Error {
    error.outcome = ActionOutcome::Completed;
    error
}
fn check_cancel(cancel: &AtomicBool, closed: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) || closed.load(Ordering::Acquire) {
        Err(transport("browser operation cancelled"))
    } else {
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub directory: PathBuf,
    pub environment: BTreeMap<String, String>,
}
#[derive(Default, Debug)]
pub struct Observation {
    pub text: String,
    pub image: Vec<u8>,
    pub mime: String,
}
struct Owner {
    runtime: Option<runtime::Runtime>,
    next_ref: u64,
    cleanup_problem: Option<String>,
}
/// Creation and unused close allocate no browser resources or background work.
pub struct Browser {
    config: Config,
    owner: Mutex<Owner>,
    closed: AtomicBool,
}
impl Browser {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            owner: Mutex::new(Owner {
                runtime: None,
                next_ref: 0,
                cleanup_problem: None,
            }),
            closed: AtomicBool::new(false),
        }
    }
    pub fn execute(&self, request: Request, cancel: &AtomicBool) -> Result<Observation> {
        let value = serde_json::to_value(request).map_err(|_| err("invalid browser arguments"))?;
        let request = Request::parse(&value)?;
        check_cancel(cancel, &self.closed)?;
        let mut owner = loop {
            match self.owner.try_lock() {
                Ok(owner) => break owner,
                Err(std::sync::TryLockError::WouldBlock) => {
                    check_cancel(cancel, &self.closed)?;
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(_) => return Err(err("browser owner failed")),
            }
        };
        check_cancel(cancel, &self.closed)?;
        if request.action == "close" {
            retire(&mut owner)?;
            return Ok(Observation {
                text: "browser closed".into(),
                ..Observation::default()
            });
        }
        self.ensure_runtime(&mut owner, &request.action, cancel)?;
        let mut runtime = owner.runtime.take().expect("started runtime");
        let halt = runtime::Interrupt {
            cancel,
            closed: &self.closed,
        };
        let result = runtime.execute(&request, &mut owner.next_ref, halt);
        match result {
            Ok(mut observation) => {
                if request.observe() {
                    match runtime.snapshot("", false, &mut owner.next_ref, halt) {
                        Ok(snapshot) => {
                            observation.text.push('\n');
                            observation.text.push_str(&snapshot);
                        }
                        Err(error) => {
                            observation.text = format!(
                                "Action completed, but its follow-up observation failed. Do not repeat the completed action; request a new snapshot or open a fresh page. Details: {error}\n{}",
                                observation.text
                            );
                            if error.is_transport() {
                                owner.runtime = Some(runtime);
                                if let Err(cleanup) = retire(&mut owner) {
                                    let _ = write!(observation.text, "\n{cleanup}");
                                }
                                observation.text = bounded(&observation.text);
                                return Ok(observation);
                            }
                        }
                    }
                }
                observation.text = bounded(&observation.text);
                owner.runtime = Some(runtime);
                Ok(observation)
            }
            Err(mut error) => {
                owner.runtime = Some(runtime);
                if error.is_transport()
                    && let Err(cleanup) = retire(&mut owner)
                {
                    error.message = format!("{error}; {cleanup}");
                    error.kind = FailureKind::Cleanup;
                }
                if error.is_completed() {
                    return Ok(Observation {
                        text: bounded(&format!(
                            "Action completed, but its follow-up observation failed. Do not repeat the completed action; request a new snapshot or open a fresh page. Details: {error}"
                        )),
                        ..Observation::default()
                    });
                }

                if request.effect().is_some() {
                    error.outcome = ActionOutcome::Unknown;
                    error.message = format!(
                        "browser action failed; its outcome may be unknown. Inspect the page before repeating a mutation: {}",
                        error.message
                    );
                }
                Err(error)
            }
        }
    }
    fn ensure_runtime(&self, owner: &mut Owner, action: &str, cancel: &AtomicBool) -> Result<()> {
        if let Some(problem) = &owner.cleanup_problem {
            return Err(cleanup(problem.clone()));
        }
        if owner.runtime.is_none() {
            if !matches!(action, "open" | "tab_new") {
                return Err(err("no browser is open; use browser action=open first"));
            }
            match runtime::Runtime::start(
                &self.config,
                runtime::Interrupt {
                    cancel,
                    closed: &self.closed,
                },
            ) {
                Ok(runtime) => owner.runtime = Some(runtime),
                Err(failure) => {
                    let runtime::StartupFailure {
                        error,
                        owner: failed_owner,
                    } = failure;
                    if let Some(runtime) = failed_owner {
                        owner.runtime = Some(*runtime);
                    }
                    if error.kind == FailureKind::Cleanup {
                        owner.cleanup_problem = Some(error.message.clone());
                    }
                    return Err(error);
                }
            }
        }
        Ok(())
    }
    /// Whether a browser runs, or a request holds it.
    pub fn is_open(&self) -> bool {
        match self.owner.try_lock() {
            Ok(owner) => owner.runtime.is_some(),
            Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner().runtime.is_some(),
            Err(std::sync::TryLockError::WouldBlock) => true,
        }
    }
    pub fn try_close(&self) -> Result<()> {
        self.closed.store(true, Ordering::Release);
        let mut owner = self
            .owner
            .lock()
            .map_err(|_| cleanup("browser owner failed during cleanup"))?;
        retire(&mut owner)
    }
    pub fn close(&self) {
        let _ = self.try_close();
    }
}
impl Drop for Browser {
    fn drop(&mut self) {
        self.close();
    }
}
fn retire(owner: &mut Owner) -> Result<()> {
    if let Some(mut runtime) = owner.runtime.take() {
        if let Err(error) = runtime.stop() {
            owner.cleanup_problem = Some(error.message.clone());
            owner.runtime = Some(runtime);
            return Err(error);
        }
        owner.cleanup_problem = None;
    }
    owner
        .cleanup_problem
        .as_ref()
        .map_or(Ok(()), |problem| Err(cleanup(problem.clone())))
}
fn bounded(text: &str) -> String {
    if text.len() <= 32 << 10 {
        return text.into();
    }
    let mut end = (32 << 10) - 100;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n[observation truncated; scope the next snapshot/read with selector]",
        &text[..end]
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn unused_owner_and_invalid_actions_never_start_chrome() {
        let directory = tempfile::tempdir().unwrap();
        let browser = Browser::new(Config {
            directory: directory.path().into(),
            environment: BTreeMap::from([(
                "EV_BROWSER_CHROME".into(),
                "/definitely/not/chrome".into(),
            )]),
        });
        let request = Request::parse(&json!({"action":"snapshot"})).unwrap();
        assert!(
            browser
                .execute(request, &AtomicBool::new(false))
                .unwrap_err()
                .to_string()
                .contains("no browser is open")
        );
        assert!(
            std::fs::read_dir(directory.path())
                .unwrap()
                .next()
                .is_none()
        );
        browser.close();
        let request = Request::parse(&json!({"action":"open","url":"http://localhost"})).unwrap();
        assert!(browser.execute(request, &AtomicBool::new(false)).is_err());
    }
    #[test]
    fn observations_clip_at_utf8_boundaries() {
        let text = "é".repeat(32 << 10);
        let clipped = bounded(&text);
        assert!(clipped.len() <= 32 << 10);
        assert!(
            clipped
                .ends_with("[observation truncated; scope the next snapshot/read with selector]")
        );
    }
    #[test]
    #[ignore = "requires installed Chrome with working sandbox; set EV_BROWSER_TEST_CHROME"]
    fn live_local_page_input_snapshot_and_screenshot() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
        };
        let chrome = std::env::var("EV_BROWSER_TEST_CHROME").expect("set EV_BROWSER_TEST_CHROME");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for mut stream in listener.incoming().take(1).flatten() {
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                let mut bytes = [0; 4096];
                let _ = stream.read(&mut bytes);
                let body = "<!doctype html><title>Fixture</title><label>Name<input id=name></label><button id=button onclick=\"document.body.dataset.clicked='yes'\">Run</button>";
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let browser = Browser::new(Config {
            directory: dir.path().into(),
            environment: BTreeMap::from([
                ("EV_BROWSER_CHROME".into(), chrome),
                ("PATH".into(), "/usr/bin:/bin".into()),
            ]),
        });
        let cancel = AtomicBool::new(false);
        let opened = browser
            .execute(
                Request::parse(&json!({"action":"open","url":format!("http://{address}/")}))
                    .unwrap(),
                &cancel,
            )
            .unwrap();
        assert!(opened.text.contains("Name"), "{}", opened.text);
        browser
            .execute(
                Request::parse(&json!({"action":"fill","selector":"#name","text":"Ada"})).unwrap(),
                &cancel,
            )
            .unwrap();
        browser
            .execute(
                Request::parse(&json!({"action":"click","selector":"#button"})).unwrap(),
                &cancel,
            )
            .unwrap();
        let screenshot = browser
            .execute(
                Request::parse(&json!({"action":"screenshot"})).unwrap(),
                &cancel,
            )
            .unwrap();
        assert!(screenshot.image.starts_with(b"\x89PNG\r\n\x1a\n"));
        browser.close();
        let _ = server.join();
    }
}
