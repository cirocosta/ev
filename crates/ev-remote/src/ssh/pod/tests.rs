use super::*;
use crate::compute::{Limits, Worker};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

/// A machine emulated in a temporary directory: an ssh that logs each
/// call's arguments, one per line and ending with `@end`, then runs the
/// command line the remote shell would get with `sh` in `home`, as sshd
/// does, so quoting and the scripts run for real. Its uname says Linux.
struct Machine {
    root: tempfile::TempDir,
    ssh: Ssh,
}

impl Machine {
    fn new() -> Self {
        // short paths keep the worker's socket within its limit.
        let root = tempfile::Builder::new()
            .prefix("evssh")
            .tempdir_in("/tmp")
            .unwrap();
        let dir = root.path();
        let d = dir.display().to_string();
        std::fs::create_dir_all(dir.join("home")).unwrap();
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        let ssh = format!(
            r#"#!/bin/sh
d='{d}'
{{ printf '%s\n' "$@"; echo @end; }} >> "$d/log"
while [ $# -gt 0 ] && [ "$1" != -- ]; do shift; done
[ $# -gt 1 ] || {{ echo 'ssh: no -- before the host' >&2; exit 255; }}
shift; host=$1; shift
case $host in
unreachable) echo "ssh: Could not resolve hostname $host: Name or service not known" >&2; exit 255 ;;
stranger)
  echo "No ED25519 host key is known for $host and you have requested strict checking." >&2
  echo 'Host key verification failed.' >&2; exit 255 ;;
esac
cd "$d/home" || exit 255
# an rc file of the login shell that prints, as some do.
[ -e "$d/noise" ] && echo 'Welcome to box; ev uid none'
HOME="$d/home" PATH="$d/bin:$PATH" exec sh -c "$*"
"#
        );
        executable(&dir.join("ssh"), &ssh);
        executable(
            &dir.join("bin/uname"),
            &format!(
                "#!/bin/sh\ncase $1 in -s) cat '{d}/os' 2>/dev/null || echo Linux ;; *) PATH=${{PATH#*:}} exec uname \"$@\" ;; esac\n"
            ),
        );
        // macOS has neither setsid nor flock. The lock matters on Linux,
        // where the tests that need it run. A session of its own matters
        // here too: this machine's commands run in the ssh's process group,
        // which ev kills once ssh exits, so the shim leaves it through perl,
        // which macOS ships.
        for (tool, shim) in [
            (
                "setsid",
                "#!/bin/sh\nexec perl -MPOSIX -e 'defined POSIX::setsid() or do { exit 0 if fork; POSIX::setsid() }; exec @ARGV or die \"setsid: $!\\n\"' \"$@\"\n",
            ),
            ("flock", "#!/bin/sh\nexit 0\n"),
        ] {
            let found = Command::new("sh")
                .args(["-c", &format!("command -v {tool}")])
                .stdout(Stdio::null())
                .status()
                .unwrap()
                .success();
            if !found {
                executable(&dir.join("bin").join(tool), shim);
            }
        }
        // an rm -rf that, while `rmfail` exists, removes the records of the
        // directory it was given and fails, as on NFS.
        executable(
            &dir.join("bin/rm"),
            &format!(
                "#!/bin/sh\nif [ \"$1\" = -rf ] && [ -e '{d}/rmfail' ]; then\n  for a; do t=$a; done\n  PATH=${{PATH#*:}} rm -f \"$t/session\" \"$t/uid\"\n  echo \"rm: cannot remove '$t': Directory not empty\" >&2; exit 1\nfi\nPATH=${{PATH#*:}} exec rm \"$@\"\n"
            ),
        );
        // a worker that records the variables it was given, answers as a
        // supervisor, serves for a bounded time, and reads whatever ev
        // sends it.
        executable(
            &dir.join("worker"),
            r#"#!/bin/sh
case $2 in
serve)
  printf '%s\n' "$GIT_AUTHOR_NAME" "$QUOTED" "$EV_POD_HOME" > "${4%/*}/seen"
  touch "$4.supervisor"
  i=0; while [ "$i" -lt 120 ]; do sleep 1; i=$((i + 1)); done ;;
unpack) cat > /dev/null && touch "$4" ;;
*) cat > /dev/null ;;
esac
"#,
        );
        let ssh = Ssh::new(dir.join("ssh"));
        Self { root, ssh }
    }

    fn path(&self) -> &Path {
        self.root.path()
    }

    /// A pod of session `abc` on host `box`, in the directory the machine
    /// gives it.
    fn pod(&self) -> Pod {
        let mut pod = unplaced();
        pod.home = self.ssh.directory(&pod).unwrap().unwrap();
        pod.workspace = format!("{}/work", pod.home).into();
        pod
    }

    fn worker(&self) -> Worker {
        Worker {
            path: Some(self.path().join("worker")),
            bundle: String::new(),
        }
    }

    /// Each call's arguments since the last look.
    fn calls(&self) -> Vec<Vec<String>> {
        let log = std::fs::read_to_string(self.path().join("log")).unwrap_or_default();
        let _ = std::fs::remove_file(self.path().join("log"));
        log.split("@end\n")
            .filter(|call| !call.is_empty())
            .map(|call| call.lines().map(str::to_owned).collect())
            .collect()
    }
}

impl Drop for Machine {
    /// Stops whatever a failed test left running in the machine.
    fn drop(&mut self) {
        let _ = Command::new("sh")
            .args([
                "-c",
                r#"for f in /proc/[0-9]*/cmdline; do q=${f#/proc/}; q=${q%/cmdline}; [ "$q" = "$$" ] && continue; tr '\0' ' ' 2>/dev/null < "$f" | grep -qF -- "$1" && kill -KILL "$q"; done; [ -d /proc/self ] || pkill -KILL -f -- "$1"; exit 0"#,
                "sh",
                &format!("{}/", self.path().display()),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// [`Machine::pod`] before the machine gave it a directory.
fn unplaced() -> Pod {
    Pod {
        provider: compute::SSH.into(),
        context: "box".into(),
        namespace: String::new(),
        name: "ev-abc".into(),
        image: "buildpack-deps:stable".into(),
        session: "abc".into(),
        workspace: PathBuf::new(),
        home: compute::HOME.into(),
        limits: Limits::default(),
        environment: BTreeMap::from([
            ("GIT_AUTHOR_NAME".into(), "Ada O'Neil".into()),
            ("QUOTED".into(), "a \"b\" $HOME; `id`".into()),
        ]),
        mounts: BTreeMap::new(),
        spec: serde_json::Map::new(),
    }
}

fn executable(path: &Path, script: &str) {
    std::fs::write(path, script).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

fn read(pod: &Pod, name: &str) -> String {
    std::fs::read_to_string(Path::new(&pod.home).join(name)).unwrap_or_default()
}

/// Whether the session's recorded worker runs, as the scripts decide.
fn running(pod: &Pod) -> bool {
    let pid = read(pod, "pid");
    let pid = pid.trim();
    !pid.is_empty()
        && Command::new("sh")
            .args([
                "-c",
                r#"c=$(tr '\0' ' ' 2>/dev/null < "/proc/$1/cmdline" || ps -o args= -p "$1" 2>/dev/null) && case $c in *"$2/"*) exit 0 ;; esac; exit 1"#,
                "sh",
                pid,
                &pod.home,
            ])
            .status()
            .unwrap()
            .success()
}

fn until(mut ready: impl FnMut() -> bool, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Stops a test's worker even when an assertion fails.
struct Deleted<'a>(&'a Ssh, Pod);

impl Drop for Deleted<'_> {
    fn drop(&mut self) {
        let _ = self.0.delete(&self.1);
    }
}

#[test]
fn exec_quotes_every_argument_after_the_host() {
    let machine = Machine::new();
    let pod = machine.pod();
    machine.calls();
    let odd = [
        "printf",
        "%s|",
        "a b",
        "it's",
        "\"q\"",
        "$HOME",
        "; rm -rf /",
        "*",
        "",
    ];
    let out = compute::run(machine.ssh.exec(&pod, &odd, false), None).unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "a b|it's|\"q\"|$HOME|; rm -rf /|*||"
    );
    let call = machine.calls().pop().unwrap();
    let end = call.iter().position(|arg| arg == "--").unwrap();
    assert_eq!(call[end + 1], "box");
    assert_eq!(call[end - 1], "-n");
    let options = &call[..end - 1];
    for option in [
        "BatchMode=yes",
        "StrictHostKeyChecking=yes",
        "ForwardAgent=no",
        "ClearAllForwardings=yes",
        "PermitLocalCommand=no",
        "RequestTTY=no",
        "ControlMaster=no",
        "ControlPath=none",
        "RemoteCommand=none",
        // a config's StdinNull would hand unpack an empty archive.
        "StdinNull=no",
        "ForkAfterAuthentication=no",
        "SessionType=default",
        "EscapeChar=none",
    ] {
        assert!(
            options.windows(2).any(|pair| pair == ["-o", option]),
            "{option} in {options:?}"
        );
    }
    assert!(options.chunks(2).all(|pair| pair[0] == "-o"), "{options:?}");
    assert_eq!(call[end + 2..], odd.map(shell_quote));

    // with input, ssh passes it through and has no -n.
    let out = compute::run(
        machine.ssh.exec(&pod, &["cat"], true),
        Some(&mut b"hello".as_slice()),
    )
    .unwrap();
    assert_eq!(out, b"hello");
    assert!(!machine.calls().pop().unwrap().contains(&"-n".to_owned()));

    // a host ev would not name never reaches ssh.
    let mut odd = pod.clone();
    odd.context = "-oProxyCommand=id".into();
    let error = compute::run(machine.ssh.exec(&odd, &["true"], false), None).unwrap_err();
    assert!(error.0.contains("SSH alias"), "{error}");
    assert_eq!(machine.calls(), Vec::<Vec<String>>::new());
}

#[test]
fn create_is_idempotent_and_delete_stops_the_worker_and_removes_the_directory() {
    let machine = Machine::new();
    let pod = machine.pod();
    let home = Path::new(&pod.home);
    assert!(home.starts_with(std::fs::canonicalize(machine.path()).unwrap()));
    assert!(home.ends_with(".cache/ev/pods/ev-abc"));
    let base = home.parent().unwrap();
    assert_eq!(
        std::fs::metadata(base).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let _deleted = Deleted(&machine.ssh, pod.clone());
    let lines = std::sync::Mutex::new(Vec::new());
    let progress = |line: &str| lines.lock().unwrap().push(line.to_owned());
    let started =
        compute::start(&machine.ssh, &machine.worker(), &pod, &progress, &|| false).unwrap();
    assert!(!started.unpacked);
    assert_eq!(started.uid.len(), 32);
    assert_eq!(
        *lines.lock().unwrap(),
        [
            format!("Preparing {} on box", pod.home),
            "Placing the ev worker in the machine".to_owned(),
        ]
    );
    assert_eq!(read(&pod, "session"), "abc\n");
    assert_eq!(read(&pod, "uid"), format!("{}\n", started.uid));
    assert!(home.join("work").is_dir());
    let mode = |name: &str| {
        std::fs::metadata(home.join(name))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(mode(""), 0o700);
    assert_eq!(mode("env"), 0o600);
    assert_eq!(
        read(&pod, "env"),
        "GIT_AUTHOR_NAME=Ada O'Neil\nQUOTED=a \"b\" $HOME; `id`\n"
    );
    assert!(running(&pod));
    // the worker got the variables as values, never as shell code.
    until(|| !read(&pod, "seen").is_empty(), "the worker never served");
    assert_eq!(
        read(&pod, "seen"),
        format!("Ada O'Neil\na \"b\" $HOME; `id`\n{}\n", pod.home)
    );

    // a second create keeps the directory, the UID, and the worker.
    let pid = read(&pod, "pid");
    assert_eq!(
        machine.ssh.create(&pod, &|_| {}, &|| false).unwrap(),
        started.uid
    );
    assert_eq!(read(&pod, "pid"), pid);
    assert_eq!(
        machine.ssh.uid(&pod).unwrap().as_deref(),
        Some(started.uid.as_str())
    );
    let instance = compute::Instance {
        provider: &machine.ssh,
        pod: &pod,
    };
    instance.unpack(&mut b"archive".as_slice()).unwrap();
    assert!(instance.unpacked().unwrap());
    assert!(machine.ssh.exists(&pod).unwrap());

    let worker = pod.clone();
    machine.ssh.delete(&pod).unwrap();
    assert!(!home.exists());
    assert!(base.is_dir());
    assert!(!machine.ssh.exists(&pod).unwrap());
    assert!(machine.ssh.gone(&pod, Duration::ZERO).unwrap());
    assert_eq!(machine.ssh.uid(&pod).unwrap(), None);
    // the directory took the pid file with it; the worker it named is gone.
    let pid = pid.trim().to_owned();
    let alive = Command::new("sh")
        .args(["-c", "ps -o args= -p \"$1\"", "sh", &pid])
        .output()
        .unwrap();
    assert!(
        !String::from_utf8_lossy(&alive.stdout).contains(&worker.home),
        "{alive:?}"
    );
    // deleting again succeeds.
    machine.ssh.delete(&pod).unwrap();
}

#[test]
fn a_directory_of_another_session_is_refused() {
    let machine = Machine::new();
    let pod = machine.pod();
    std::fs::create_dir_all(&pod.workspace).unwrap();
    std::fs::write(Path::new(&pod.home).join("session"), "other\n").unwrap();
    let errors = [
        machine.ssh.create(&pod, &|_| {}, &|| false).unwrap_err(),
        machine.ssh.uid(&pod).unwrap_err(),
        machine.ssh.exists(&pod).unwrap_err(),
    ];
    for error in errors {
        assert!(error.0.contains("belongs to session other"), "{error}");
    }
    let error = machine.ssh.delete(&pod).unwrap_err();
    assert!(error.0.contains("does not record session abc"), "{error}");
    assert_eq!(read(&pod, "session"), "other\n");
    assert!(Path::new(&pod.home).join("work").is_dir());
    assert!(!Path::new(&pod.home).join("uid").exists());
}

#[test]
fn uid_is_none_without_a_token_and_starts_a_dead_worker_again() {
    let machine = Machine::new();
    let pod = machine.pod();
    let _deleted = Deleted(&machine.ssh, pod.clone());
    std::fs::write(machine.path().join("noise"), "").unwrap();
    assert_eq!(machine.ssh.uid(&pod).unwrap(), None);
    assert!(!machine.ssh.exists(&pod).unwrap());
    let uid = compute::start(&machine.ssh, &machine.worker(), &pod, &|_| {}, &|| false)
        .unwrap()
        .uid;
    assert!(running(&pod));
    let first = read(&pod, "pid");
    let killed = Command::new("kill")
        .args(["-KILL", first.trim()])
        .status()
        .unwrap();
    assert!(killed.success());
    until(|| !running(&pod), "the worker survived SIGKILL");

    // the files are still there, so the session goes on with them.
    assert_eq!(
        machine.ssh.uid(&pod).unwrap().as_deref(),
        Some(uid.as_str())
    );
    assert_ne!(read(&pod, "pid"), first);
    assert!(running(&pod));

    // without its token, the directory holds no instance ev can trust.
    std::fs::remove_file(Path::new(&pod.home).join("uid")).unwrap();
    assert_eq!(machine.ssh.uid(&pod).unwrap(), None);
    assert!(machine.ssh.exists(&pod).unwrap());
}

#[test]
fn delete_removes_only_the_sessions_own_directory() {
    let machine = Machine::new();
    let pod = machine.pod();
    let home = PathBuf::from(&pod.home);
    let sibling = home.with_file_name("ev-other");
    std::fs::create_dir_all(sibling.join("work")).unwrap();
    std::fs::write(sibling.join("session"), "abc\n").unwrap();

    // a directory that is not this session's is never removed, whatever
    // it records.
    for wrong in [
        sibling.display().to_string(),
        format!("{}/../ev-other/ev-abc", home.parent().unwrap().display()),
        "/ev-abc".into(),
        "relative/ev-abc".into(),
        format!("{}/a b/ev-abc", home.parent().unwrap().display()),
    ] {
        let mut odd = pod.clone();
        odd.home = wrong.clone();
        let error = machine.ssh.delete(&odd).unwrap_err();
        assert!(
            error.0.contains("must be an absolute path"),
            "{wrong}: {error}"
        );
    }
    machine.calls();

    // nor is the session's own path while it does not record the session.
    std::fs::create_dir_all(home.join("work")).unwrap();
    let error = machine.ssh.delete(&pod).unwrap_err();
    assert!(error.0.contains("does not record session abc"), "{error}");
    assert!(home.join("work").is_dir());

    std::fs::write(home.join("session"), "abc\n").unwrap();
    machine.ssh.delete(&pod).unwrap();
    assert!(!home.exists());
    assert!(sibling.join("work").is_dir());
}

#[test]
fn directory_refuses_paths_too_long_for_the_socket_or_with_odd_characters() {
    let machine = Machine::new();
    let mut pod = machine.pod();
    pod.session = "a".repeat(80);
    let error = machine.ssh.directory(&pod).unwrap_err();
    assert!(
        error.0.contains("too long for the worker's socket"),
        "{error}"
    );
    // the limit holds for a recorded directory too.
    pod.home = format!("/home/ev/.cache/ev/pods/ev-{}", pod.session);
    let error = machine.ssh.uid(&pod).unwrap_err();
    assert!(error.0.contains("too long"), "{error}");

    // a base that resolves to an odd path is refused, not quoted.
    let machine = Machine::new();
    let pods = machine.path().join("home/.cache/ev/pods");
    std::fs::create_dir_all(pods.parent().unwrap()).unwrap();
    std::fs::create_dir(machine.path().join("odd $dir")).unwrap();
    std::os::unix::fs::symlink(machine.path().join("odd $dir"), &pods).unwrap();
    let mut pod = unplaced();
    let error = machine.ssh.directory(&pod).unwrap_err();
    assert!(error.0.contains("odd $dir/ev-abc"), "{error}");
    // a directory the account made keeps its mode; ev made none of it.
    std::fs::remove_file(&pods).unwrap();
    std::fs::create_dir(&pods).unwrap();
    std::fs::set_permissions(&pods, std::fs::Permissions::from_mode(0o755)).unwrap();
    machine.ssh.directory(&pod).unwrap();
    assert_eq!(
        std::fs::metadata(&pods).unwrap().permissions().mode() & 0o777,
        0o755
    );
    std::fs::remove_dir(&pods).unwrap();
    std::os::unix::fs::symlink(machine.path().join("odd $dir"), &pods).unwrap();
    // a link to a plain path is followed.
    std::fs::remove_file(&pods).unwrap();
    std::fs::create_dir(machine.path().join("short")).unwrap();
    std::os::unix::fs::symlink(machine.path().join("short"), &pods).unwrap();
    pod.home = machine.ssh.directory(&pod).unwrap().unwrap();
    assert!(pod.home.ends_with("/short/ev-abc"), "{}", pod.home);
}

#[test]
fn check_needs_linux_and_explains_what_ssh_refused() {
    let machine = Machine::new();
    let mut pod = machine.pod();
    machine.ssh.check(&pod).unwrap();
    std::fs::write(machine.path().join("os"), "Darwin\n").unwrap();
    let error = machine.ssh.check(&pod).unwrap_err();
    assert!(error.0.contains("need a Linux machine"), "{error}");

    // a login shell that prints before commands would corrupt streams.
    std::fs::remove_file(machine.path().join("os")).unwrap();
    std::fs::write(machine.path().join("noise"), "").unwrap();
    let error = machine.ssh.check(&pod).unwrap_err();
    assert!(error.0.contains("prints \"Welcome to box"), "{error}");
    assert!(
        error.0.contains("only when the shell is interactive"),
        "{error}"
    );
    std::fs::remove_file(machine.path().join("noise")).unwrap();

    pod.context = "stranger".into();
    let error = machine.ssh.check(&pod).unwrap_err();
    assert!(error.0.contains("Host key verification failed"), "{error}");
    assert!(error.0.contains("never accepts an unknown"), "{error}");
    pod.context = "unreachable".into();
    let error = machine.ssh.check(&pod).unwrap_err();
    assert!(
        error
            .0
            .starts_with("cannot reach unreachable over SSH: ssh: Could not resolve"),
        "{error}"
    );
    machine.calls();
    for odd in ["-oProxyCommand=x", "a b", "", "host;id"] {
        pod.context = odd.into();
        let error = machine.ssh.check(&pod).unwrap_err();
        assert!(error.0.contains("SSH alias"), "{error}");
    }
    assert_eq!(machine.calls(), Vec::<Vec<String>>::new());
}

#[test]
fn variables_with_control_characters_are_refused_before_anything_runs() {
    let machine = Machine::new();
    let mut pod = machine.pod();
    machine.calls();
    pod.environment = BTreeMap::from([("A".into(), "x\ny=z".into())]);
    let error = machine.ssh.create(&pod, &|_| {}, &|| false).unwrap_err();
    assert!(error.0.contains("control character"), "{error}");
    pod.environment = BTreeMap::from([("A=B".into(), "x".into())]);
    assert!(machine.ssh.create(&pod, &|_| {}, &|| false).is_err());
    assert_eq!(machine.calls(), Vec::<Vec<String>>::new());
    assert!(!Path::new(&pod.home).exists());
}

#[test]
fn the_server_offers_ssh_machines() {
    let providers = compute::Providers::default();
    assert_eq!(providers.get("ssh").unwrap().kind(), "machine");
    let error = providers.get("vm").err().unwrap();
    assert!(error.0.contains("kubernetes, docker, or ssh"), "{error}");
}

#[test]
fn a_delete_that_fails_halfway_leaves_no_directory_to_trip_on() {
    let machine = Machine::new();
    let pod = machine.pod();
    let _deleted = Deleted(&machine.ssh, pod.clone());
    let uid = compute::start(&machine.ssh, &machine.worker(), &pod, &|_| {}, &|| false)
        .unwrap()
        .uid;
    // the removal takes the records first, then fails.
    std::fs::write(machine.path().join("rmfail"), "").unwrap();
    let error = machine.ssh.delete(&pod);
    assert!(error.is_ok(), "{error:?}");
    let home = Path::new(&pod.home);
    assert!(!home.exists());
    let trash = home.with_file_name(format!(".trash-ev-abc-{}", "x"));
    let left: Vec<_> = std::fs::read_dir(home.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(
        left.iter().all(|name| name.starts_with(".trash-ev-abc-")) && left.len() == 1,
        "{left:?} ({trash:?})"
    );
    // the session starts afresh, and a later delete removes the rest.
    assert!(!machine.ssh.exists(&pod).unwrap());
    assert_eq!(machine.ssh.uid(&pod).unwrap(), None);
    std::fs::remove_file(machine.path().join("rmfail")).unwrap();
    let again = machine.ssh.create(&pod, &|_| {}, &|| false).unwrap();
    assert_ne!(again, uid);
    machine.ssh.delete(&pod).unwrap();
    assert_eq!(
        std::fs::read_dir(home.parent().unwrap()).unwrap().count(),
        0
    );
}

#[test]
fn a_worker_that_cannot_start_says_why() {
    let machine = Machine::new();
    let mut pod = machine.pod();
    let _deleted = Deleted(&machine.ssh, pod.clone());
    compute::start(&machine.ssh, &machine.worker(), &pod, &|_| {}, &|| false).unwrap();
    // a worker that exits at once, as one refused by its machine.
    std::fs::write(
        Path::new(&pod.home).join("ev"),
        "#!/bin/sh\necho 'worker: refused to serve' >&2\nexit 3\n",
    )
    .unwrap();
    let killed = Command::new("kill")
        .args(["-KILL", read(&pod, "pid").trim()])
        .status()
        .unwrap();
    assert!(killed.success());
    until(|| !running(&pod), "the worker survived SIGKILL");
    let error = machine.ssh.uid(&pod).unwrap_err();
    assert!(error.0.contains("the worker did not start"), "{error}");
    assert!(error.0.contains("worker: refused to serve"), "{error}");
    pod.environment.clear();
}

#[cfg(target_os = "linux")]
#[test]
fn start_waits_when_the_worker_publishes_after_the_pid_read() {
    let machine = Machine::new();
    let pod = machine.pod();
    let _deleted = Deleted(&machine.ssh, pod.clone());
    let home = Path::new(&pod.home);
    std::fs::create_dir_all(home).unwrap();
    std::fs::write(home.join("session"), &pod.session).unwrap();
    std::fs::copy(machine.worker().path.unwrap(), home.join("ev")).unwrap();
    // publish the pid after the startup poll reads it as missing but
    // before that poll handles the result.
    let gated = format!(
        "i=0; until [ -e {0}/pid.read ]; do i=$((i + 1)); [ \"$i\" -lt 100 ] || exit 1; sleep 0.01; done; {1}",
        pod.home,
        serve(&pod.home)
    );
    let script = r#"
cat() {
  if [ "$1" = "$d/pid" ] && [ ! -e "$d/pid.read" ] && [ ! -s "$1" ]; then
    touch "$d/pid.read"
    i=0
    until [ -s "$1" ]; do
      i=$((i + 1))
      [ "$i" -lt 100 ] || return 1
      sleep 0.01
    done
    : > "$d/pid.raced"
    return 1
  fi
  command cat "$@"
}
serve=$3
start
"#;
    let started = machine.ssh.session(&pod, script, &[&gated], None);
    assert!(
        home.join("pid.raced").exists(),
        "missed the pid publication"
    );
    assert!(started.is_ok(), "{started:?}");
    assert!(home.join("sock.supervisor").exists());
}

/// Each process of the account whose environment marks it as `home`'s.
#[cfg(target_os = "linux")]
fn marked(home: &str) -> Vec<String> {
    let mark = format!("{MARK}={home}");
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            name.bytes().all(|c| c.is_ascii_digit()).then_some(name)
        })
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/environ"))
                .is_ok_and(|environ| environ.split(|b| *b == 0).any(|v| v == mark.as_bytes()))
        })
        .collect()
}

/// The marked processes that serve as `home`'s worker; their children,
/// which carry the mark too, do not.
#[cfg(target_os = "linux")]
fn serving(home: &str) -> Vec<String> {
    marked(home)
        .into_iter()
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/cmdline"))
                .is_ok_and(|line| line.windows(13).any(|w| w == b"worker\0serve\0"))
        })
        .collect()
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "needs flock and /proc")]
fn concurrent_calls_start_one_worker_and_delete_leaves_none_of_the_session() {
    #[cfg(target_os = "linux")]
    {
        let machine = Machine::new();
        let pod = machine.pod();
        let _deleted = Deleted(&machine.ssh, pod.clone());
        let uid = compute::start(&machine.ssh, &machine.worker(), &pod, &|_| {}, &|| false)
            .unwrap()
            .uid;
        until(
            || serving(&pod.home).len() == 1,
            "the worker carries no mark",
        );
        // a command the session detached, which a supervisor killed
        // outright would leave behind.
        let mut orphan = Command::new("sleep")
            .arg("78")
            .env(MARK, &pod.home)
            .spawn()
            .unwrap();
        let first = read(&pod, "pid");
        for pid in [first.trim().to_owned(), orphan.id().to_string()] {
            assert!(
                Command::new("kill")
                    .args(["-KILL", &pid])
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let _ = orphan.wait();
        until(|| !running(&pod), "the worker survived SIGKILL");
        let mut orphan = Command::new("sleep")
            .arg("79")
            .env(MARK, &pod.home)
            .spawn()
            .unwrap();

        // calls at once start one worker, which the pid names; the start
        // swept the orphan.
        let answers: Vec<_> = std::thread::scope(|scope| {
            let calls: Vec<_> = (0..4)
                .map(|_| scope.spawn(|| machine.ssh.uid(&pod)))
                .collect();
            calls.into_iter().map(|call| call.join().unwrap()).collect()
        });
        for answer in answers {
            assert_eq!(answer.unwrap().as_deref(), Some(uid.as_str()));
        }
        assert!(orphan.wait().unwrap().code().is_none());
        assert!(running(&pod));
        let pid = read(&pod, "pid");
        assert_ne!(pid, first);
        assert_eq!(serving(&pod.home), [pid.trim()]);

        // what the session left running goes with it.
        let mut stray = Command::new("sleep")
            .arg("80")
            .env(MARK, &pod.home)
            .spawn()
            .unwrap();
        machine.ssh.delete(&pod).unwrap();
        assert!(stray.wait().unwrap().code().is_none());
        assert_eq!(marked(&pod.home), Vec::<String>::new());
        assert!(!Path::new(&pod.home).exists());
    }
}
