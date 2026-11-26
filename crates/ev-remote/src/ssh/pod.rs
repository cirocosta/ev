//! Pods as directories on Linux machines reached over SSH, driven through
//! the `ssh` CLI so the caller's own configuration, keys, and known hosts
//! apply unchanged.
//!
//! A session's instance is `BASE/ev-SESSION` on the machine, with its
//! workspace in `work/` and ev's worker, socket, and records beside it.
//! The machine's account is shared: nothing isolates the session from its
//! other files and processes, and CPU and memory limits are not enforced.
//! The worker runs detached in a session of its own; as a supervisor
//! outside PID 1 it stops only its own process tree, whose processes carry
//! the session's mark, so ev also stops what a supervisor killed outright
//! left behind. Calls for one session take a lock on the machine. ssh runs
//! in batch mode, never accepts an unknown host key, forwards nothing, and
//! quotes every argument for the remote shell.
use super::{shell_quote, valid_alias};
use crate::compute::{self, Error, Pod, Provider, Result};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long a call that only asks or tells the machine may take; stopping
/// a worker waits for its tree to end.
const CONTROL: Duration = Duration::from_mins(1);
/// The longest socket path a session's directory may lead to: Linux takes
/// 107 bytes, and ev keeps a margin.
const SOCKET_LIMIT: usize = 100;
/// The longest socket the worker binds in its home.
const SOCKET: &str = "/sock.supervisor";

/// Options every call passes: no prompts, no unknown host keys, no
/// forwarding, no multiplexing through a master that a caller's config
/// may share or leave holding ev's pipes, no remote command but ev's, and
/// standard input passed through as ev asks, never dropped by a config.
const OPTIONS: &[&str] = &[
    "BatchMode=yes",
    "StrictHostKeyChecking=yes",
    "UpdateHostKeys=no",
    "ConnectTimeout=10",
    "ConnectionAttempts=1",
    "ServerAliveInterval=15",
    "ServerAliveCountMax=2",
    "ForwardAgent=no",
    "ForwardX11=no",
    "ClearAllForwardings=yes",
    "PermitLocalCommand=no",
    "Tunnel=no",
    "ControlMaster=no",
    "ControlPath=none",
    "RemoteCommand=none",
    "RequestTTY=no",
    "StdinNull=no",
    "ForkAfterAuthentication=no",
    "SessionType=default",
    "EscapeChar=none",
    "LogLevel=ERROR",
];

/// The variable that marks every process of a session's worker tree with
/// the session's directory, so ev finds what a supervisor killed outright
/// left behind.
const MARK: &str = "EV_POD_HOME";

/// Shared by the scripts that look at a session's directory: `$1` is the
/// directory, `$2` the session.
///
/// - `lock` serializes calls for one session on `$d/lock`, as a tool call
///   and a checkpoint may both start the worker.
/// - `alive` finds the recorded worker: the shell that `$serve` starts
///   records its own pid and execs the worker, so the pid names either,
///   by a command line that ev's own scripts never start with. A worker
///   script, as tests place, runs through its shebang's sh. It leaves
///   the sampled pid in `p` for the startup poll.
/// - `sweep` kills every process of the account that carries the
///   session's mark, as orphans of a supervisor killed outright.
/// - `start` sweeps, runs `$serve` detached in a session of its own, so
///   the ssh connection's end leaves it running, and waits for it to
///   record itself and, once placed, to answer as a supervisor. Its login
///   shell reads the account's profile, as an ssh login does, so the
///   account's tools are on its PATH; the pod's variables come after.
///
/// Each script answers on an `ev KEY VALUE` line of its own, as rc files of
/// the account's login shell may print before it.
const PRELUDE: &str = r#"set -u
d=$1 session=$2
mark="EV_POD_HOME=$d"
lock() {
  exec 9> "$d/lock" || return 1
  flock -w 50 9 || { echo "another ev call holds $d/lock" >&2; return 1; }
}
alive() {
  p=$(cat "$d/pid" 2>/dev/null) || return 1
  case $p in ''|*[!0-9]*) return 1 ;; esac
  c=$(tr '\0' ' ' 2>/dev/null < "/proc/$p/cmdline" || ps -o args= -p "$p" 2>/dev/null) || return 1
  case $c in "$d/ev worker serve "*|*"sh $d/ev worker serve "*|"sh -l -c "*"$d/"*) return 0 ;; esac
  return 1
}
sweep() {
  [ -r /proc/self/environ ] || return 0
  n=0
  while [ "$n" -lt 5 ]; do
    n=$((n + 1))
    found=
    for f in /proc/[0-9]*/environ; do
      [ -O "$f" ] || continue
      q=${f#/proc/}
      q=${q%/environ}
      [ "$q" = "$$" ] && continue
      if tr '\0' '\n' 2>/dev/null < "$f" | grep -qxF -- "$mark"; then
        kill -KILL "$q" 2>/dev/null && found=1
      fi
    done
    [ -n "$found" ] || return 0
    sleep 1
  done
}
start() {
  sweep
  rm -f -- "$d/pid" "$d/sock" "$d/sock.supervisor"
  cd -- "$d" || return 1
  setsid nohup sh -l -c "$serve" "$d/work" < /dev/null >> "$d/log" 2>&1 9>&- &
  i=0
  while [ "$i" -lt 100 ]; do
    if alive; then
      [ -x "$d/ev" ] || return 0
      [ -e "$d/sock.supervisor" ] && return 0
    elif [ -n "$p" ]; then
      break
    fi
    i=$((i + 1))
    sleep 0.1 2>/dev/null || sleep 1
  done
  echo "the worker did not start on $(uname -n); $d/log ends: $(tail -n 3 "$d/log" 2>/dev/null | tr '\n' ' ')" >&2
  return 1
}
owned() {
  owner=$(cat "$d/session" 2>/dev/null) || owner=
  if [ -n "$owner" ] && [ "$owner" != "$session" ]; then
    echo "$d belongs to session $owner; remove it or use another machine" >&2
    return 1
  fi
}
"#;

/// Create the directory unless it exists, keep its UID, write the
/// variables from standard input, and start the worker unless it runs.
/// `$3` is the worker's command, `$4` a new UID.
const CREATE: &str = r#"serve=$3 uid=$4
mkdir -p -- "${d%/*}" || exit 1
mkdir -m 700 -- "$d" 2>/dev/null || [ -d "$d" ] || { echo "cannot create $d" >&2; exit 1; }
[ -O "$d" ] || { echo "$d belongs to another account" >&2; exit 3; }
lock || exit 1
owned || exit 3
if [ "$owner" != "$session" ]; then
  printf '%s\n' "$session" > "$d/session.tmp" && mv -f -- "$d/session.tmp" "$d/session" || exit 1
fi
mkdir -p -- "$d/work" || exit 1
(umask 077 && cat > "$d/env.tmp") && chmod 600 "$d/env.tmp" && mv -f -- "$d/env.tmp" "$d/env" || exit 1
if [ ! -s "$d/uid" ]; then
  printf '%s\n' "$uid" > "$d/uid.tmp" && mv -f -- "$d/uid.tmp" "$d/uid" || exit 1
fi
alive || start || exit 1
printf '\nev uid %s\n' "$(cat "$d/uid")"
"#;

/// The UID while the directory and its token exist, starting the worker
/// again when it died, as after the machine restarted. `$3` is the
/// worker's command.
const UID: &str = r#"serve=$3
[ -d "$d" ] || { printf '\nev uid none\n'; exit 0; }
lock || exit 1
[ -d "$d" ] || { printf '\nev uid none\n'; exit 0; }
owned || exit 3
uid=$(cat "$d/uid" 2>/dev/null) || uid=
[ -n "$uid" ] || { printf '\nev uid none\n'; exit 0; }
alive || start || exit 1
printf '\nev uid %s\n' "$uid"
"#;

const EXISTS: &str = r#"[ -d "$d" ] || { printf '\nev exists no\n'; exit 0; }
owned || exit 3
printf '\nev exists yes\n'
"#;

/// Stop the worker, whose supervisor stops its own tree on TERM, kill
/// whatever of the session's is left, then move the directory aside and
/// remove it, only while it holds this session's record. A removal that
/// fails halfway, as on NFS, leaves only the moved copy, which the next
/// delete tries again.
const DELETE: &str = r#"trash="${d%/*}/.trash-${d##*/}"
if [ -d "$d" ]; then
  lock || exit 1
fi
if [ -d "$d" ]; then
  owner=$(cat "$d/session" 2>/dev/null) || owner=
  if [ "$owner" != "$session" ]; then
    echo "$d does not record session $session; remove it yourself" >&2
    exit 3
  fi
  if alive; then
    kill -TERM "$p" 2>/dev/null
    i=0
    while alive && [ "$i" -lt 20 ]; do sleep 1; i=$((i + 1)); done
  fi
  if alive; then
    kill -KILL "-$p" 2>/dev/null
    kill -KILL "$p" 2>/dev/null
  fi
  sweep
  mv -f -- "$d" "$trash-$$" || exit 1
fi
for t in "$trash"-*; do
  [ -e "$t" ] || continue
  rm -rf -- "$t" 2>/dev/null || echo "ev: could not remove all of $t" >&2
done
exit 0
"#;

/// The absolute directory that holds sessions' directories: one ev made
/// private, or a link the account made to a directory of its own.
const BASE: &str = r#"cd || exit 1
b=$HOME/.cache/ev/pods
[ -e "$b" ] || mkdir -p -m 700 -- "$b" || exit 1
cd -P -- "$b" || exit 1
[ -O . ] || { echo "$(pwd -P) belongs to another account; link ~/.cache/ev/pods to a directory of your own" >&2; exit 1; }
printf '\nev base %s\n' "$(pwd -P)"
"#;

const CHECK: &str = r#"for c in setsid nohup tr flock grep; do command -v "$c" >/dev/null 2>&1 || printf '\nev missing %s\n' "$c"; done
printf '\nev os %s\n' "$(uname -s)"
"#;

/// The `ssh` that reaches machines; `EV_SSH` selects another program.
#[derive(Debug, Clone)]
pub struct Ssh {
    program: PathBuf,
}

impl Default for Ssh {
    fn default() -> Self {
        Self {
            program: std::env::var_os("EV_SSH").map_or_else(|| "ssh".into(), PathBuf::from),
        }
    }
}

impl Ssh {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
        }
    }

    /// ssh to `host` running `argv`, each argument quoted for the remote
    /// shell, which receives them joined as one command line.
    fn command(&self, host: &str, argv: &[&str], stdin: bool) -> Command {
        let mut command = Command::new(&self.program);
        for option in OPTIONS {
            command.args(["-o", option]);
        }
        if !stdin {
            command.arg("-n");
        }
        command
            .args(["--", host])
            .args(argv.iter().map(|arg| shell_quote(arg)))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    /// Run `script` with `sh` on the pod's machine, given `args`; what it
    /// printed.
    fn script(
        &self,
        pod: &Pod,
        script: &str,
        args: &[&str],
        input: Option<&mut dyn Read>,
    ) -> Result<String> {
        let host = host(pod)?;
        let mut words = vec!["sh", "-c", script, "sh"];
        words.extend(args);
        let command = self.command(host, &words, input.is_some());
        compute::run_within(command, input, CONTROL)
            .map(|out| String::from_utf8_lossy(&out).into_owned())
            .map_err(|error| explained(host, error))
    }

    /// A script that looks at the session's directory, with the prelude.
    fn session(
        &self,
        pod: &Pod,
        script: &str,
        args: &[&str],
        input: Option<&mut dyn Read>,
    ) -> Result<String> {
        let home = home(pod)?;
        let mut all = vec![home, pod.session.as_str()];
        all.extend(args);
        self.script(pod, &format!("{PRELUDE}{script}"), &all, input)
    }
}

impl Provider for Ssh {
    fn kind(&self) -> &'static str {
        "machine"
    }

    /// Whether the machine answers, can run the static Linux worker, and
    /// leaves commands' output to them: the worker's connection and the
    /// workspace's archives travel on it.
    fn check(&self, pod: &Pod) -> Result<()> {
        let out = self.script(pod, CHECK, &[], None)?;
        if let Some(line) = out
            .lines()
            .find(|line| !line.trim().is_empty() && !line.starts_with("ev "))
        {
            return Err(Error(format!(
                "the login shell on {} prints {line:?} before every command, which would corrupt ev's streams; print in ~/.bashrc, ~/.zshenv, or the like only when the shell is interactive",
                pod.context
            )));
        }
        let system = answer(&out, "os").unwrap_or("");
        if system != "Linux" {
            return Err(Error(format!(
                "{} runs {system:?}; ssh pods need a Linux machine, as ev's worker is a static Linux build",
                pod.context
            )));
        }
        if let Some(missing) = answer(&out, "missing") {
            return Err(Error(format!(
                "{} has no {missing}; ssh pods need setsid, nohup, tr, flock, and grep",
                pod.context
            )));
        }
        Ok(())
    }

    /// `~/.cache/ev/pods/ev-SESSION` on the machine, with links resolved.
    fn directory(&self, pod: &Pod) -> Result<Option<String>> {
        let out = self.script(pod, BASE, &[], None)?;
        let base = answer(&out, "base")
            .ok_or_else(|| Error(format!("{} named no directory for ev", pod.context)))?;
        let directory = format!("{base}/ev-{}", pod.session);
        checked(&directory, &pod.session)?;
        Ok(Some(directory))
    }

    fn create(
        &self,
        pod: &Pod,
        progress: &dyn Fn(&str),
        cancelled: &dyn Fn() -> bool,
    ) -> Result<String> {
        let home = home(pod)?;
        let variables = variables(pod)?;
        if cancelled() {
            return Err(Error("machine start cancelled".into()));
        }
        progress(&format!("Preparing {home} on {}", pod.context));
        let out = self.session(
            pod,
            CREATE,
            &[&serve(home), &new_uid()?],
            Some(&mut variables.as_slice()),
        )?;
        answer(&out, "uid")
            .filter(|uid| valid_uid(uid))
            .map(str::to_owned)
            .ok_or_else(|| {
                Error(format!(
                    "{} recorded no UID in {home}: {:?}",
                    pod.context,
                    out.trim()
                ))
            })
    }

    fn uid(&self, pod: &Pod) -> Result<Option<String>> {
        let out = self.session(pod, UID, &[&serve(home(pod)?)], None)?;
        match answer(&out, "uid") {
            Some("none") => Ok(None),
            Some(uid) if valid_uid(uid) => Ok(Some(uid.to_owned())),
            _ => Err(Error(format!(
                "{} answered {:?} for the UID",
                pod.context,
                out.trim()
            ))),
        }
    }

    fn exists(&self, pod: &Pod) -> Result<bool> {
        // an answer ev cannot read must never pass for a removed instance.
        let out = self.session(pod, EXISTS, &[], None)?;
        match answer(&out, "exists") {
            Some("yes") => Ok(true),
            Some("no") => Ok(false),
            _ => Err(Error(format!(
                "{} answered {:?} for the directory",
                pod.context,
                out.trim()
            ))),
        }
    }

    fn gone(&self, pod: &Pod, wait: Duration) -> Result<bool> {
        let deadline = Instant::now() + wait;
        while self.exists(pod)? {
            if Instant::now() > deadline {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        Ok(true)
    }

    fn delete(&self, pod: &Pod) -> Result<()> {
        self.session(pod, DELETE, &[], None).map(drop)
    }

    /// ssh to the machine; each argument reaches it unchanged. A host ev
    /// would not name makes a command that fails saying so.
    fn exec(&self, pod: &Pod, argv: &[&str], stdin: bool) -> Command {
        match host(pod) {
            Ok(host) => self.command(host, argv, stdin),
            Err(error) => {
                let mut command = Command::new("/bin/sh");
                command
                    .args(["-c", "echo \"$0\" >&2; exit 255", &error.0])
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                command
            }
        }
    }
}

/// The pod's SSH alias or `user@host`, which ssh resolves through the
/// caller's configuration.
fn host(pod: &Pod) -> Result<&str> {
    if valid_alias(&pod.context) {
        Ok(&pod.context)
    } else {
        Err(Error(format!(
            "ssh pods name an SSH alias or user@host of letters, digits, '.', '_', '-', and '@', not {:?}",
            pod.context
        )))
    }
}

/// The session's directory, checked before ev writes it into a command,
/// let alone removes it.
fn home(pod: &Pod) -> Result<&str> {
    checked(&pod.home, &pod.session)?;
    Ok(&pod.home)
}

/// Whether `directory` may be a session's: a clean absolute path of
/// portable file name characters, as the session's records accept, named
/// `ev-SESSION` in a parent other than `/`, and short enough for the
/// worker's sockets.
fn checked(directory: &str, session: &str) -> Result<()> {
    let portable = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
    };
    let parts: Vec<&str> = directory
        .strip_prefix('/')
        .map(|rest| rest.split('/').collect())
        .unwrap_or_default();
    if parts.len() < 2
        || !parts.iter().all(|part| portable(part))
        || session.is_empty()
        || !session.bytes().all(|c| c.is_ascii_alphanumeric())
        || parts.last() != Some(&format!("ev-{session}").as_str())
    {
        return Err(Error(format!(
            "the session's directory {directory:?} must be an absolute path of letters, digits, '.', '_', and '-', ending in ev-{session}; make ~/.cache/ev/pods such a path or a link to one"
        )));
    }
    if directory.len() + SOCKET.len() > SOCKET_LIMIT {
        return Err(Error(format!(
            "the session's directory {directory:?} is too long for the worker's socket ({} bytes at most); link ~/.cache/ev/pods to a shorter path",
            SOCKET_LIMIT - SOCKET.len()
        )));
    }
    Ok(())
}

/// The worker's command, given the workspace as `$0`: record its own pid,
/// which the worker keeps, load the pod's variables, one `NAME=value` a
/// line, never as shell code, mark the tree as the session's, then wait
/// for the worker and serve. `command` keeps a variable the shell refuses,
/// as bash does `UID`, from ending it.
fn serve(home: &str) -> String {
    format!(
        "printf '%s\\n' \"$$\" > {home}/pid.tmp && mv -f {home}/pid.tmp {home}/pid; if [ -f {home}/env ]; then while IFS= read -r line; do command export \"$line\" || echo \"ev: cannot set ${{line%%=*}}\" >&2; done < {home}/env; fi; export {MARK}={home}; {}",
        compute::serve(home)
    )
}

/// The pod's variables as the worker's command reads them.
fn variables(pod: &Pod) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for (name, value) in &pod.environment {
        let named = name
            .bytes()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
            && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_');
        if !named || name == MARK {
            return Err(Error(format!(
                "variable {name:?} must be named with letters, digits, and _, other than {MARK}"
            )));
        }
        if value.chars().any(char::is_control) {
            return Err(Error(format!(
                "variable {name} has a line break or control character; ssh pods take plain values"
            )));
        }
        out.extend_from_slice(format!("{name}={value}\n").as_bytes());
    }
    Ok(out)
}

/// A new instance's UID: random, so a directory made again never passes
/// for the one before.
fn new_uid() -> Result<String> {
    use std::fmt::Write as _;
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let mut uid = String::with_capacity(32);
    for byte in bytes {
        let _ = write!(uid, "{byte:02x}");
    }
    Ok(uid)
}

/// Whether `uid` is one as ev writes them.
fn valid_uid(uid: &str) -> bool {
    !uid.is_empty() && uid.len() <= 64 && uid.bytes().all(|c| c.is_ascii_hexdigit())
}

/// What a script answered for `key`: its last `ev KEY VALUE` line.
fn answer<'a>(out: &'a str, key: &str) -> Option<&'a str> {
    out.lines().rev().find_map(|line| {
        line.strip_prefix("ev ")?
            .strip_prefix(key)?
            .strip_prefix(' ')
            .map(str::trim_end)
    })
}

/// ssh's own failures, with what to do about them; the scripts' errors
/// pass unchanged.
fn explained(host: &str, error: Error) -> Error {
    let message = &error.0;
    if message.contains("Host key verification failed")
        || message.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")
    {
        return Error(format!(
            "cannot reach {host} over SSH: {message}; ev never accepts an unknown or changed host key: check the machine's key and add it to known_hosts, as by running ssh {host} once"
        ));
    }
    if message.contains("Permission denied (") {
        return Error(format!(
            "cannot log in to {host} over SSH: {message}; ev runs ssh without prompts: use a key from your agent or an IdentityFile in ~/.ssh/config"
        ));
    }
    if message.starts_with("ssh:")
        || message.contains("kex_exchange_identification")
        || message.contains("banner exchange")
        || message.contains("Connection closed by")
        || message.contains("Connection reset by")
    {
        return Error(format!("cannot reach {host} over SSH: {message}"));
    }
    error
}

#[cfg(test)]
mod tests;
