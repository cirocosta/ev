//! Reading and saving one text file of a session's workspace: the typed
//! answers of [`Hub::read_file`](crate::Hub::read_file) and
//! [`Hub::save_file`](crate::Hub::save_file).
//!
//! The server serves text only: UTF-8 without a NUL, at most
//! [`MAX_FILE_BYTES`], a regular file. It refuses anything else with the
//! code `invalid` and words, so the kind of a refusal is read from those
//! words here, once, and the application matches on a type.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ev_client::Error;
use ev_protocol::FileContent;

use crate::request::{RequestError, client_error_text};

pub use ev_protocol::MAX_FILE_BYTES;

/// A conditional working-file read, stamped by the connection that supplied it.
#[derive(Debug)]
pub struct FileCheck {
    pub(crate) file: Option<FileContent>,
    pub(crate) current: Option<Arc<AtomicBool>>,
}

impl FileCheck {
    pub fn new(file: Option<FileContent>) -> Self {
        Self {
            file,
            current: None,
        }
    }
}

/// Compares newly read text to a caller's confirmed baseline off the UI thread.
pub struct FileBaseline {
    /// Size of the confirmed saved text, including its final line ending.
    pub bytes: Option<usize>,
    /// Compares a later read to that confirmed text.
    pub matches: Arc<dyn Fn(&str) -> bool + Send + Sync>,
}

/// Changes to a watched disk file. An error keeps the last successful text.
#[derive(Debug, Default)]
pub struct FileWatchState {
    /// The exact last observed version, independent of content changes.
    pub version: String,
    /// The last changed content; with a baseline its embedded version may be older.
    pub file: Option<Arc<FileContent>>,
    pub error: Option<FileReadError>,
    current: Option<Arc<AtomicBool>>,
}

impl FileWatchState {
    pub fn is_current(&self) -> bool {
        self.current
            .as_ref()
            .is_none_or(|current| current.load(Ordering::Acquire))
    }

    pub fn route(&self) -> Option<crate::source::FolderRoute> {
        self.current
            .as_ref()
            .map(|current| crate::source::FolderRoute(Arc::clone(current)))
    }
}

/// A visible consumer's read loop. Dropping it prevents new file requests.
pub struct FileWatch {
    slot: Option<crate::Slot<FileWatchState>>,
    requests: crate::FileRequests,
    cancel: tokio_util::sync::CancellationToken,
}

impl FileWatch {
    pub(crate) fn new(
        slot: crate::Slot<FileWatchState>,
        requests: crate::FileRequests,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Self {
        Self {
            slot: Some(slot),
            requests,
            cancel,
        }
    }

    pub fn slot(&self) -> &crate::Slot<FileWatchState> {
        self.slot.as_ref().expect("watch slot")
    }
}

impl Drop for FileWatch {
    fn drop(&mut self) {
        let slot = self.slot.take().expect("watch slot");
        slot.watch(false);
        self.cancel.cancel();
        self.requests.retire_watch(slot);
    }
}

pub(crate) async fn follow_file(
    requests: crate::FileRequests,
    session: crate::SessionKey,
    path: String,
    initial: (String, Option<FileBaseline>),
    initial_route: Option<crate::FolderRoute>,
    slot: crate::Slot<FileWatchState>,
    cancel: tokio_util::sync::CancellationToken,
) {
    let (mut version, baseline) = initial;
    let mut cadence = FileCadence::new(baseline.as_ref().and_then(|base| base.bytes));
    let mut file: Option<Arc<FileContent>> = None;
    let mut current = initial_route.map(|route| route.0);
    let mut error = None;
    while !cancel.is_cancelled() {
        let (send, receive) = tokio::sync::oneshot::channel();
        requests.check_file(
            &session,
            &path,
            &version,
            current
                .as_ref()
                .map(|route| crate::FolderRoute(Arc::clone(route))),
            cancel.clone(),
            move |answer| {
                let _ = send.send(answer);
            },
        );
        let answer = tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            answer = receive => match answer {
                Ok(answer) => answer,
                Err(_) => return,
            },
        };
        match answer {
            Ok(check) => {
                let moved = match (&current, &check.current) {
                    (Some(before), Some(now)) => !Arc::ptr_eq(before, now),
                    _ => false,
                };
                let size = check.file.as_ref().map(|new| new.content.len());
                let changed = check.file.filter(|new| new.version != version);
                current = check.current;
                let changed_version = changed.is_some();
                if let Some(new) = changed {
                    let new = Arc::new(new);
                    let same = if let Some(baseline) = baseline.as_ref() {
                        let matches = Arc::clone(&baseline.matches);
                        let candidate = Arc::clone(&new);
                        let previous = file.clone();
                        // comparing a large document must not occupy a UI or async worker.
                        tokio::task::spawn_blocking(move || {
                            if let Some(previous) = previous {
                                candidate.content == previous.content
                            } else {
                                matches(&candidate.content)
                            }
                        })
                        .await
                        .unwrap_or(false)
                    } else {
                        false
                    };
                    if current
                        .as_ref()
                        .is_some_and(|route| !route.load(Ordering::Acquire))
                    {
                        continue;
                    }
                    version.clone_from(&new.version);
                    if !same {
                        file = Some(new);
                    }
                }
                if current
                    .as_ref()
                    .is_some_and(|route| !route.load(Ordering::Acquire))
                {
                    continue;
                }
                let recovered = error.take().is_some();
                cadence.success(size, moved || recovered);
                let publish = changed_version || recovered || moved;
                if publish {
                    slot.publish(Arc::new(FileWatchState {
                        version: version.clone(),
                        file: file.clone(),
                        error: None,
                        current: current.clone(),
                    }));
                }
            }
            Err(next) => {
                cadence.failure(error.is_some());
                if error.as_ref() != Some(&next) {
                    error = Some(next);
                    slot.publish(Arc::new(FileWatchState {
                        version: version.clone(),
                        file: file.clone(),
                        error: error.clone(),
                        current: current.clone(),
                    }));
                }
            }
        }
        tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            () = tokio::time::sleep(cadence.delay) => {},
        }
    }
}

const INTERVAL: Duration = Duration::from_millis(250);
const LARGE_IDLE: Duration = Duration::from_secs(1);
const BACKOFF: Duration = Duration::from_secs(4);
const LARGE_FILE: usize = 1024 * 1024;

struct FileCadence {
    bytes: Option<usize>,
    unchanged: u8,
    delay: Duration,
}

impl FileCadence {
    fn new(bytes: Option<usize>) -> Self {
        Self {
            bytes,
            unchanged: 0,
            delay: INTERVAL,
        }
    }

    fn success(&mut self, bytes: Option<usize>, reset: bool) {
        if let Some(bytes) = bytes {
            self.bytes = Some(bytes);
        }
        if bytes.is_none() && !reset && self.bytes.is_none_or(|bytes| bytes >= LARGE_FILE) {
            self.unchanged = self.unchanged.saturating_add(1);
        } else {
            self.unchanged = 0;
        }
        self.delay = if self.unchanged >= 4 {
            LARGE_IDLE
        } else {
            INTERVAL
        };
    }

    fn failure(&mut self, already_failed: bool) {
        self.unchanged = 0;
        if !already_failed {
            // the idle cadence must not change the first error retry.
            self.delay = INTERVAL;
        }
        self.delay = (self.delay * 2).min(BACKOFF);
    }
}

/// Why the server does not serve a file as text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsupported {
    /// Not UTF-8 text.
    Binary,
    /// Larger than [`MAX_FILE_BYTES`].
    Oversized,
    /// The server's one message for a file that is binary or oversized,
    /// which it does not tell apart.
    BinaryOrOversized,
    /// Another `invalid` refusal (a special file, a path the server does
    /// not allow); the message says which.
    Other,
}

/// Why a file was not read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileReadError {
    /// The server will not serve the file as text.
    Unsupported {
        kind: Unsupported,
        message: Arc<str>,
    },
    /// There is no such file.
    Missing(Arc<str>),
    /// The peer cannot follow saved changes without an update.
    UpdateRequired,
    /// The request failed: the connection, the machine, the bound on
    /// file requests, or another refusal.
    Failed(RequestError),
}

impl From<RequestError> for FileReadError {
    fn from(error: RequestError) -> Self {
        Self::Failed(error)
    }
}

impl std::fmt::Display for FileReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported { message, .. } | Self::Missing(message) => f.write_str(message),
            Self::UpdateRequired => f.write_str("Update the server to follow file changes"),
            Self::Failed(error) => error.fmt(f),
        }
    }
}

/// Why a file was not saved. In every case the caller still has its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveError {
    /// The file changed on the server since the version the save named.
    /// Nothing was written. `server` is what the server has now: `None`
    /// when it could not be read again (deleted, or unsupported now).
    Conflict { server: Option<Arc<FileContent>> },
    /// The save may or may not have happened: the connection was lost,
    /// the answer could not be read, or a proxy answered in the server's
    /// place. It was not sent again.
    Uncertain(Arc<str>),
    /// The server's own word (`saved_uncertain`): it replaced the file
    /// but could not confirm it. This one is known to have happened.
    Unconfirmed(Arc<str>),
    /// Another client controls the session.
    NotController,
    /// The server refused with this code and these words (`invalid` for
    /// text it will not take, `not_found`, ...).
    Refused { code: Arc<str>, message: Arc<str> },
    /// The request failed before it was sent: the machine is unknown, or
    /// there are too many file requests.
    Failed(RequestError),
}

impl From<RequestError> for SaveError {
    fn from(error: RequestError) -> Self {
        Self::Failed(error)
    }
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Conflict { .. } => f.write_str("the file changed on the server"),
            Self::Uncertain(message)
            | Self::Unconfirmed(message)
            | Self::Refused { message, .. } => f.write_str(message),
            Self::NotController => f.write_str("another client controls this session"),
            Self::Failed(error) => error.fmt(f),
        }
    }
}

/// The typed reason a read failed.
pub(crate) fn read_error(error: &Error) -> FileReadError {
    let message: Arc<str> = client_error_text(error).as_ref().into();
    match error.code() {
        Some("not_found") => FileReadError::Missing(message),
        Some("invalid") => {
            let kind = if message.contains("UTF-8 text of at most") {
                Unsupported::BinaryOrOversized
            } else if message.contains("UTF-8") {
                Unsupported::Binary
            } else if message.contains("at most 1 MB") || message.contains("at most 2.5 MiB") {
                Unsupported::Oversized
            } else {
                Unsupported::Other
            };
            FileReadError::Unsupported { kind, message }
        }
        _ => FileReadError::Failed(RequestError::Failed(message)),
    }
}

/// The typed reason a save failed, without the conflict's `server`,
/// which the caller reads.
pub(crate) fn save_error(error: &Error) -> SaveError {
    let message = client_error_text(error);
    match (error, error.code()) {
        (_, Some("saved_uncertain")) => SaveError::Unconfirmed(message.as_ref().into()),
        _ if error.write_may_have_succeeded() => {
            SaveError::Uncertain(format!("{message}; the save may have completed").into())
        }
        (_, Some("conflict")) => SaveError::Conflict { server: None },
        (_, Some("not_controller")) => SaveError::NotController,
        (Error::Refused { code, .. }, _) if !code.is_empty() => SaveError::Refused {
            code: code.as_str().into(),
            message: message.as_ref().into(),
        },
        (Error::Io(_) | Error::Decode(_) | Error::Refused { .. }, _) => {
            SaveError::Uncertain(format!("{message}; the save may have completed").into())
        }
        (Error::Invalid(_), _) => SaveError::Failed(RequestError::new(&message)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_route_lost_during_baseline_comparison_cannot_publish() {
        use std::sync::{Mutex, atomic::AtomicUsize, mpsc};

        struct Checks {
            current: Arc<AtomicBool>,
            calls: AtomicUsize,
            second: mpsc::Sender<()>,
        }
        impl crate::Source for Checks {
            fn watch(
                &self,
                cancel: tokio_util::sync::CancellationToken,
                _: tokio::sync::mpsc::Sender<crate::DirectoryUpdate>,
            ) -> crate::BoxFuture<'static, ()> {
                Box::pin(async move { cancel.cancelled().await })
            }
            fn follow(
                &self,
                _: crate::SessionKey,
                _: u64,
                cancel: tokio_util::sync::CancellationToken,
                _: tokio::sync::mpsc::Sender<crate::Batch>,
            ) -> crate::BoxFuture<'static, ()> {
                Box::pin(async move { cancel.cancelled().await })
            }
            fn check_file(
                &self,
                _: crate::SessionKey,
                _: String,
                _: String,
                _: Option<crate::FolderRoute>,
            ) -> Option<crate::BoxFuture<'static, Result<FileCheck, FileReadError>>> {
                if self.calls.fetch_add(1, Ordering::AcqRel) == 0 {
                    let current = Arc::clone(&self.current);
                    Some(Box::pin(async move {
                        Ok(FileCheck {
                            file: Some(FileContent {
                                path: "a.md".into(),
                                content: "old".into(),
                                version: "v1".into(),
                                git_head: None,
                            }),
                            current: Some(current),
                        })
                    }))
                } else {
                    self.second.send(()).unwrap();
                    Some(Box::pin(std::future::pending()))
                }
            }
        }
        let current = Arc::new(AtomicBool::new(true));
        let (second_tx, second_rx) = mpsc::channel();
        let hub = crate::Hub::new(
            Arc::new(Checks {
                current: Arc::clone(&current),
                calls: AtomicUsize::new(0),
                second: second_tx,
            }),
            crate::Wakes::new(|| {}),
            crate::Config::default(),
        );
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        let watch = hub.file_requests().watch_file_with_baseline(
            crate::SessionKey::new("remote", "session"),
            "a.md".into(),
            "v0".into(),
            None,
            Some(FileBaseline {
                bytes: None,
                matches: Arc::new(move |_| {
                    entered_tx.send(()).unwrap();
                    release_rx.lock().unwrap().recv().unwrap();
                    false
                }),
            }),
        );
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        current.store(false, Ordering::Release);
        release_tx.send(()).unwrap();
        second_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            watch.slot().generation(),
            0,
            "the stale result was published"
        );
        drop(watch);
        hub.shutdown();
    }

    #[test]
    fn cadence_slows_only_known_large_unchanged_files_and_resets() {
        let mut unknown = FileCadence::new(None);
        let mut small = FileCadence::new(Some(LARGE_FILE - 1));
        for _ in 0..3 {
            unknown.success(None, false);
            small.success(None, false);
        }
        assert_eq!(unknown.delay, INTERVAL);
        unknown.success(None, false);
        assert_eq!(unknown.delay, LARGE_IDLE);
        unknown.success(Some(2), false);
        for _ in 0..8 {
            unknown.success(None, false);
            small.success(None, false);
        }
        assert_eq!(unknown.delay, INTERVAL);
        assert_eq!(small.delay, INTERVAL);

        let mut large = FileCadence::new(Some(LARGE_FILE));
        for _ in 0..3 {
            large.success(None, false);
            assert_eq!(large.delay, INTERVAL);
        }
        large.success(None, false);
        assert_eq!(large.delay, LARGE_IDLE);
        large.success(Some(LARGE_FILE + 1), false);
        assert_eq!(large.delay, INTERVAL);
        for _ in 0..4 {
            large.success(None, false);
        }
        assert_eq!(large.delay, LARGE_IDLE);
        large.success(None, true);
        assert_eq!(large.delay, INTERVAL);
        for _ in 0..4 {
            large.success(None, false);
        }
        large.failure(false);
        assert_eq!(large.delay, Duration::from_millis(500));
        large.failure(true);
        assert_eq!(large.delay, Duration::from_secs(1));
        large.success(None, true);
        assert_eq!(large.delay, INTERVAL);
        large.success(Some(2), false);
        for _ in 0..8 {
            large.success(None, false);
        }
        assert_eq!(large.delay, INTERVAL);
    }

    fn refused(code: &str, text: &str) -> Error {
        Error::Refused {
            status: 400,
            code: code.into(),
            text: text.into(),
            reason: None,
        }
    }

    #[test]
    fn the_servers_words_become_kinds() {
        let kind = |text: &str| match read_error(&refused("invalid", text)) {
            FileReadError::Unsupported { kind, .. } => kind,
            other => panic!("{other:?}"),
        };
        assert_eq!(kind("file must contain UTF-8 text"), Unsupported::Binary);
        for limit in ["1 MB", "2.5 MiB"] {
            assert_eq!(
                kind(&format!("file must be UTF-8 text of at most {limit}")),
                Unsupported::BinaryOrOversized
            );
            assert_eq!(
                kind(&format!(
                    "file must be a regular text file of at most {limit}"
                )),
                Unsupported::Oversized
            );
        }
        assert_eq!(
            kind("file has unsupported special permissions"),
            Unsupported::Other
        );
        assert!(matches!(
            read_error(&refused("not_found", "no such file or directory")),
            FileReadError::Missing(_)
        ));
    }

    #[test]
    fn what_fails_after_the_request_left_is_uncertain() {
        let cut = Error::Refused {
            status: 504,
            code: String::new(),
            text: "gateway timeout".into(),
            reason: None,
        };
        assert!(matches!(save_error(&cut), SaveError::Uncertain(_)));
        assert!(matches!(
            save_error(&Error::Decode("missing field".into())),
            SaveError::Uncertain(_)
        ));
        // the server's own refusal, with its code, did not save
        assert!(matches!(
            save_error(&refused("invalid", "not text")),
            SaveError::Refused { .. }
        ));
        // a request that was never made did not save
        assert!(matches!(
            save_error(&Error::Invalid("no route".into())),
            SaveError::Failed(_)
        ));
    }

    #[test]
    fn coded_gateway_failures_do_not_look_like_save_refusals() {
        for code in ["conflict", "not_controller", "internal"] {
            let error = Error::Refused {
                status: 504,
                code: code.into(),
                text: "gateway timeout".into(),
                reason: None,
            };
            assert!(matches!(save_error(&error), SaveError::Uncertain(_)));
        }
    }

    #[test]
    fn a_lost_connection_is_uncertain_and_a_conflict_is_not() {
        let io = Error::Io(std::io::Error::from(std::io::ErrorKind::ConnectionReset));
        assert!(matches!(save_error(&io), SaveError::Uncertain(_)));
        assert!(matches!(
            save_error(&refused("conflict", "file changed")),
            SaveError::Conflict { server: None }
        ));
        assert!(matches!(
            save_error(&refused("saved_uncertain", "could not confirm")),
            SaveError::Unconfirmed(_)
        ));
        assert_eq!(
            save_error(&refused("not_controller", "x")),
            SaveError::NotController
        );
    }

    #[test]
    fn a_refusal_without_the_servers_code_may_hide_a_save() {
        // a proxy's 500 with a body that is not the server's JSON
        for status in [400, 500, 502, 503] {
            let proxy = Error::Refused {
                status,
                code: String::new(),
                text: String::new(),
                reason: None,
            };
            assert!(
                matches!(save_error(&proxy), SaveError::Uncertain(_)),
                "{status}"
            );
        }
    }
}
