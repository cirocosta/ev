//! Containers that run a session's tools, driven through the `docker` CLI so
//! any Docker context of the server works unchanged.
//!
//! A session's container runs the image the session chose with an anonymous
//! volume mounted at the same absolute path as the session's volume on the
//! server, and a tmpfs at `/ev`, where the server places a static `ev` that
//! serves the tools on a Unix socket. The container's command waits for that
//! binary, so any image with a shell works and nothing is published. Docker
//! restarts the container after a daemon restart; the tmpfs comes back empty,
//! so a restarted container never runs a stale or guest-written worker.
use crate::Error;
use crate::exec::{Bounds, STREAM};
use crate::worker::{SOCKET, Worker, workspace_arg};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{self, Read};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

pub type Result<T> = std::result::Result<T, Error>;

/// A session's container, as its journal records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    pub context: String,
    pub name: String,
    pub image: String,
    pub session: String,
    /// The session volume's handle; with the session, it tells this server's
    /// containers from another's on a shared daemon.
    pub volume: String,
    /// The workspace path, the same inside the container as on the server.
    pub workspace: PathBuf,
    /// Variables the container's processes start with, such as a Git
    /// identity; the image's own environment stays.
    pub environment: BTreeMap<String, String>,
    pub memory: String,
}

/// What became of a recorded container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Missing,
    Running,
    /// Not running, with Docker's reason.
    Stopped(String),
}

/// How long a plain docker command may take; the daemon answers in seconds.
const QUICK: Duration = Duration::from_secs(60);
/// How long pulling an image may take.
const PULL: Duration = Duration::from_mins(10);
/// The most processes a container may run.
const PIDS: &str = "4096";
const SERVE: &str =
    "until [ -x /ev/ev ]; do sleep 1; done; exec /ev/ev worker serve --socket /ev/sock \"$0\"";

/// The `docker` that drives containers; `EV_DOCKER` selects another program.
#[derive(Debug, Clone)]
pub struct Docker {
    program: PathBuf,
}

impl Default for Docker {
    fn default() -> Self {
        Self {
            program: std::env::var_os("EV_DOCKER").map_or_else(|| "docker".into(), PathBuf::from),
        }
    }
}

impl Docker {
    fn command(&self, container: &Container) -> Command {
        let mut command = Command::new(&self.program);
        command.arg(format!("--context={}", container.context));
        command
    }

    fn run(&self, container: &Container, args: &[&str]) -> Result<Vec<u8>> {
        self.run_with(container, args, None, &Bounds::within(QUICK))
    }

    fn run_with(
        &self,
        container: &Container,
        args: &[&str],
        input: Option<&mut dyn Read>,
        bounds: &Bounds<'_>,
    ) -> Result<Vec<u8>> {
        let mut command = self.command(container);
        command.args(args);
        crate::exec::run(command, input, bounds)
    }

    fn exec(&self, container: &Container, id: &str, command: &[&str]) -> Result<String> {
        let mut args = vec!["exec", id];
        args.extend(command);
        let out = self.run(container, &args)?;
        Ok(String::from_utf8_lossy(&out).trim().to_owned())
    }

    /// Whether `worker` is installed and the context's daemon answers and
    /// runs Linux containers, before a session records anything.
    pub fn check(&self, container: &Container, worker: &Worker) -> Result<()> {
        worker.check()?;
        let out = self
            .run(container, &["version", "--format", "{{.Server.Os}}"])
            .map_err(|error| {
                Error(format!(
                    "cannot reach docker context {}: {error}",
                    container.context
                ))
            })?;
        match String::from_utf8_lossy(&out).trim() {
            "linux" => Ok(()),
            other => Err(Error(format!(
                "docker context {} runs {other} containers; ev needs Linux",
                container.context
            ))),
        }
    }

    /// Create and start a fresh container, fill nothing yet, and place the
    /// worker; returns the container's ID. Before the session is ready
    /// nothing in a container is its work, so a leftover from an earlier
    /// attempt is removed first.
    pub fn start(
        &self,
        container: &Container,
        worker: &Worker,
        progress: &dyn Fn(&str),
        cancelled: &dyn Fn() -> bool,
    ) -> Result<String> {
        worker.check()?;
        self.remove(container)?;
        self.pull(container, progress, cancelled)?;
        progress(&format!(
            "Creating container {} on {}",
            container.name, container.context
        ));
        let args = create_args(container);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let id = String::from_utf8_lossy(&self.run(container, &args)?)
            .trim()
            .to_owned();
        if id.len() != 64 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(Error(format!("docker create answered {id:?}")));
        }
        self.run(container, &["start", &id])?;
        self.wait_running(container, &id, cancelled)?;
        // a fresh volume's mount point belongs to root; the image's user,
        // whoever it is, owns the workspace, as Git expects of a repository.
        let user = self.exec(container, &id, &["id", "-u"])?;
        let group = self.exec(container, &id, &["id", "-g"])?;
        let workspace = workspace_arg(&container.workspace)?;
        self.run(
            container,
            &[
                "exec",
                "--user",
                "0",
                &id,
                "chown",
                &format!("{user}:{group}"),
                workspace,
            ],
        )?;
        progress("Placing the ev worker in the container");
        self.place(container, &id, worker)?;
        Ok(id)
    }

    /// Pull the session's image unless the daemon has it.
    pub fn pull(
        &self,
        container: &Container,
        progress: &dyn Fn(&str),
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        let image = container.image.as_str();
        if self
            .run(
                container,
                &["image", "inspect", "--format", "{{.Id}}", "--", image],
            )
            .is_err()
        {
            progress(&format!(
                "Pulling {image} (the first pull can take minutes)"
            ));
            // a pull prints nothing while a layer downloads; only its own
            // limit and the caller bound it.
            self.run_with(
                container,
                &["pull", "--quiet", "--", image],
                None,
                &Bounds {
                    limit: PULL,
                    idle: false,
                    cancelled,
                },
            )
            .map_err(|error| Error(format!("cannot pull {image}: {error}")))?;
        }
        Ok(())
    }

    /// Wait for a just-started container to run; one that exits or
    /// restarts before the session is ready will not start by waiting.
    fn wait_running(
        &self,
        container: &Container,
        id: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        let deadline = Instant::now() + QUICK;
        loop {
            let state = self.inspect(container, id)?;
            if state["Running"] == true && state["Restarting"] != true {
                if state["RestartCount"].as_u64().unwrap_or(0) > 0 {
                    return Err(Error(format!(
                        "container {} restarted while starting: {}",
                        container.name,
                        reason(&state)
                    )));
                }
                return Ok(());
            }
            if matches!(state["Status"].as_str(), Some("exited" | "dead"))
                || state["Restarting"] == true
            {
                return Err(Error(format!(
                    "container {} cannot start: {}",
                    container.name,
                    reason(&state)
                )));
            }
            if cancelled() {
                return Err(Error("container start cancelled".into()));
            }
            if Instant::now() > deadline {
                return Err(Error(format!(
                    "container {} did not start in time",
                    container.name
                )));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// The container's state, with the restart count Docker keeps beside it.
    fn inspect(&self, container: &Container, id: &str) -> Result<Value> {
        let out = self.run(
            container,
            &["container", "inspect", "--format", "{{json .}}", id],
        )?;
        let mut details: Value = serde_json::from_slice(&out).map_err(|e| Error(e.to_string()))?;
        let mut state = details["State"].take();
        state["RestartCount"] = details["RestartCount"].take();
        Ok(state)
    }

    /// Copy the worker for the container's architecture into `/ev`.
    fn place(&self, container: &Container, id: &str, worker: &Worker) -> Result<()> {
        let arch = self.exec(container, id, &["uname", "-m"])?;
        let binary = worker.binary(&arch)?;
        let mut file = std::fs::File::open(&binary.path)?;
        let script = "cat > /ev/ev.tmp && chmod 755 /ev/ev.tmp && mv /ev/ev.tmp /ev/ev";
        self.run_with(
            container,
            &["exec", "--interactive", id, "sh", "-c", script],
            Some(&mut file),
            &Bounds::within(QUICK),
        )
        .map(drop)
    }

    /// Place the worker again when a restart emptied `/ev`.
    pub fn ensure_worker(&self, container: &Container, id: &str, worker: &Worker) -> Result<()> {
        let installed = self.exec(
            container,
            id,
            &["sh", "-c", "test -x /ev/ev && echo yes || true"],
        )?;
        if installed == "yes" {
            return Ok(());
        }
        self.place(container, id, worker)
    }

    /// Fill the fresh workspace from a tar stream; the worker refuses a
    /// directory that already holds files.
    pub fn unpack(&self, container: &Container, id: &str, archive: &mut dyn Read) -> Result<()> {
        let workspace = workspace_arg(&container.workspace)?;
        self.run_with(
            container,
            &[
                "exec",
                "--interactive",
                id,
                "/ev/ev",
                "worker",
                "unpack",
                "--fresh",
                workspace,
            ],
            Some(archive),
            &Bounds::within(STREAM),
        )
        .map(drop)
    }

    /// A connection to the container's worker: a `docker exec` relaying its
    /// socket.
    pub fn connect(
        &self,
        container: &Container,
        id: &str,
    ) -> io::Result<(Child, ChildStdout, ChildStdin)> {
        let mut command = self.command(container);
        command
            .args([
                "exec",
                "--interactive",
                id,
                "/ev/ev",
                "worker",
                "connect",
                SOCKET,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = crate::exec::spawn(&mut command)?;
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

    /// Stop the worker's shells and everything else, and hand the workspace
    /// to `consume` as a tar stream; fails unless both finish cleanly.
    pub fn pack(
        &self,
        container: &Container,
        id: &str,
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> Result<()> {
        let workspace = workspace_arg(&container.workspace)?;
        let mut command = self.command(container);
        command.args(["exec", id, "/ev/ev", "worker", "pack", workspace, SOCKET]);
        crate::exec::stream(command, consume)
            .map_err(|error| Error(format!("packing the workspace failed: {}", error.0)))
    }

    /// Hand the workspace to `consume` as a tar stream while the container
    /// keeps running, as between turns.
    pub fn snapshot(
        &self,
        container: &Container,
        id: &str,
        consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> Result<()> {
        let workspace = workspace_arg(&container.workspace)?;
        let mut command = self.command(container);
        command.args(["exec", id, "/ev/ev", "worker", "snapshot", workspace]);
        crate::exec::stream(command, consume)
            .map_err(|error| Error(format!("copying the workspace failed: {}", error.0)))
    }

    /// What became of the container recorded as `id`.
    pub fn state(&self, container: &Container, id: &str) -> Result<State> {
        let out = self.run(
            container,
            &[
                "ps",
                "--all",
                "--no-trunc",
                "--filter",
                &format!("id={id}"),
                "--format",
                "{{.ID}} {{.State}}",
            ],
        )?;
        let text = String::from_utf8_lossy(&out);
        let Some((_, status)) = text
            .lines()
            .filter_map(|line| line.split_once(' '))
            .find(|(found, _)| *found == id)
        else {
            return Ok(State::Missing);
        };
        if status.trim() == "running" {
            return Ok(State::Running);
        }
        match self.inspect(container, id) {
            Ok(state) => Ok(State::Stopped(reason(&state))),
            // removed since it was listed.
            Err(error) if error.0.contains("No such") => Ok(State::Missing),
            Err(error) => Err(error),
        }
    }

    /// Make the container recorded as `id` run again: start it when it
    /// stopped, or unpause it.
    pub fn resume(&self, container: &Container, id: &str) -> Result<()> {
        let running = |state: &Value| {
            state["Running"] == true && state["Restarting"] != true && state["Paused"] != true
        };
        let state = self.inspect(container, id)?;
        if state["Paused"] == true {
            self.run(container, &["unpause", id])?;
        } else if !running(&state) {
            self.run(container, &["start", id])?;
        }
        let deadline = Instant::now() + QUICK;
        loop {
            let state = self.inspect(container, id)?;
            if running(&state) {
                return Ok(());
            }
            if Instant::now() > deadline || state["Status"] == "exited" {
                return Err(Error(format!(
                    "container {} does not stay running: {}",
                    container.name,
                    reason(&state)
                )));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// The IDs of every container of this session's volume, running or not.
    pub fn labeled(&self, container: &Container) -> Result<Vec<String>> {
        let out = self.run(
            container,
            &[
                "ps",
                "--all",
                "--quiet",
                "--no-trunc",
                "--filter",
                &format!("label=ev.session={}", container.session),
                "--filter",
                &format!("label=ev.volume={}", container.volume),
            ],
        )?;
        Ok(String::from_utf8_lossy(&out)
            .split_whitespace()
            .map(str::to_owned)
            .collect())
    }

    /// Remove every container of this session's volume with its volumes,
    /// recorded or not, as one a crash left before it was recorded.
    pub fn remove(&self, container: &Container) -> Result<()> {
        let ids = self.labeled(container)?;
        if ids.is_empty() {
            return Ok(());
        }
        let mut args = vec!["rm", "--force", "--volumes"];
        args.extend(ids.iter().map(String::as_str));
        match self.run(container, &args) {
            Err(error) if error.0.contains("No such container") => Ok(()),
            other => other.map(drop),
        }
    }
}

/// The `docker create` arguments of a session's container: labeled, with
/// no extra privileges, bounded memory and processes, and the worker as
/// PID 1, which nothing inside can kill.
fn create_args(container: &Container) -> Vec<String> {
    let workspace = container.workspace.to_string_lossy();
    let mut args: Vec<String> = [
        "create",
        "--name",
        &container.name,
        "--label",
        &format!("ev.session={}", container.session),
        "--label",
        &format!("ev.volume={}", container.volume),
        "--restart",
        "unless-stopped",
        // PID 1 ignores SIGTERM and nothing needs a graceful stop, since the
        // files are on the volume; stops and restarts take a second.
        "--stop-timeout",
        "1",
        "--memory",
        &container.memory,
        "--memory-swap",
        &container.memory,
        "--pids-limit",
        PIDS,
        "--cap-drop",
        "NET_RAW",
        "--security-opt",
        "no-new-privileges",
        "--mount",
        &format!(
            "type=volume,dst={workspace},volume-label=ev.session={},volume-label=ev.volume={}",
            container.session, container.volume
        ),
        "--tmpfs",
        "/ev:rw,exec,mode=1777,size=128m",
        "--workdir",
        &workspace,
        "--entrypoint",
        "sh",
        "--",
        &container.image,
        "-c",
        SERVE,
    ]
    .iter()
    .map(|arg| (*arg).to_owned())
    .collect();
    args.push(workspace.into_owned());
    // variables go before the image, which ends the options.
    let image = args
        .iter()
        .position(|arg| arg == "--")
        .expect("the arguments name the image");
    let variables = container
        .environment
        .iter()
        .flat_map(|(key, value)| ["--env".to_owned(), format!("{key}={value}")]);
    args.splice(image..image, variables);
    args
}

/// Docker's account of why a container is not running.
fn reason(state: &Value) -> String {
    let status = state["Status"].as_str().unwrap_or("unknown");
    let mut reason = status.to_owned();
    if let Some(code) = state["ExitCode"].as_i64().filter(|code| *code != 0) {
        let _ = write!(reason, ", exit code {code}");
    }
    if state["OOMKilled"] == true {
        reason.push_str(", killed for exceeding its memory limit");
    }
    if let Some(error) = state["Error"].as_str().filter(|e| !e.is_empty()) {
        let _ = write!(reason, ": {error}");
    }
    if let Some(restarts) = state["RestartCount"].as_u64().filter(|n| *n > 0) {
        let _ = write!(reason, " (restarted {restarts} times)");
    }
    reason
}

#[cfg(test)]
mod tests {
    use super::*;

    fn container() -> Container {
        Container {
            context: "default".into(),
            name: "ev-abc".into(),
            image: "buildpack-deps:stable".into(),
            session: "abc".into(),
            volume: "def".into(),
            workspace: "/state/volumes/live/def/data".into(),
            environment: BTreeMap::from([("GIT_AUTHOR_NAME".into(), "A U Thor".into())]),
            memory: "4g".into(),
        }
    }

    #[test]
    fn containers_are_hardened_labeled_and_mount_the_workspace_at_its_server_path() {
        let args = create_args(&container());
        let pairs: Vec<(&str, &str)> = args
            .windows(2)
            .map(|pair| (pair[0].as_str(), pair[1].as_str()))
            .collect();
        for expected in [
            ("--label", "ev.session=abc"),
            ("--label", "ev.volume=def"),
            ("--restart", "unless-stopped"),
            ("--stop-timeout", "1"),
            ("--memory-swap", "4g"),
            ("--cap-drop", "NET_RAW"),
            ("--security-opt", "no-new-privileges"),
            ("--workdir", "/state/volumes/live/def/data"),
            ("--env", "GIT_AUTHOR_NAME=A U Thor"),
            ("--", "buildpack-deps:stable"),
        ] {
            assert!(pairs.contains(&expected), "{expected:?} in {args:?}");
        }
        assert!(args.iter().any(|arg| arg
            == "type=volume,dst=/state/volumes/live/def/data,volume-label=ev.session=abc,volume-label=ev.volume=def"));
        // the worker is PID 1 through exec; an init would let the guest kill it.
        assert!(!args.iter().any(|arg| arg == "--init"));
        assert_eq!(args.last().unwrap(), "/state/volumes/live/def/data");
    }

    #[test]
    fn reasons_say_why_a_container_stopped() {
        let state = serde_json::json!({"Status":"exited","ExitCode":137,"OOMKilled":true,"Error":"","RestartCount":2});
        assert_eq!(
            reason(&state),
            "exited, exit code 137, killed for exceeding its memory limit (restarted 2 times)"
        );
    }
}
