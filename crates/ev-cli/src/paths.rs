use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use ev_client::{Client, Endpoint};

use crate::{BUILD, Error, Result};

/// How long a server may take to stop, and to start.
const WAIT: Duration = Duration::from_secs(15);
/// Allow another command a full stop and start plus a little scheduling time.
const LAUNCH_WAIT: Duration = Duration::from_secs(35);

#[derive(Debug, Clone)]
pub struct Paths {
    pub state: PathBuf,
    pub config: PathBuf,
    pub codex: PathBuf,
    /// The `PATH` for the server and the viewer started from here, when an
    /// app launch resolved one; otherwise they inherit this process's.
    pub path: Option<String>,
}

impl Paths {
    pub fn find() -> Result<Self> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| Error::Message("HOME is required to locate ev files".into()))?;
        // only a relative value needs the working directory, which may be gone.
        let path = |key: &str, default: PathBuf| -> Result<PathBuf> {
            let path = std::env::var_os(key)
                .filter(|value| !value.is_empty())
                .map_or(default, PathBuf::from);
            Ok(if path.is_absolute() {
                path
            } else {
                std::env::current_dir()?.join(path)
            })
        };
        Ok(Self {
            state: path("EV_STATE", home.join(".local/state/ev"))?,
            config: path("EV_HOME", home.join(".ev"))?,
            codex: path("CODEX_HOME", home.join(".codex"))?,
            path: None,
        })
    }

    pub fn client(&self, id: &str) -> Client {
        Client::new(Endpoint::Socket(self.state.join("ev.sock")), id)
    }

    pub fn local(&self, id: &str, upgrade: bool) -> Result<Client> {
        let client = self.client(id);
        // Another launcher may be stopping the server. Retry a dropped
        // reply under the lock before deciding whether to replace it.
        let info = client.info();
        if !matches!(&info, Err(ev_client::Error::Io(error)) if gone(error))
            && self.current(info, upgrade)?
        {
            return Ok(client);
        }
        self.create_state()?;
        let _launch = self.launch_lock(LAUNCH_WAIT)?;
        match client.info() {
            Err(error) if absent(&error) => self.start(&client)?,
            info => {
                if !self.current(info, upgrade)? && Self::replaceable(&client)? {
                    self.halt(&client)?;
                    self.start(&client)?;
                }
            }
        }
        Ok(client)
    }

    /// Only a successful probe of a different, compatible build can return false.
    fn current(
        &self,
        info: std::result::Result<ev_client::Info, ev_client::Error>,
        upgrade: bool,
    ) -> Result<bool> {
        match info {
            Ok(info) if info.api != ev_protocol::API => Err(Error::Message(format!(
                "local server speaks API {}; stop it with ev stop before starting this build",
                info.api
            ))),
            Ok(info) => Ok(!upgrade || BUILD.contains("-dirty") || info.build == BUILD),
            // the client names a path too long to connect to.
            Err(ev_client::Error::Io(error)) if error.kind() != io::ErrorKind::InvalidInput => {
                Err(Error::at(self.state.join("ev.sock").display(), error))
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Serialize the decision and the entire stop/start sequence. A timeout
    /// cannot tell us whether the holder is still replacing the daemon.
    fn launch_lock(&self, timeout: Duration) -> Result<fs::File> {
        let path = self.state.join("launch.lock");
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed())
            .open(&path)
            .map_err(|error| Error::at(path.display(), error))?;
        let until = Instant::now() + timeout;
        loop {
            match lock.try_lock() {
                Ok(()) => return Ok(lock),
                Err(fs::TryLockError::WouldBlock) if Instant::now() < until => {
                    // After an upgrade each waiter holds the lock for one
                    // local probe. Long sleeps compound across a burst.
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(fs::TryLockError::WouldBlock) => {
                    return Err(Error::Message(format!(
                        "timed out waiting for another ev command to release {}",
                        path.display()
                    )));
                }
                Err(fs::TryLockError::Error(error)) => {
                    return Err(Error::at(path.display(), error));
                }
            }
        }
    }

    fn create_state(&self) -> Result<()> {
        fs::create_dir_all(&self.state)
            .and_then(|()| fs::set_permissions(&self.state, fs::Permissions::from_mode(0o700)))
            .map_err(|error| Error::at(self.state.display(), error))
    }

    fn replaceable(client: &Client) -> Result<bool> {
        Ok(!client.list()?.iter().any(busy))
    }

    pub fn restart(&self, client: &Client, force: bool) -> Result<()> {
        self.create_state()?;
        let _launch = self.launch_lock(LAUNCH_WAIT)?;
        match shutdown_probe(client) {
            Ok(()) if !force && !Self::replaceable(client)? => {
                return Err(Error::Message(
                    "the local server has active work; finish it or use ev restart --force".into(),
                ));
            }
            Ok(()) => self.halt(client)?,
            Err(error) if absent(&error) => {}
            Err(error) => return Err(error.into()),
        }
        self.start(client)
    }

    fn start(&self, client: &Client) -> Result<()> {
        let log_path = self.state.join("server.log");
        let log = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(&log_path)
            .map_err(|error| Error::at(log_path.display(), error))?;
        let mut server = Command::new(std::env::current_exe()?);
        self.export(&mut server);
        let child = server
            .arg("serve")
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .process_group(0)
            .spawn()?;
        let mut detached = DetachedChild(Some(child));
        let child = detached.0.as_mut().expect("owned detached child");
        wait_for_server(client, &log_path, || child.try_wait())
    }

    /// Gives `command` where the files of this ev are and, for an app
    /// launch, its `PATH`.
    pub fn export(&self, command: &mut Command) {
        command
            .env("EV_STATE", &self.state)
            .env("EV_HOME", &self.config)
            .env("CODEX_HOME", &self.codex);
        if let Some(path) = &self.path {
            command.env("PATH", path);
        }
    }

    pub fn stop(&self, client: &Client) -> Result<()> {
        if !self.state.try_exists()? {
            return Ok(());
        }
        let _launch = self.launch_lock(LAUNCH_WAIT)?;
        self.halt(client)
    }

    fn halt(&self, client: &Client) -> Result<()> {
        match shutdown_probe(client) {
            Err(error) if absent(&error) => return Ok(()),
            result => {
                result?;
            }
        }
        match client.shutdown() {
            // a server may exit before its answer arrives; the polls decide.
            Ok(()) => {}
            Err(ev_client::Error::Io(error)) if gone(&error) => {}
            Err(error) => return Err(error.into()),
        }
        let until = Instant::now() + WAIT;
        while Instant::now() < until {
            match shutdown_probe(client) {
                Err(ev_client::Error::Io(error)) if gone(&error) => {
                    if self.daemon_released()? {
                        return Ok(());
                    }
                    std::thread::sleep(Duration::from_millis(40));
                }
                Err(error) => return Err(error.into()),
                Ok(()) => std::thread::sleep(Duration::from_millis(40)),
            }
        }
        Err(Error::Message(format!(
            "server did not stop within 15 seconds; inspect {}",
            self.state.join("server.log").display()
        )))
    }

    fn daemon_released(&self) -> Result<bool> {
        use rustix::fs::{FlockOperation, Mode, OFlags, flock, open};
        let lock = match open(
            self.state.join("server.lock"),
            OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
        ) {
            Ok(lock) => lock,
            Err(rustix::io::Errno::NOENT) => return Ok(true),
            Err(error) => return Err(std::io::Error::from(error).into()),
        };
        match flock(lock, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(true),
            Err(rustix::io::Errno::WOULDBLOCK) => Ok(false),
            Err(error) => Err(std::io::Error::from(error).into()),
        }
    }
}

fn wait_for_server(
    client: &Client,
    log_path: &std::path::Path,
    mut exited: impl FnMut() -> io::Result<Option<std::process::ExitStatus>>,
) -> Result<()> {
    let until = Instant::now() + WAIT;
    loop {
        if startup_ready(client)? {
            return Ok(());
        }
        if let Some(status) = exited()? {
            // a concurrent launcher may have acquired the daemon lock first.
            if startup_ready(client)? {
                return Ok(());
            }
            return Err(Error::Message(format!(
                "server exited with {status}; inspect {}",
                log_path.display()
            )));
        }
        if Instant::now() >= until {
            return Err(Error::Message(format!(
                "server did not start within 15 seconds; inspect {}",
                log_path.display()
            )));
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn startup_ready(client: &Client) -> Result<bool> {
    match client.info() {
        Ok(info) if info.api == ev_protocol::API => Ok(true),
        Ok(info) => Err(Error::Message(format!(
            "server started with incompatible API {}",
            info.api
        ))),
        Err(error) if error.reason() == Some("provider_settings") => Err(Error::Message(format!(
            "{}. The server is running. Use ev stop and correct the provider settings.",
            Error::from(error)
        ))),
        Err(_) => Ok(false),
    }
}

// /v1/info also reads model defaults. a failure there still proves
// the daemon is listening, including while it drains a shutdown.
fn shutdown_probe(client: &Client) -> std::result::Result<(), ev_client::Error> {
    match client.info() {
        Err(error) if error.reason() == Some("provider_settings") => Ok(()),
        result => result.map(|_| ()),
    }
}

/// Whether a request failed as a server that is exiting or gone makes it.
fn gone(error: &io::Error) -> bool {
    // macos can reject timeout setup on a peer that closed during shutdown.
    if cfg!(target_os = "macos")
        && error.raw_os_error() == Some(rustix::io::Errno::INVAL.raw_os_error())
    {
        return true;
    }
    matches!(
        error.kind(),
        io::ErrorKind::NotFound
            | io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::NotConnected
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::UnexpectedEof
    )
}

/// Whether a request failed because no server listens on the socket.
pub(super) fn absent(error: &ev_client::Error) -> bool {
    matches!(error, ev_client::Error::Io(error) if matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    ))
}

struct DetachedChild(Option<Child>);

impl Drop for DetachedChild {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

/// Whether `session` has work a server replacement would cut short. A
/// session still provisioning is not: its status cannot tell a preparation
/// in progress from one a crash left behind, which would block for good,
/// and rerunning its request resumes it.
fn busy(session: &ev_client::SessionInfo) -> bool {
    !session.turn.is_empty()
        || session.shells > 0
        || matches!(session.status.as_str(), "running" | "question")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_http::accept;
    use std::io::Write;
    use std::os::unix::net::UnixListener;
    use std::sync::mpsc;

    enum Progress {
        PollWhileLocked,
        Finished(std::result::Result<(), String>),
    }

    fn in_dir(root: &std::path::Path) -> Paths {
        Paths {
            state: root.into(),
            config: root.join("home"),
            codex: root.join("codex"),
            path: None,
        }
    }

    #[test]
    fn a_resolved_path_is_passed_to_what_is_started() {
        let path = |paths: &Paths| {
            let mut command = Command::new("unused");
            paths.export(&mut command);
            command
                .get_envs()
                .find(|(key, _)| *key == "PATH")
                .map(|(_, path)| path.map(std::ffi::OsStr::to_owned))
        };
        let mut paths = in_dir(std::path::Path::new("/unused"));
        // nothing resolved: the child inherits the PATH of this process.
        assert_eq!(path(&paths), None);
        paths.path = Some("/go/bin:/usr/bin".into());
        assert_eq!(path(&paths), Some(Some("/go/bin:/usr/bin".into())));
    }

    #[test]
    fn viewer_connection_keeps_a_compatible_different_build() {
        let root = tempfile::tempdir().unwrap();
        let paths = in_dir(root.path());
        let listener = UnixListener::bind(root.path().join("ev.sock")).unwrap();
        listener.set_nonblocking(true).unwrap();
        let fixture = std::thread::spawn(move || {
            let body = format!(
                r#"{{"api":{},"build":"different-build"}}"#,
                ev_protocol::API
            );
            accept(&listener, "GET /v1/info")
                .get_mut()
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .unwrap();
            std::thread::sleep(Duration::from_millis(100));
            assert!(
                matches!(listener.accept(), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
            );
        });
        paths.local("viewer-test", false).unwrap();
        fixture.join().unwrap();
    }

    #[test]
    fn a_second_truncated_probe_never_authorizes_an_upgrade() {
        let root = tempfile::tempdir().unwrap();
        let paths = in_dir(root.path());
        let listener = UnixListener::bind(root.path().join("ev.sock")).unwrap();
        listener.set_nonblocking(true).unwrap();
        let fixture = std::thread::spawn(move || {
            drop(accept(&listener, "GET /v1/info"));
            let mut probe = accept(&listener, "GET /v1/info");
            // Any further requests would now get connection refused.
            drop(listener);
            write!(
                probe.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Length: 12\r\n\r\n{{"
            )
            .unwrap();
        });
        let error = paths.local("viewer-test", false).err().unwrap().to_string();
        fixture.join().unwrap();
        assert!(
            error.contains("connection closed inside a content-length body"),
            "{error}"
        );
    }

    #[test]
    fn launch_lock_timeout_does_not_grant_a_turn() {
        let root = tempfile::tempdir().unwrap();
        let paths = in_dir(root.path());
        let _held = paths.launch_lock(Duration::ZERO).unwrap();
        let error = paths.launch_lock(Duration::ZERO).unwrap_err().to_string();
        assert!(error.contains("launch.lock"), "{error}");
    }

    #[test]
    fn restart_locks_a_new_state_directory_before_probing() {
        let root = tempfile::tempdir().unwrap();
        let paths = in_dir(&root.path().join("new"));
        // A separate socket lets us pause restart at its first probe.
        let client = in_dir(root.path()).client("restart-test");
        let listener = UnixListener::bind(root.path().join("ev.sock")).unwrap();
        listener.set_nonblocking(true).unwrap();
        let restart = std::thread::spawn(move || paths.restart(&client, false));
        let mut probe = accept(&listener, "GET /v1/info");
        let lock = fs::File::open(root.path().join("new/launch.lock"));
        let held =
            lock.is_ok_and(|file| matches!(file.try_lock(), Err(fs::TryLockError::WouldBlock)));
        write!(
            probe.get_mut(),
            "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n"
        )
        .unwrap();
        drop(probe);
        restart.join().unwrap().unwrap_err();
        assert!(held, "restart probed without holding launch.lock");
    }

    #[test]
    fn stopping_before_first_launch_leaves_no_state() {
        let root = tempfile::tempdir().unwrap();
        let paths = in_dir(&root.path().join("unused"));
        paths.stop(&paths.client("stop-test")).unwrap();
        assert!(!paths.state.exists());
    }

    #[test]
    fn a_command_rechecks_the_build_under_the_launch_lock() {
        let root = tempfile::tempdir().unwrap();
        let paths = in_dir(root.path());
        let listener = UnixListener::bind(root.path().join("ev.sock")).unwrap();
        listener.set_nonblocking(true).unwrap();
        let previous = paths.launch_lock(Duration::ZERO).unwrap();
        let waiting = paths.clone();
        let command = std::thread::spawn(move || waiting.local("turn-test", true).map(|_| ()));
        // The old daemon exits during the first request. The next probe
        // must hold the lock until the new daemon answers.
        drop(accept(&listener, "GET /v1/info"));
        drop(previous);
        let mut probe = accept(&listener, "GET /v1/info");
        assert!(matches!(
            fs::File::open(root.path().join("launch.lock"))
                .unwrap()
                .try_lock(),
            Err(fs::TryLockError::WouldBlock)
        ));
        let body = serde_json::json!({"api":ev_protocol::API,"build":BUILD}).to_string();
        write!(
            probe.get_mut(),
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        drop(probe);
        command.join().unwrap().unwrap();
        paths.launch_lock(Duration::ZERO).unwrap();
        assert!(!root.path().join("server.log").exists());
    }

    #[test]
    fn incompatible_daemon_that_wins_the_lock_is_rejected() {
        use std::os::unix::process::ExitStatusExt;

        let root = tempfile::tempdir().unwrap();
        let paths = in_dir(root.path());
        let client = paths.client("lock-race");
        let mut fixture = None;
        let result = wait_for_server(&client, &root.path().join("server.log"), || {
            // The first probe has failed. Publish the winner before the fallback probe.
            let listener = UnixListener::bind(root.path().join("ev.sock"))?;
            listener.set_nonblocking(true)?;
            fixture = Some(std::thread::spawn(move || {
                let body = format!(r#"{{"api":{}}}"#, ev_protocol::API - 1);
                write!(
                    accept(&listener, "GET /v1/info").get_mut(),
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }));
            Ok(Some(std::process::ExitStatus::from_raw(1 << 8)))
        });
        fixture.unwrap().join().unwrap();
        assert_eq!(
            result.unwrap_err().to_string(),
            format!(
                "server started with incompatible API {}",
                ev_protocol::API - 1
            )
        );
    }

    #[test]
    fn shutdown_not_connected_is_not_initial_absence() {
        for error in [
            io::Error::from(io::ErrorKind::NotConnected),
            io::Error::from_raw_os_error(rustix::io::Errno::NOTCONN.raw_os_error()),
        ] {
            let error = ev_client::Error::Io(error);
            assert!(!absent(&error), "{error}");
            let ev_client::Error::Io(error) = error else {
                unreachable!();
            };
            assert!(gone(&error), "{error:?}");
        }
    }

    #[test]
    fn raw_einval_is_shutdown_only_on_macos() {
        let error = ev_client::Error::Io(io::Error::from_raw_os_error(
            rustix::io::Errno::INVAL.raw_os_error(),
        ));
        assert!(!absent(&error));
        let ev_client::Error::Io(error) = error else {
            unreachable!();
        };
        assert_eq!(gone(&error), cfg!(target_os = "macos"), "{error:?}");
    }

    #[test]
    fn shutdown_keeps_argument_protocol_permission_and_timeout_errors_visible() {
        for kind in [
            io::ErrorKind::InvalidInput,
            io::ErrorKind::InvalidData,
            io::ErrorKind::PermissionDenied,
            io::ErrorKind::TimedOut,
        ] {
            let error = io::Error::new(kind, "synthetic failure");
            assert_eq!(error.raw_os_error(), None);
            assert!(!gone(&error), "{kind:?}");
            assert!(!absent(&ev_client::Error::Io(error)), "{kind:?}");
        }
        let client = Client::new(
            Endpoint::Socket(PathBuf::from(format!(
                "/private/tmp/{}/ev.sock",
                "x".repeat(200)
            ))),
            "overlong-path-test",
        );
        let error = client.info().unwrap_err();
        assert!(!absent(&error));
        let ev_client::Error::Io(error) = error else {
            panic!("expected wrapped socket-path I/O error");
        };
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(error.raw_os_error(), None);
        assert!(!gone(&error));
    }

    #[test]
    fn acknowledged_shutdown_tolerates_truncated_polls_but_waits_for_daemon_lock() {
        use rustix::fs::{FlockOperation, flock};
        for truncated in [
            "",
            "HTTP/1.1 200 OK\r\nContent-Length:",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n",
        ] {
            let root = tempfile::tempdir().unwrap();
            let paths = in_dir(root.path());
            let lock = OpenOptions::new()
                .create_new(true)
                .read(true)
                .write(true)
                .open(root.path().join("server.lock"))
                .unwrap();
            flock(&lock, FlockOperation::LockExclusive).unwrap();
            let socket = root.path().join("ev.sock");
            let listener = UnixListener::bind(&socket).unwrap();
            listener.set_nonblocking(true).unwrap();
            let (progress, receive) = mpsc::channel();
            let (release, wait_release) = mpsc::channel();
            let report = progress.clone();
            let fixture = std::thread::spawn(move || {
                // the shutdown acknowledgement completes before probes begin.
                accept(&listener, "GET /v1/info")
                    .get_mut()
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n{\"api\":7}")
                    .unwrap();
                accept(&listener, "POST /v1/shutdown")
                    .get_mut()
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                    .unwrap();
                accept(&listener, "GET /v1/info")
                    .get_mut()
                    .write_all(truncated.as_bytes())
                    .unwrap();
                // another poll proves EOF did not falsely report success while locked.
                let mut last = accept(&listener, "GET /v1/info");
                report.send(Progress::PollWhileLocked).unwrap();
                wait_release.recv_timeout(Duration::from_secs(3)).unwrap();
                flock(&lock, FlockOperation::Unlock).unwrap();
                drop(lock);
                drop(listener);
                fs::remove_file(socket).unwrap();
                last.get_mut().write_all(truncated.as_bytes()).unwrap();
            });
            let stop = std::thread::spawn(move || {
                let result = paths
                    .stop(&paths.client("shutdown-test"))
                    .map_err(|error| error.to_string());
                progress.send(Progress::Finished(result)).unwrap();
            });
            let first = receive.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(
                matches!(first, Progress::PollWhileLocked),
                "stop must continue polling until the daemon lock is released"
            );
            release.send(()).unwrap();
            match receive.recv_timeout(Duration::from_secs(5)).unwrap() {
                Progress::Finished(result) => result.unwrap(),
                Progress::PollWhileLocked => panic!("unexpected duplicate poll barrier"),
            }
            fixture.join().unwrap();
            stop.join().unwrap();
        }
    }

    #[test]
    fn shutdown_polls_through_a_provider_read_error_only() {
        let root = tempfile::tempdir().unwrap();
        let paths = in_dir(root.path());
        let listener = UnixListener::bind(root.path().join("ev.sock")).unwrap();
        listener.set_nonblocking(true).unwrap();
        let fixture = std::thread::spawn(move || {
            let broken =
                r#"{"code":"unavailable","reason":"provider_settings","error":"cannot read"}"#;
            for (request, status, body) in [
                (
                    "GET /v1/info",
                    400,
                    r#"{"code":"invalid","error":"another problem"}"#,
                ),
                ("GET /v1/info", 503, broken),
                ("POST /v1/shutdown", 200, "{}"),
                ("GET /v1/info", 503, broken),
            ] {
                write!(
                    accept(&listener, request).get_mut(),
                    "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let client = paths.client("shutdown-test");
        let error = paths.stop(&client).unwrap_err().to_string();
        assert!(error.contains("another problem"), "{error}");
        paths.stop(&client).unwrap();
        fixture.join().unwrap();
    }

    #[test]
    fn shutdown_whose_server_exits_before_answering_still_stops() {
        let root = tempfile::tempdir().unwrap();
        let paths = in_dir(root.path());
        let socket = root.path().join("ev.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let fixture = std::thread::spawn(move || {
            let info = serde_json::json!({"api": ev_protocol::API}).to_string();
            write!(
                accept(&listener, "GET /v1/info").get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{info}",
                info.len()
            )
            .unwrap();
            // the server is gone before its answer is written.
            let request = accept(&listener, "POST /v1/shutdown");
            drop(listener);
            fs::remove_file(socket).unwrap();
            drop(request);
        });
        paths.stop(&paths.client("shutdown-test")).unwrap();
        fixture.join().unwrap();
    }

    #[test]
    fn a_shutdown_failure_other_than_an_exit_is_reported() {
        let root = tempfile::tempdir().unwrap();
        let paths = in_dir(root.path());
        let socket = root.path().join("ev.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let fixture = std::thread::spawn(move || {
            accept(&listener, "GET /v1/info")
                .get_mut()
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n{\"api\":7}")
                .unwrap();
            accept(&listener, "POST /v1/shutdown")
                .get_mut()
                .write_all(b"garbage\r\n\r\n")
                .unwrap();
            drop(listener);
            fs::remove_file(socket).unwrap();
        });
        let error = paths
            .stop(&paths.client("shutdown-test"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("bad status line"), "{error}");
        fixture.join().unwrap();
    }

    #[test]
    fn preparation_does_not_hold_the_server() {
        let session = |status: &str, error: bool| -> ev_client::SessionInfo {
            let mut value = serde_json::json!({"id":"a","cwd":"/w","status":status,
                "updated":"2026-01-01T00:00:00Z","provisioning":{"ready":false}});
            if error {
                value["provisioning"]["error"] =
                    serde_json::json!({"phase":"composing","message":"no pod"});
            }
            serde_json::from_value(value).unwrap()
        };
        assert!(!busy(&session("provisioning", false)));
        assert!(!busy(&session("provisioning", true)));
        assert!(busy(&session("running", true)));
        assert!(!busy(&session("idle", false)));
    }
}
