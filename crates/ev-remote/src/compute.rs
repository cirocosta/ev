//! Instances that run a session's tools, such as pods. Whatever creates an
//! instance, ev uses it the same way through [`Exec`], which runs a command
//! in it: [`Instance`] places ev's worker, fills the workspace, connects to
//! the worker, and copies the workspace back.
mod process;

pub(crate) use process::run;
pub use process::spawn;

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

#[derive(Debug)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self(error.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Runs commands in one instance, such as `kubectl exec` in a pod's
/// container. Each argument reaches the instance as one argument, unchanged.
pub trait Exec {
    /// A command that runs `argv` in the instance, passing its standard
    /// input through when `stdin` is set. Callers set all three pipes, over
    /// any the command has.
    fn exec(&self, argv: &[&str], stdin: bool) -> Command;
}

/// One instance as ev uses it: its worker in `home`, serving the workspace.
pub struct Instance<'a, E> {
    exec: E,
    /// What progress calls the instance, such as `pod`.
    kind: &'static str,
    home: &'a str,
    workspace: &'a Path,
}

impl<'a, E: Exec> Instance<'a, E> {
    pub fn new(exec: E, kind: &'static str, home: &'a str, workspace: &'a Path) -> Self {
        Self {
            exec,
            kind,
            home,
            workspace,
        }
    }

    fn worker(&self) -> String {
        worker(self.home)
    }

    fn socket(&self) -> String {
        socket(self.home)
    }

    /// Marks a workspace that was filled.
    fn marker(&self) -> String {
        format!("{}/unpacked", self.home)
    }

    /// Place `worker` in the instance unless the same binary is there.
    pub fn place(&self, worker: &Worker, progress: &dyn Fn(&str)) -> Result<()> {
        let arch = String::from_utf8_lossy(&self.run(&["uname", "-m"], None)?)
            .trim()
            .to_owned();
        let binary = worker.binary(&arch)?;
        let path = self.worker();
        // hash the installed worker itself; a marker file could be stale.
        let installed = self
            .run(
                &["sh", "-c", &format!("sha256sum {path} 2>/dev/null || true")],
                None,
            )
            .map(|out| {
                String::from_utf8_lossy(&out)
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_owned()
            })?;
        if installed != binary.sha256 {
            progress(&format!("Placing the ev worker in the {}", self.kind));
            let mut file = std::fs::File::open(&binary.path)?;
            let script =
                format!("cat > {path}.tmp && chmod 755 {path}.tmp && mv {path}.tmp {path}");
            self.run(&["sh", "-c", &script], Some(&mut file))?;
        }
        Ok(())
    }

    /// Whether the workspace was already filled.
    pub fn unpacked(&self) -> Result<bool> {
        let out = self.run(
            &[
                "sh",
                "-c",
                &format!("test -e {} && echo yes || true", self.marker()),
            ],
            None,
        )?;
        Ok(String::from_utf8_lossy(&out).trim() == "yes")
    }

    /// Fill the workspace from a tar stream, once.
    pub fn unpack(&self, archive: &mut dyn Read) -> Result<()> {
        let (worker, marker) = (self.worker(), self.marker());
        self.run(
            &[
                &worker,
                "worker",
                "unpack",
                workspace(self.workspace)?,
                &marker,
            ],
            Some(archive),
        )
        .map(drop)
    }

    /// A connection to the instance's worker: a command relaying its socket.
    pub fn connect(&self) -> io::Result<(Child, ChildStdout, ChildStdin)> {
        let (worker, socket) = (self.worker(), self.socket());
        let mut command = self
            .exec
            .exec(&[&worker, "worker", "connect", &socket], true);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = spawn(&mut command)?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("no output pipe"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("no input pipe"))?;
        Ok((child, stdout, stdin))
    }

    /// Stop the instance's shells and hand its workspace to `consume` as a
    /// tar stream. The call fails if `consume` fails or the pack does not
    /// finish cleanly, so a caller commits what it read only on success.
    pub fn pack(
        &self,
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> Result<()> {
        let socket = self.socket();
        self.stream(&["pack", workspace(self.workspace)?, &socket], consume)
            .map_err(|error| Error(format!("packing the workspace failed: {}", error.0)))
    }

    /// Hand the workspace to `consume` as a tar stream while the instance
    /// keeps running, as between turns.
    pub fn snapshot(
        &self,
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> Result<()> {
        // a worker placed by an older ev has no snapshot command; it fails
        // each time and changes nothing.
        self.stream(&["snapshot", workspace(self.workspace)?], consume)
            .map_err(|error| Error(format!("copying the workspace failed: {}", error.0)))
    }

    /// Run `argv` in the instance and return what it printed.
    fn run(&self, argv: &[&str], input: Option<&mut dyn Read>) -> Result<Vec<u8>> {
        process::run(self.exec.exec(argv, input.is_some()), input)
    }

    /// Run the worker with `args` and hand its output to `consume`; fails
    /// unless both finish cleanly.
    fn stream(
        &self,
        args: &[&str],
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> Result<()> {
        let worker = self.worker();
        let mut command = vec![worker.as_str(), "worker"];
        command.extend(args);
        process::stream(self.exec.exec(&command, false), consume)
    }
}

/// The worker's path in an instance whose worker lives in `home`.
pub(crate) fn worker(home: &str) -> String {
    format!("{home}/ev")
}

/// The socket the worker in `home` serves the tools on.
pub(crate) fn socket(home: &str) -> String {
    format!("{home}/sock")
}

/// The static `ev` placed in instances, per Linux architecture.
#[derive(Debug, Clone, Default)]
pub struct Worker {
    /// An explicit worker for every architecture, as for development.
    pub path: Option<PathBuf>,
    /// The installed worker bundle.
    pub bundle: String,
}

pub struct Binary {
    pub path: PathBuf,
    pub sha256: String,
}

impl Worker {
    /// `EV_POD_WORKER` names a static Linux `ev` to use instead of the
    /// installed worker bundle.
    pub fn installed() -> Self {
        Self {
            path: std::env::var_os("EV_POD_WORKER").map(PathBuf::from),
            bundle: option_env!("EV_WORKER_BUNDLE_ID").unwrap_or("").into(),
        }
    }

    /// Whether a worker is installed at all, before an instance is created.
    pub fn check(&self) -> Result<()> {
        if self.path.is_some() {
            return Ok(());
        }
        ["amd64", "arm64"]
            .iter()
            .find_map(|arch| crate::bundle::open(&self.bundle, "linux", arch).ok())
            .map(drop)
            .ok_or_else(|| {
                Error(
                    "pods need the static workers: run make install INSTALL_WORKERS=1, or set EV_POD_WORKER for the server"
                        .into(),
                )
            })
    }

    fn binary(&self, machine: &str) -> Result<Binary> {
        if let Some(path) = &self.path {
            return Ok(Binary {
                sha256: crate::bundle::hash(path).map_err(|e| Error(e.to_string()))?,
                path: path.clone(),
            });
        }
        let arch = match machine {
            "x86_64" | "amd64" => "amd64",
            "aarch64" | "arm64" => "arm64",
            other => return Err(Error(format!("pods on {other} nodes are unsupported"))),
        };
        let artifact =
            crate::bundle::open(&self.bundle, "linux", arch).map_err(|e| Error(e.to_string()))?;
        Ok(Binary {
            path: artifact.path,
            sha256: artifact.sha256,
        })
    }
}

fn workspace(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| Error("the workspace path is not UTF-8".into()))
}
