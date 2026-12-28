use super::process::{self, Process};
use super::{literal_alias, validate_path};
use crate::Error;
use crate::http::{self, Endpoint};
use nix::unistd::getuid;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::io::Read as _;
use std::os::unix::fs::{
    FileTypeExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tempfile::TempDir;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Worker {
    pub name: String,
    pub host: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub config: String,
    pub socket: String,
}

impl Worker {
    pub fn validate(&self) -> Result<(), Error> {
        if self.name == "local"
            || !(1..=64).contains(&self.name.len())
            || !self.name.as_bytes()[0].is_ascii_lowercase()
                && !self.name.as_bytes()[0].is_ascii_digit()
            || !self
                .name
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))
        {
            return Err(Error(
                "invalid SSH worker name; use lowercase letters, digits, underscores or hyphens"
                    .into(),
            ));
        }
        self.validate_endpoint()
    }

    pub(super) fn validate_endpoint(&self) -> Result<(), Error> {
        if !literal_alias(&self.host) {
            return Err(Error(format!("invalid SSH alias for {}", self.name)));
        }
        if self.socket.contains('\\') {
            return Err(Error(
                "socket: use a path without backslashes (OpenSSH forwarding syntax)".into(),
            ));
        }
        validate_path(&self.socket, false)?;
        validate_path(&self.config, true)
    }
}

pub fn read_workers(path: &Path) -> Result<Vec<Worker>, Error> {
    let file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    if !file.metadata()?.is_file() || file.metadata()?.len() > 4 << 20 {
        return Err(Error(
            "SSH worker settings must be a regular file of at most 4 MiB".into(),
        ));
    }
    let mut bytes = Vec::new();
    file.take((4 << 20) + 1).read_to_end(&mut bytes)?;
    if bytes.len() > 4 << 20 {
        return Err(Error("SSH worker settings exceed 4 MiB".into()));
    }
    let mut root: serde_json::Map<String, Value> = serde_json::from_slice(&bytes)?;
    let Some(workers) = root.remove("ssh_workers") else {
        return Ok(Vec::new());
    };
    let workers: Vec<Worker> = serde_json::from_value(workers)?;
    if workers.len() > 32 {
        return Err(Error("configure at most 32 SSH workers".into()));
    }
    let mut names = std::collections::HashSet::new();
    for worker in &workers {
        worker.validate()?;
        if !names.insert(&worker.name) {
            return Err(Error("duplicate SSH worker name".into()));
        }
    }
    Ok(workers)
}

pub(super) fn master_args(worker: &Worker, control: &Path) -> Vec<String> {
    let mut args = vec![
        "-n".into(),
        "-N".into(),
        "-T".into(),
        "-M".into(),
        "-S".into(),
        control.to_string_lossy().into_owned(),
    ];
    if !worker.config.is_empty() {
        args.extend(["-F".into(), worker.config.clone()]);
    }
    for option in [
        "BatchMode=yes",
        "StrictHostKeyChecking=yes",
        "ExitOnForwardFailure=yes",
        "ConnectTimeout=10",
        "ConnectionAttempts=1",
        "Tunnel=no",
        "ServerAliveInterval=15",
        "ServerAliveCountMax=2",
        "ForwardAgent=no",
        "ForwardX11=no",
        "ControlMaster=yes",
        "ControlPersist=no",
        "ClearAllForwardings=yes",
        "PermitLocalCommand=no",
        "StreamLocalBindMask=0177",
        "StreamLocalBindUnlink=no",
        "ForkAfterAuthentication=no",
        "RemoteCommand=none",
        "RequestTTY=no",
    ] {
        args.extend(["-o".into(), option.into()]);
    }
    args.push(worker.host.clone());
    args
}

pub(super) fn private_socket(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| {
        metadata.file_type().is_socket()
            && metadata.permissions().mode() & 0o777 == 0o600
            && metadata.uid() == getuid().as_raw()
    })
}

/// An isolated OpenSSH master and its private local Unix forwarding socket.
/// Dropping it terminates the master and removes only its temporary directory.
pub struct Tunnel {
    process: Process,
    _directory: Arc<TempDir>,
    socket: PathBuf,
    info: Value,
}

pub(super) enum ConnectError {
    Retry(Error),
    Mismatch(Error),
}

impl<E: Into<Error>> From<E> for ConnectError {
    fn from(error: E) -> Self {
        Self::Retry(error.into())
    }
}

impl ConnectError {
    pub(super) fn into_error(self) -> Error {
        match self {
            Self::Retry(error) | Self::Mismatch(error) => error,
        }
    }
}

impl Tunnel {
    pub fn connect(worker: &Worker, cancel: &AtomicBool, timeout: Duration) -> Result<Self, Error> {
        Self::connect_checked(worker, cancel, timeout).map_err(ConnectError::into_error)
    }

    pub(super) fn connect_checked(
        worker: &Worker,
        cancel: &AtomicBool,
        timeout: Duration,
    ) -> Result<Self, ConnectError> {
        let directory = Arc::new(
            tempfile::Builder::new()
                .prefix("ev-ssh-")
                .tempdir_in("/tmp")?,
        );
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700))?;
        Self::connect_in(worker, directory, cancel, timeout)
    }

    pub(super) fn connect_in(
        worker: &Worker,
        directory: Arc<TempDir>,
        cancel: &AtomicBool,
        timeout: Duration,
    ) -> Result<Self, ConnectError> {
        worker.validate_endpoint()?;
        if cancel.load(Ordering::Acquire) || timeout.is_zero() {
            return Err(Error("SSH tunnel cancelled or timed out".into()).into());
        }
        let control = directory.path().join("c");
        let socket = directory.path().join("s");
        for path in [&control, &socket] {
            match fs::remove_file(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(Error(format!("remove stale SSH socket: {error}")).into()),
            }
        }
        let mut process = Process::spawn(&master_args(worker, &control))?;
        let deadline = Instant::now() + timeout;
        let mut forwarded = false;
        loop {
            if cancel.load(Ordering::Acquire) || Instant::now() >= deadline {
                return Err(Error("SSH tunnel cancelled or timed out".into()).into());
            }
            if !process.running() {
                return Err(
                    Error("SSH exited; verify the alias with ssh outside Ev".into()).into(),
                );
            }
            if !forwarded && private_socket(&control) {
                let args = vec![
                    "-F".into(),
                    "/dev/null".into(),
                    "-S".into(),
                    control.to_string_lossy().into_owned(),
                    "-O".into(),
                    "forward".into(),
                    "-o".into(),
                    "ClearAllForwardings=no".into(),
                    "-o".into(),
                    "ExitOnForwardFailure=yes".into(),
                    "-L".into(),
                    format!("{}:{}", socket.display(), worker.socket),
                    worker.host.clone(),
                ];
                forwarded = process::run(
                    &args,
                    None,
                    cancel,
                    Duration::from_secs(2).min(deadline.saturating_duration_since(Instant::now())),
                )
                .is_ok()
                    || private_socket(&socket);
            }
            if forwarded {
                match probe(&socket) {
                    Ok(info) => {
                        return Ok(Self {
                            process,
                            _directory: directory,
                            socket,
                            info,
                        });
                    }
                    Err(error @ ConnectError::Mismatch(_)) => return Err(error),
                    Err(ConnectError::Retry(_)) => {}
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    pub fn info(&self) -> &Value {
        &self.info
    }

    pub fn running(&mut self) -> bool {
        self.process.running()
    }
}

pub(super) fn probe(path: &Path) -> Result<Value, ConnectError> {
    if !private_socket(path) {
        return Err(Error("SSH forwarded socket is not private".into()).into());
    }
    let (status, bytes) = http::get(
        &Endpoint::Unix(path.into()),
        "/v1/info",
        None,
        1 << 20,
        Duration::from_millis(800),
    )?;
    let info = crate::discovery::read_info(status, &bytes)?;
    if let Some(error) = crate::discovery::api_mismatch(&info) {
        return Err(ConnectError::Mismatch(error));
    }
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_ssh_option_injection_and_forwarding_expansion() {
        let mut worker = Worker {
            name: "worker".into(),
            host: "-oProxyCommand=bad".into(),
            config: String::new(),
            socket: "/tmp/ev.sock".into(),
        };
        assert!(worker.validate().is_err());
        worker.host = "user@server".into();
        assert!(worker.validate().is_ok());
        for socket in [
            "relative",
            "/tmp/a:b",
            "/tmp/%h",
            "/tmp/$HOME",
            "/tmp/a\\b",
            "/tmp/a\nb",
        ] {
            worker.socket = socket.into();
            assert!(worker.validate().is_err(), "{socket:?}");
        }
    }

    #[test]
    fn master_never_changes_trust_or_shares_existing_master() {
        let worker = Worker {
            name: "w".into(),
            host: "host".into(),
            config: String::new(),
            socket: "/s".into(),
        };
        let args = master_args(&worker, Path::new("/tmp/private/c"));
        for option in [
            "StrictHostKeyChecking=yes",
            "BatchMode=yes",
            "ForwardAgent=no",
            "ClearAllForwardings=yes",
            "PermitLocalCommand=no",
            "ControlPersist=no",
        ] {
            assert!(args.iter().any(|arg| arg == option));
        }
        assert_eq!(args.last().unwrap(), "host");
    }
}
