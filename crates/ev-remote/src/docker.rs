//! Pods as containers on a Docker engine, driven through the `docker` CLI so
//! any Docker context works unchanged: a local engine, Colima, Docker
//! Desktop, or a remote engine over SSH.
//!
//! A container runs the session's image with the workspace at the same
//! absolute path as the session's volume on the server and ev's worker in
//! `/ev`, both inside the container, so nothing on the engine's host is
//! mounted. Like a pod's, its command waits for the server to place the
//! worker, then serves the tools. The worker is the container's first
//! process; an init in front of it would end the container when the
//! worker stops every other process before copying the workspace out.
use crate::compute::{self, Error, HOME, Pod, Provider, Result};
use serde_json::Value;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long a started container may take to run its command.
const START: Duration = Duration::from_mins(1);
/// How long pulling an image may take.
const PULL: Duration = Duration::from_mins(30);
/// How long a call that only asks or tells the engine may take, as
/// kubectl's request timeout bounds its calls.
const CONTROL: Duration = Duration::from_mins(1);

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
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
        }
    }

    /// docker on the pod's context.
    fn command(&self, pod: &Pod) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(["--context", &pod.context])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn run(&self, pod: &Pod, args: &[&str]) -> Result<Vec<u8>> {
        let mut command = self.command(pod);
        command.args(args);
        compute::run_within(command, None::<&mut dyn Read>, CONTROL)
    }

    /// Start the container, its variables read from a private file so
    /// their values stay out of the server's process list.
    fn run_container(&self, pod: &Pod) -> Result<()> {
        let mut variables = tempfile::NamedTempFile::new()?;
        for (name, value) in pod
            .environment
            .iter()
            .map(|(name, value)| (name.as_str(), value.clone()))
            .chain([("OMP_NUM_THREADS", threads(pod)?.to_string())])
        {
            // the file holds one variable a line.
            if value.chars().any(char::is_control) {
                return Err(Error(format!(
                    "variable {name} has a line break or control character; containers take plain values"
                )));
            }
            writeln!(variables, "{name}={value}")?;
        }
        variables.flush()?;
        let file = variables
            .path()
            .to_str()
            .ok_or_else(|| Error("the temporary directory is not UTF-8".into()))?;
        let arguments = arguments(pod, file)?;
        let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
        match self.run(pod, &arguments) {
            // another start of the same session created it first; waiting
            // checks whose it is.
            Err(error) if error.0.contains("is already in use") => Ok(()),
            Err(error) => {
                // a container docker made but could not start would hold
                // the name and hide this error from every retry.
                if self.lookup(pod).is_ok_and(|found| found.is_some()) {
                    let _ = self.run(pod, &["rm", "--force", "--volumes", &pod.name]);
                }
                Err(error)
            }
            Ok(_) => Ok(()),
        }
    }

    /// Let the image's user write the workspace and the worker's directory,
    /// as a pod's empty directories allow.
    fn prepare(&self, pod: &Pod) -> Result<()> {
        let workspace = pod
            .workspace
            .to_str()
            .ok_or_else(|| Error("the workspace path is not UTF-8".into()))?;
        let script = "mkdir -p \"$1\" \"$2\" && chmod 1777 \"$1\" \"$2\"";
        self.run(
            pod,
            &[
                "exec", "--user", "0", &pod.name, "sh", "-c", script, "sh", HOME, workspace,
            ],
        )
        .map(drop)
    }

    /// The container's description, refusing one of another session.
    fn lookup(&self, pod: &Pod) -> Result<Option<Value>> {
        let out = match self.run(pod, &["container", "inspect", &pod.name]) {
            Ok(out) => out,
            Err(error) if error.0.contains("No such container") => return Ok(None),
            Err(error) => return Err(error),
        };
        let value: Value = serde_json::from_slice(&out).map_err(|e| Error(e.to_string()))?;
        let value = value
            .as_array()
            .and_then(|containers| containers.first())
            .cloned()
            .ok_or_else(|| Error(format!("docker described no container {}", pod.name)))?;
        if value["Config"]["Labels"]["ev.session"].as_str() != Some(pod.session.as_str()) {
            return Err(Error(format!(
                "container {} exists but belongs to another session; remove it or use another context",
                pod.name
            )));
        }
        Ok(Some(value))
    }

    /// Pull the image unless the engine has it. A pull can print nothing
    /// for minutes while a layer downloads, so it runs under its own
    /// deadline and stops when the start is cancelled.
    fn pull(&self, pod: &Pod, progress: &dyn Fn(&str), cancelled: &dyn Fn() -> bool) -> Result<()> {
        if self
            .run(
                pod,
                &["image", "inspect", "--format", "{{.Id}}", &pod.image],
            )
            .is_ok()
        {
            return Ok(());
        }
        progress(&format!(
            "Pulling {} (the first pull of an image can take minutes)",
            pod.image
        ));
        let mut command = self.command(pod);
        command
            .args(["pull", "--quiet", &pod.image])
            .stdout(Stdio::null());
        let mut child = compute::spawn(&mut command)?;
        let mut stderr = child
            .stderr
            .take()
            .ok_or_else(|| Error("no error pipe".into()))?;
        // read it all, so a talkative pull never blocks; keep the end.
        let errors = std::thread::spawn(move || {
            let mut tail = Vec::new();
            let mut buffer = [0; 8192];
            while let Ok(count) = stderr.read(&mut buffer) {
                if count == 0 {
                    break;
                }
                tail.extend_from_slice(&buffer[..count]);
                if tail.len() > 64 << 10 {
                    tail.drain(..tail.len() - (64 << 10));
                }
            }
            tail
        });
        let deadline = Instant::now() + PULL;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if cancelled() || Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error(if cancelled() {
                    "container start cancelled".into()
                } else {
                    format!("pulling {} took too long", pod.image)
                }));
            }
            std::thread::sleep(Duration::from_millis(250));
        };
        let errors = errors.join().unwrap_or_default();
        if !status.success() {
            let text = String::from_utf8_lossy(&errors);
            let line = text.lines().rev().find(|line| !line.trim().is_empty());
            return Err(Error(format!(
                "pulling {} failed: {}",
                pod.image,
                line.unwrap_or("docker pull failed").trim()
            )));
        }
        Ok(())
    }

    /// Start a stopped container of this session again. One that cannot
    /// start stays stopped, which `uid` reports as gone and a start fails
    /// on with the container's own error.
    fn revive(&self, pod: &Pod) {
        let _ = self.run(pod, &["start", &pod.name]);
    }

    fn wait_running(&self, pod: &Pod, cancelled: &dyn Fn() -> bool) -> Result<String> {
        let deadline = Instant::now() + START;
        loop {
            let value = self
                .lookup(pod)?
                .ok_or_else(|| Error(format!("container {} is gone", pod.name)))?;
            let state = &value["State"];
            if state["Running"] == true && state["Restarting"] != true {
                return value["Id"]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| Error("the container has no ID".into()));
            }
            let failed = state["Status"] == "created"
                && (state["ExitCode"].as_i64().is_some_and(|code| code != 0)
                    || state["Error"]
                        .as_str()
                        .is_some_and(|error| !error.is_empty()));
            if failed || matches!(state["Status"].as_str(), Some("exited" | "dead")) {
                return Err(Error(format!(
                    "container {} stopped (exit code {}): {}",
                    pod.name,
                    state["ExitCode"],
                    state["Error"].as_str().unwrap_or("")
                )));
            }
            if cancelled() {
                return Err(Error("container start cancelled".into()));
            }
            if Instant::now() > deadline {
                return Err(Error(format!(
                    "container {} did not start in time",
                    pod.name
                )));
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}

impl Provider for Docker {
    fn kind(&self) -> &'static str {
        "container"
    }

    /// Whether the context's engine answers, naming the known contexts when
    /// it does not.
    fn check(&self, pod: &Pod) -> Result<()> {
        self.run(pod, &["version", "--format", "{{.Server.Version}}"])
            .map(drop)
            .map_err(|error| {
                let mut command = Command::new(&self.program);
                command.args(["context", "ls", "--format", "{{.Name}}"]);
                let known = compute::run(command, None::<&mut dyn Read>)
                    .map(|names| {
                        String::from_utf8_lossy(&names)
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
                let known = if known.is_empty() {
                    String::new()
                } else {
                    format!("; contexts: {known}")
                };
                Error(format!(
                    "cannot reach docker context {}: {error}{known}",
                    pod.context
                ))
            })
    }

    fn create(
        &self,
        pod: &Pod,
        progress: &dyn Fn(&str),
        cancelled: &dyn Fn() -> bool,
    ) -> Result<String> {
        let found = self.lookup(pod)?;
        let status = found
            .as_ref()
            .and_then(|value| value["State"]["Status"].as_str())
            .unwrap_or("");
        // one that never started holds no work; start over.
        if status == "created" {
            self.run(pod, &["rm", "--force", "--volumes", &pod.name])?;
        }
        if status == "exited" {
            self.revive(pod);
        }
        if found.is_none() || status == "created" {
            progress(&format!(
                "Creating container {} on {}",
                pod.name, pod.context
            ));
            self.pull(pod, progress, cancelled)?;
            progress(&format!("Starting {}", pod.image));
            self.run_container(pod)?;
        }
        let uid = self.wait_running(pod, cancelled)?;
        self.prepare(pod)?;
        Ok(uid)
    }

    /// The container's ID while it runs; `None` when it is gone, has
    /// stopped, or is being removed.
    fn uid(&self, pod: &Pod) -> Result<Option<String>> {
        let Some(value) = self.lookup(pod)? else {
            return Ok(None);
        };
        let state = &value["State"];
        // a paused container still holds the session's work; replacing it
        // would lose what was not copied back.
        if state["Paused"] == true {
            return Err(Error(format!(
                "container {} is paused; unpause it to go on",
                pod.name
            )));
        }
        // a stopped container, as after the engine restarts, keeps its
        // files; starting it again keeps its ID, so the session goes on
        // with its work instead of the last turn's copy.
        if state["Status"] == "exited" {
            self.revive(pod);
            return Ok(self
                .lookup(pod)?
                .filter(|value| value["State"]["Running"] == true)
                .and_then(|value| value["Id"].as_str().map(str::to_owned)));
        }
        if state["Running"] != true || state["Restarting"] == true || state["Status"] == "removing"
        {
            return Ok(None);
        }
        Ok(value["Id"].as_str().map(str::to_owned))
    }

    fn exists(&self, pod: &Pod) -> Result<bool> {
        Ok(self.lookup(pod)?.is_some())
    }

    fn gone(&self, pod: &Pod, wait: Duration) -> Result<bool> {
        let deadline = Instant::now() + wait;
        while self.exists(pod)? {
            if Instant::now() > deadline {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        Ok(true)
    }

    fn delete(&self, pod: &Pod) -> Result<()> {
        if !self.exists(pod)? {
            return Ok(());
        }
        match self.run(pod, &["rm", "--force", "--volumes", &pod.name]) {
            // removal already under way; a caller waits for it with gone.
            Err(error) if error.0.contains("already in progress") => Ok(()),
            other => other.map(drop),
        }
    }

    /// `docker exec` in the container, as its image's user.
    fn exec(&self, pod: &Pod, argv: &[&str], stdin: bool) -> Command {
        let mut command = self.command(pod);
        command.arg("exec");
        if stdin {
            command.arg("--interactive");
        }
        command.arg(&pod.name).args(argv);
        command
    }
}

/// Processes a pod's CPU limit allows, rounded up: what `OMP_NUM_THREADS`
/// tells tools that would otherwise use every processor of the engine.
fn threads(pod: &Pod) -> Result<u64> {
    compute::millicpus(&pod.limits.cpu)
        .map(|millis| millis.div_ceil(1000))
        .ok_or_else(|| Error(format!("cpu {:?} is not a CPU quantity", pod.limits.cpu)))
}

/// The `docker run` arguments of a pod: hardened as a pod is, with its
/// limits, named volumes, and the variables in `variables`, a file.
pub fn arguments(pod: &Pod, variables: &str) -> Result<Vec<String>> {
    let workspace = pod
        .workspace
        .to_str()
        .ok_or_else(|| Error("the workspace path is not UTF-8".into()))?;
    let millis = compute::millicpus(&pod.limits.cpu)
        .ok_or_else(|| Error(format!("cpu {:?} is not a CPU quantity", pod.limits.cpu)))?;
    let memory = compute::quantity(&pod.limits.memory)
        .ok_or_else(|| {
            Error(format!(
                "memory {:?} is not a byte quantity",
                pod.limits.memory
            ))
        })?
        .to_string();
    let mut arguments: Vec<String> = [
        "run",
        "--detach",
        "--pull",
        "never",
        "--restart",
        "no",
        "--name",
        &pod.name,
        "--label",
        &format!("ev.session={}", pod.session),
        "--label",
        "ev.managed-by=ev",
        "--cpus",
        &format!("{}.{:03}", millis / 1000, millis % 1000),
        "--memory",
        &memory,
        // no swap beyond the memory limit, as in a pod.
        "--memory-swap",
        &memory,
        "--security-opt",
        "no-new-privileges",
        "--cap-drop",
        "NET_RAW",
        "--env-file",
        variables,
        "--workdir",
        workspace,
    ]
    .map(str::to_owned)
    .into();
    for (path, volume) in &pod.mounts {
        arguments.extend([
            "--mount".into(),
            format!("type=volume,source={volume},target={path}"),
        ]);
    }
    // the shell replaces the image's entrypoint, as a pod's command does.
    arguments.extend([
        "--entrypoint".into(),
        "sh".into(),
        pod.image.clone(),
        "-c".into(),
        compute::serve(HOME),
        workspace.into(),
    ]);
    Ok(arguments)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compute::{Limits, Worker};
    use std::collections::BTreeMap;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;

    fn pod() -> Pod {
        Pod {
            provider: compute::DOCKER.into(),
            context: "colima".into(),
            namespace: String::new(),
            name: "ev-abc".into(),
            image: "rust:1".into(),
            session: "abc".into(),
            workspace: "/work".into(),
            home: compute::HOME.into(),
            limits: Limits {
                cpu: "1500m".into(),
                memory: "1Gi".into(),
                disk: "20Gi".into(),
            },
            environment: BTreeMap::from([("CARGO_HOME".into(), "/cache".into())]),
            mounts: BTreeMap::from([("/cache".into(), "cargo".into())]),
            spec: serde_json::Map::new(),
        }
    }

    /// A docker that logs each call's arguments, one per line and ending
    /// with `@end`, and answers like an engine without the container or its
    /// image.
    fn logging_docker() -> (tempfile::TempDir, Docker) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().display().to_string();
        let running = serde_json::json!([{"Id": "c1", "Config": {"Labels": {"ev.session": "abc"}},
            "State": {"Status": "running", "Running": true, "Restarting": false}}]);
        std::fs::write(dir.path().join("running"), running.to_string()).unwrap();
        let script = format!(
            r#"#!/bin/sh
d='{root}'
{{ printf '%s\n' "$@"; echo @end; }} >> "$d/log"
case "$*" in
*"container inspect"*)
  if [ -e "$d/state" ]; then cat "$d/state"
  elif [ -e "$d/created" ]; then cat "$d/running"; else
    echo 'Error response from daemon: No such container: ev-abc' >&2; exit 1
  fi ;;
*" start "*) [ -e "$d/startable" ] && rm -f "$d/state" ;;
*"image inspect"*) [ -e "$d/pulled" ] || exit 1 ;;
*" pull "*) echo 'Status: Downloaded newer image'; touch "$d/pulled" ;;
*" run "*)
  for a; do [ "$prev" = --env-file ] && cp "$a" "$d/env"; prev=$a; done
  touch "$d/created"; echo c1 ;;
*"uname -m; sha256sum"*) echo aarch64; [ -e "$d/placed" ] && cat "$d/placed" || echo; echo no ;;
*"cat > /ev/ev.tmp"*) cat > "$d/worker"; echo "$(cat "$d/sha") /ev/ev" > "$d/placed" ;;
*" rm "*) rm -f "$d/created" "$d/state" ;;
esac
exit 0
"#
        );
        let program = dir.path().join("docker");
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        (dir, Docker::new(program))
    }

    fn calls(dir: &Path) -> Vec<String> {
        let log = std::fs::read_to_string(dir.join("log")).unwrap_or_default();
        let calls = log
            .split("@end\n")
            .filter(|call| !call.is_empty())
            .map(|call| call.lines().collect::<Vec<_>>().join(" "))
            .collect();
        let _ = std::fs::remove_file(dir.join("log"));
        calls
    }

    #[test]
    fn run_arguments_harden_the_container_and_convert_quantities() {
        let arguments = arguments(&pod(), "/tmp/vars").unwrap();
        let text = arguments.join(" ");
        for expected in [
            "--restart no",
            "--name ev-abc",
            "--label ev.session=abc",
            "--cpus 1.500",
            "--memory 1073741824 --memory-swap 1073741824",
            "--security-opt no-new-privileges",
            "--cap-drop NET_RAW",
            "--env-file /tmp/vars",
            "--workdir /work",
            "--mount type=volume,source=cargo,target=/cache",
        ] {
            assert!(text.contains(expected), "{expected} in {text}");
        }
        // variables travel in the file, never in the arguments.
        assert!(!text.contains("CARGO_HOME"), "{text}");
        assert_eq!(
            arguments[arguments.len() - 6..],
            [
                "--entrypoint",
                "sh",
                "rust:1",
                "-c",
                "until [ -x /ev/ev ]; do sleep 1; done; exec /ev/ev worker serve --socket /ev/sock \"$0\"",
                "/work",
            ]
        );
        let mut odd = pod();
        odd.limits.cpu = "lots".into();
        assert!(super::arguments(&odd, "/tmp/vars").is_err());
    }

    #[test]
    fn start_pulls_runs_and_places_the_worker_then_delete_removes_it() {
        let (dir, docker) = logging_docker();
        let binary = dir.path().join("ev-linux");
        std::fs::write(&binary, b"the static worker").unwrap();
        std::fs::write(
            dir.path().join("sha"),
            crate::bundle::hash(&binary).unwrap(),
        )
        .unwrap();
        let worker = Worker {
            path: Some(binary),
            bundle: String::new(),
        };
        let pod = pod();
        let lines = std::sync::Mutex::new(Vec::new());
        let progress = |line: &str| lines.lock().unwrap().push(line.to_owned());
        let uid = compute::start(&docker, &worker, &pod, &progress, &|| false)
            .unwrap()
            .uid;
        assert_eq!(uid, "c1");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("env")).unwrap(),
            "CARGO_HOME=/cache\nOMP_NUM_THREADS=2\n"
        );
        let ctx = "--context colima";
        let started = calls(dir.path());
        assert_eq!(started[0], format!("{ctx} container inspect ev-abc"));
        assert_eq!(
            started[1],
            format!("{ctx} image inspect --format {{{{.Id}}}} rust:1")
        );
        assert_eq!(started[2], format!("{ctx} pull --quiet rust:1"));
        assert!(started[3].starts_with(&format!("{ctx} run --detach --pull never --restart no")));
        assert_eq!(started[4], format!("{ctx} container inspect ev-abc"));
        assert_eq!(
            started[5..],
            [
                format!(
                    "{ctx} exec --user 0 ev-abc sh -c mkdir -p \"$1\" \"$2\" && chmod 1777 \"$1\" \"$2\" sh /ev /work"
                ),
                format!(
                    "{ctx} exec ev-abc sh -c uname -m; sha256sum /ev/ev 2>/dev/null || echo; test -e /ev/unpacked && echo yes || echo no"
                ),
                format!(
                    "{ctx} exec --interactive ev-abc sh -c cat > /ev/ev.tmp && chmod 755 /ev/ev.tmp && mv /ev/ev.tmp /ev/ev"
                ),
            ]
        );
        assert_eq!(
            *lines.lock().unwrap(),
            [
                "Creating container ev-abc on colima",
                "Pulling rust:1 (the first pull of an image can take minutes)",
                "Starting rust:1",
                "Placing the ev worker in the container",
            ]
        );
        assert_eq!(docker.uid(&pod).unwrap().as_deref(), Some("c1"));
        // only what delete runs.
        calls(dir.path());
        docker.delete(&pod).unwrap();
        assert_eq!(
            calls(dir.path()),
            [
                format!("{ctx} container inspect ev-abc"),
                format!("{ctx} rm --force --volumes ev-abc"),
            ]
        );
        assert_eq!(docker.uid(&pod).unwrap(), None);
        assert!(!docker.exists(&pod).unwrap());
    }

    #[test]
    fn a_container_of_another_session_is_refused() {
        let (dir, docker) = logging_docker();
        std::fs::write(dir.path().join("created"), b"").unwrap();
        let mut pod = pod();
        pod.session = "other".into();
        let error = docker.exists(&pod).unwrap_err();
        assert!(error.0.contains("belongs to another session"), "{error}");
    }

    fn state(dir: &Path, state: &serde_json::Value) {
        let value = serde_json::json!([{"Id": "c1", "Config": {"Labels": {"ev.session": "abc"}},
            "State": state}]);
        std::fs::write(dir.join("state"), value.to_string()).unwrap();
        std::fs::write(dir.join("created"), b"").unwrap();
    }

    #[test]
    fn a_stopped_container_starts_again_with_its_files_and_id() {
        let (dir, docker) = logging_docker();
        let pod = pod();
        let exited = serde_json::json!({"Status": "exited", "Running": false, "ExitCode": 137});
        state(dir.path(), &exited);
        std::fs::write(dir.path().join("startable"), b"").unwrap();
        assert_eq!(docker.uid(&pod).unwrap().as_deref(), Some("c1"));
        assert!(calls(dir.path()).contains(&"--context colima start ev-abc".to_owned()));

        // one that cannot start is gone for tools but still holds its name.
        std::fs::remove_file(dir.path().join("startable")).unwrap();
        state(dir.path(), &exited);
        assert_eq!(docker.uid(&pod).unwrap(), None);
        assert!(docker.exists(&pod).unwrap());
        let error = docker.create(&pod, &|_| {}, &|| false).unwrap_err();
        assert!(error.0.contains("stopped (exit code 137)"), "{error}");
    }

    #[test]
    fn a_container_that_never_started_is_made_again() {
        let (dir, docker) = logging_docker();
        let pod = pod();
        state(
            dir.path(),
            &serde_json::json!({"Status": "created", "Running": false, "ExitCode": 127,
                "Error": "exec: \"sh\": executable file not found"}),
        );
        std::fs::write(dir.path().join("pulled"), b"").unwrap();
        assert_eq!(docker.create(&pod, &|_| {}, &|| false).unwrap(), "c1");
        let calls = calls(dir.path());
        assert_eq!(calls[1], "--context colima rm --force --volumes ev-abc");
        assert!(calls.iter().any(|call| call.contains(" run --detach ")));
    }
}
