//! `ev pod`: a shell in a pod session's pod, container, or machine.
use std::ffi::OsStr;
use std::process::{Command, Output, Stdio};

use ev_client::SessionInfo;

use crate::{Error, Result, args::Args};

pub fn arguments(input: &[String]) -> Result<Args> {
    let args = Args::plain(input, &["remote"], &[])?;
    if args.words.len() != 1 || args.words[0].is_empty() {
        return Err(Error::Usage("pod requires one session ID".into()));
    }
    Ok(args)
}

/// A failed exec ends sh, so pick the shell before exec.
const LOGIN: &str =
    "cd \"$1\" && if command -v bash >/dev/null; then exec bash -l; else exec sh; fi";

pub fn open(session: &SessionInfo, remote: bool) -> Result<()> {
    let provider = session.pod.as_ref().map(|pod| pod.provider.as_str());
    if provider == Some(ev_protocol::MICROVM_PROVIDER) {
        return Err(Error::Usage(
            "ev pod login is not supported for MicroVM pools".into(),
        ));
    }
    if provider == Some(ev_remote::compute::DOCKER) {
        let docker = std::env::var_os("EV_DOCKER").unwrap_or_else(|| "docker".into());
        return container(session, remote, &docker);
    }
    if provider == Some(ev_remote::compute::SSH) {
        let ssh = std::env::var_os("EV_SSH").unwrap_or_else(|| "ssh".into());
        return machine(session, remote, &ssh);
    }
    let kubectl = std::env::var_os("EV_KUBECTL").unwrap_or_else(|| "kubectl".into());
    shell(session, remote, &kubectl)
}

fn shell(session: &SessionInfo, remote: bool, kubectl: &OsStr) -> Result<()> {
    let pod = pod(session)?;
    if remote {
        let contexts =
            output(Command::new(kubectl).args(["config", "get-contexts", "-o", "name"]))?;
        if !contexts.status.success()
            || !String::from_utf8_lossy(&contexts.stdout)
                .lines()
                .any(|context| context == pod.context)
        {
            return Err(Error::Message(format!(
                "pod context {:?} belongs to the remote server; local kubeconfig must contain that context (kubectl config get-contexts -o name)",
                pod.context
            )));
        }
    }
    // an idle session's pod is deleted until its next tool call.
    let found = output(
        Command::new(kubectl)
            .args(["--context", &pod.context, "--namespace", &pod.namespace])
            .args([
                "get",
                "pod",
                &pod.name,
                "--ignore-not-found",
                "--output",
                "name",
            ]),
    )?;
    if found.status.success() && found.stdout.iter().all(u8::is_ascii_whitespace) {
        return Err(Error::Message(format!(
            "session {} has no pod now; its next tool call starts one",
            session.id
        )));
    }
    let status = ev_remote::pod::spawn(Command::new(kubectl).args([
        "--context",
        &pod.context,
        "--namespace",
        &pod.namespace,
        "exec",
        "-it",
        &pod.name,
        "--container",
        "work",
        "--",
        "sh",
        "-c",
        LOGIN,
        "sh",
        pod.workspace(&session.cwd),
    ]))?
    .wait()?;
    exited(status)
}

/// A shell in a container session's container, on this machine's engine.
fn container(session: &SessionInfo, remote: bool, docker: &OsStr) -> Result<()> {
    let pod = pod(session)?;
    // any machine has some engine under that context name; only the
    // server's is the session's.
    if remote {
        return Err(Error::Message(format!(
            "session {}'s container runs on the remote server's Docker engine; run ev pod on that machine",
            session.id
        )));
    }
    let filter = format!("name=^/{}$", pod.name);
    let found = output(Command::new(docker).args([
        "--context",
        &pod.context,
        "container",
        "ls",
        "--all",
        "--quiet",
        "--filter",
        &filter,
    ]))?;
    if found.status.success() && found.stdout.iter().all(u8::is_ascii_whitespace) {
        return Err(Error::Message(format!(
            "session {} has no container now; its next tool call starts one",
            session.id
        )));
    }
    let status = ev_remote::pod::spawn(Command::new(docker).args([
        "--context",
        &pod.context,
        "exec",
        "-it",
        &pod.name,
        "sh",
        "-c",
        LOGIN,
        "sh",
        pod.workspace(&session.cwd),
    ]))?
    .wait()?;
    exited(status)
}

/// What `ev pod` passes ssh for a machine session's shell.
const SSH_OPTIONS: &[&str] = &[
    "ForwardAgent=no",
    "ForwardX11=no",
    "ClearAllForwardings=yes",
    "PermitLocalCommand=no",
    "RemoteCommand=none",
    "ControlMaster=no",
    "ControlPath=none",
];

/// A login shell in an SSH session's workspace, through this machine's ssh
/// and its configuration.
fn machine(session: &SessionInfo, remote: bool, ssh: &OsStr) -> Result<()> {
    let pod = pod(session)?;
    // the alias is the server's; here it may name another host or none.
    if remote {
        return Err(Error::Message(format!(
            "session {}'s machine is reached through the remote server's SSH configuration; run ev pod on that machine",
            session.id
        )));
    }
    if !ev_remote::ssh::valid_alias(&pod.context) {
        return Err(Error::Message(format!(
            "session {} names no SSH host ev can use: {:?}",
            session.id, pod.context
        )));
    }
    // ssh hands the remote shell one command line; quote the path in it.
    let workspace = ev_remote::ssh::shell_quote(pod.workspace(&session.cwd));
    let command = format!(
        "if [ -d {workspace} ]; then cd {workspace} && exec \"${{SHELL:-sh}}\" -l; fi; echo 'ev: the session has no directory on this machine now; its next tool call makes one' >&2; exit 1"
    );
    // a terminal and the person's own prompts, but nothing forwarded to
    // the machine, and no master shared with other connections.
    let mut ssh = Command::new(ssh);
    for option in SSH_OPTIONS {
        ssh.args(["-o", option]);
    }
    let status = ev_remote::pod::spawn(ssh.args(["-t", "--", &pod.context, &command]))?.wait()?;
    exited(status)
}

fn pod(session: &SessionInfo) -> Result<&ev_protocol::SessionPod> {
    if session.status == "closed" {
        return Err(Error::Message(format!("session {} is closed", session.id)));
    }
    session
        .pod
        .as_ref()
        .ok_or_else(|| Error::Message(format!("session {} has no pod", session.id)))
}

/// A helper's failure becomes this process's exit status.
pub(crate) fn exited(status: std::process::ExitStatus) -> Result<()> {
    if status.success() {
        Ok(())
    } else {
        Err(Error::Child(status.code().unwrap_or(1)))
    }
}

/// The program's output; the spawn retries while its file is busy, as when
/// kubectl is being replaced.
fn output(command: &mut Command) -> std::io::Result<Output> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    ev_remote::pod::spawn(command)?.wait_with_output()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn session() -> SessionInfo {
        serde_json::from_value(serde_json::json!({
            "id": "test", "cwd": "/work/a b; $HOME", "status": "idle",
            "updated": "2026-01-01T00:00:00Z",
            "pod": {"context": "cluster", "namespace": "agents", "name": "ev-test"}
        }))
        .unwrap()
    }

    fn script(body: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kubectl");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        (dir, path)
    }

    #[test]
    fn accepts_only_one_id_and_remote() {
        for input in [
            vec![],
            vec!["a", "b"],
            vec!["--remote"],
            vec!["--cwd", "/tmp", "a"],
        ] {
            assert!(arguments(&input.into_iter().map(str::to_owned).collect::<Vec<_>>()).is_err());
        }
        for input in [vec!["--remote", "box", "abc"], vec!["abc", "--remote=box"]] {
            let args =
                arguments(&input.into_iter().map(str::to_owned).collect::<Vec<_>>()).unwrap();
            assert_eq!(args.words, ["abc"]);
            assert_eq!(args.get("remote"), "box");
        }
    }

    #[test]
    fn refuses_closed_and_non_pod_sessions_before_kubectl() {
        let (_dir, kubectl) = script("exit 9");
        let mut closed = session();
        closed.status = "closed".into();
        assert!(
            shell(&closed, false, kubectl.as_os_str())
                .unwrap_err()
                .to_string()
                .contains("closed")
        );
        let mut plain = session();
        plain.pod = None;
        assert!(
            shell(&plain, false, kubectl.as_os_str())
                .unwrap_err()
                .to_string()
                .contains("no pod")
        );
    }

    #[test]
    fn remote_sessions_need_the_context_and_the_shell_keeps_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("args");
        let (_scripts, kubectl) = script(&format!(
            "case \"$*\" in\n*get-contexts*) echo other ;;\n*' get pod '*) echo pod/ev-test ;;\n*) printf '%s\\n' \"$@\" > '{}'; exit 37 ;;\nesac",
            log.display()
        ));
        let refused = shell(&session(), true, kubectl.as_os_str()).unwrap_err();
        assert!(
            refused.to_string().contains("local kubeconfig"),
            "{refused}"
        );
        assert!(!log.exists());
        assert!(matches!(
            shell(&session(), false, kubectl.as_os_str()),
            Err(Error::Child(37))
        ));
        let arguments = fs::read_to_string(&log).unwrap();
        assert!(arguments.ends_with("sh\n/work/a b; $HOME\n"), "{arguments}");
        assert!(
            arguments.contains("exec\n-it\nev-test\n--container\nwork\n"),
            "{arguments}"
        );
    }

    #[test]
    fn container_sessions_open_a_shell_through_docker_on_this_machine_only() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("args");
        let (_scripts, docker) = script(&format!(
            "case \"$*\" in\n*' ls '*) echo c1 ;;\n*) printf '%s\\n' \"$@\" > '{}'; exit 37 ;;\nesac",
            log.display()
        ));
        let mut session = session();
        if let Some(pod) = session.pod.as_mut() {
            pod.provider = "docker".into();
            pod.context = "colima".into();
        }
        let refused = container(&session, true, docker.as_os_str()).unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("remote server's Docker engine"),
            "{refused}"
        );
        assert!(matches!(
            container(&session, false, docker.as_os_str()),
            Err(Error::Child(37))
        ));
        let arguments = fs::read_to_string(&log).unwrap();
        assert!(
            arguments.starts_with("--context\ncolima\nexec\n-it\nev-test\nsh\n-c\n"),
            "{arguments}"
        );
        assert!(arguments.ends_with("sh\n/work/a b; $HOME\n"), "{arguments}");
        let (_scripts, empty) = script("exit 0");
        let error = container(&session, false, empty.as_os_str()).unwrap_err();
        assert!(
            error.to_string().contains("has no container now"),
            "{error}"
        );
    }

    #[test]
    fn machine_sessions_open_a_login_shell_in_their_workspace_over_ssh() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().display().to_string();
        // the workspace path survives the remote shell's parsing.
        let workspace = dir.path().join("a b'c $HOME");
        fs::create_dir(&workspace).unwrap();
        let (_scripts, login) = script(&format!("pwd -P > '{root}/pwd'; exit 37"));
        let (_ssh_dir, ssh) = script(&format!(
            "printf '%s\\n' \"$@\" > '{root}/args'\nwhile [ \"$1\" != -- ]; do shift; done\nshift 2\nSHELL='{}' exec sh -c \"$*\"",
            login.display()
        ));
        let mut session = session();
        if let Some(pod) = session.pod.as_mut() {
            pod.provider = "ssh".into();
            pod.context = "dev@box".into();
            pod.namespace.clear();
            pod.workspace = workspace.display().to_string();
        }
        let refused = machine(&session, true, ssh.as_os_str()).unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("remote server's SSH configuration"),
            "{refused}"
        );
        assert!(matches!(
            machine(&session, false, ssh.as_os_str()),
            Err(Error::Child(37))
        ));
        assert_eq!(
            fs::read_to_string(dir.path().join("pwd"))
                .unwrap()
                .trim_end(),
            fs::canonicalize(&workspace).unwrap().display().to_string()
        );
        let arguments = fs::read_to_string(dir.path().join("args")).unwrap();
        let options = SSH_OPTIONS
            .iter()
            .flat_map(|option| ["-o\n", option, "\n"])
            .collect::<String>();
        assert!(
            arguments.starts_with(&format!("{options}-t\n--\ndev@box\nif [ -d ")),
            "{arguments}"
        );
        assert!(options.contains("ForwardAgent=no") && options.contains("ControlPath=none"));

        // an idle session's directory is gone until its next tool call.
        fs::remove_dir(&workspace).unwrap();
        assert!(matches!(
            machine(&session, false, ssh.as_os_str()),
            Err(Error::Child(1))
        ));
        if let Some(pod) = session.pod.as_mut() {
            pod.context = "-oProxyCommand=x".into();
        }
        assert!(machine(&session, false, ssh.as_os_str()).is_err());
    }

    #[test]
    fn an_idle_session_without_a_pod_says_so() {
        // `get` finds nothing; an exec would fail loudly.
        let (_dir, kubectl) = script("case \"$*\" in *exec*) exit 9 ;; esac");
        let error = shell(&session(), false, kubectl.as_os_str()).unwrap_err();
        assert!(error.to_string().contains("has no pod now"), "{error}");
    }
}
