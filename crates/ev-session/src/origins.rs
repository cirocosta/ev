//! A directory's repository origin, the answer of `git -C DIR config --get
//! remote.origin.url`, cached per directory. The answer is derived data:
//! the cache keeps it with a stamp of every input git reads for it and
//! reuses it only while each stamp matches; otherwise git runs again.
//!
//! git's inputs for this answer, and how each is validated:
//! - the server's environment, which git inherits (`HOME`,
//!   `XDG_CONFIG_HOME`, `PATH`, `GIT_*`): compared in full. A variable
//!   that moves the repository or its config, such as `GIT_DIR`, turns
//!   the cache off.
//! - the `git` binary `PATH` finds: a stamp of each candidate up to it.
//! - the physical directory, which git walks up from: `canonicalize`.
//! - in each ancestor, up to the root: the directory's owner and identity,
//!   and `.git` and `HEAD` (git's bare-repository probe). For each git
//!   directory found that way, from a `.git` directory, a `gitdir:` file,
//!   or a bare `HEAD`: its `HEAD`, `objects`, `refs`, `commondir`,
//!   `config`, and `config.worktree`, and the common directory's `config`,
//!   `objects`, and `refs`.
//! - the global files (`GIT_CONFIG_GLOBAL`, or the XDG file and
//!   `~/.gitconfig`) and the system file, whose path git reports.
//!
//! A file's stamp is its device, inode, mode, owner, size, and modification
//! and change times; a directory's leaves out size and times, which change
//! with entries that are stamped on their own. An include directive in any
//! config can name any file, so a directory whose config includes one is
//! never cached: it is remembered as including, and answered from one
//! listing of its config for as long as that listing names an include. Neither is an answer whose files changed while git ran,
//! or within `RACY` of it, when a later change could keep every stamp.
use std::{
    collections::HashMap,
    ffi::OsString,
    fs::{self, Metadata},
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

/// How close to a probe a file's change may be and still be trusted: a
/// coarse file clock can give a second change within one tick the same
/// times, so a stamp from such a tick does not prove the file unchanged.
const RACY: Duration = Duration::from_secs(2);
/// The directories kept; past it, the cache starts over.
const CAPACITY: usize = 1024;

pub(crate) struct Origins {
    entries: Mutex<HashMap<String, Arc<Entry>>>,
    /// Directories whose config had an include when last asked. Such a
    /// directory is never cached, so each lookup asks git: this only lets
    /// it ask once, for the origin and the includes together.
    including: Mutex<std::collections::HashSet<String>>,
    racy: Duration,
}

struct Entry {
    environment: Vec<(OsString, OsString)>,
    inputs: Inputs,
    /// The trimmed output of `git config --get`, if it found the key.
    origin: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct Inputs {
    directory: PathBuf,
    system: PathBuf,
    stamps: Vec<(PathBuf, Stamp)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stamp {
    /// A failed stat, by its error.
    Missing(Option<i32>, io::ErrorKind),
    Directory {
        dev: u64,
        ino: u64,
        mode: u32,
        uid: u32,
    },
    File {
        dev: u64,
        ino: u64,
        mode: u32,
        uid: u32,
        size: u64,
        modified: (i64, i64),
        changed: (i64, i64),
    },
}

impl Default for Origins {
    fn default() -> Self {
        Self::new(RACY)
    }
}

impl Origins {
    pub(crate) fn new(racy: Duration) -> Self {
        Self {
            entries: Mutex::default(),
            including: Mutex::default(),
            racy,
        }
    }

    /// The origin `git` reports for `cwd`, from the cache while every
    /// input it read is unchanged.
    pub(crate) fn origin(&self, cwd: &str) -> Option<String> {
        self.lookup(cwd).0
    }

    /// The origin, and whether it came from the cache.
    pub(crate) fn lookup(&self, cwd: &str) -> (Option<String>, bool) {
        let environment = environment();
        let cached = crate::lock(&self.entries).get(cwd).cloned();
        if let Some(entry) = cached
            && entry.environment == environment
            && inputs(cwd, &environment, &entry.inputs.system).as_ref() == Some(&entry.inputs)
        {
            return (entry.origin.clone(), true);
        }
        (self.discover(cwd, environment), false)
    }

    /// Ask git, and cache its answer when the inputs held still around it.
    fn discover(&self, cwd: &str, environment: Vec<(OsString, OsString)>) -> Option<String> {
        // a directory that had an include most likely still has: one git
        // then answers both. without one, the careful path below decides.
        if crate::lock(&self.including).contains(cwd) {
            match listed(cwd) {
                Some((true, origin)) => return origin,
                _ => {
                    crate::lock(&self.including).remove(cwd);
                }
            }
        }
        let begun = SystemTime::now();
        let stamped = system().and_then(|system| inputs(cwd, &environment, &system));
        let before = match stamped.as_ref().and_then(|_| listed(cwd)) {
            // remembered only when git listed an include: a listing that
            // fails is unknown, and stays on this path.
            Some((true, _)) => {
                let mut including = crate::lock(&self.including);
                if including.len() >= CAPACITY {
                    including.clear();
                }
                including.insert(cwd.to_owned());
                None
            }
            Some((false, _)) => stamped,
            None => None,
        };
        let (origin, settled) = fresh(cwd);
        let Some(before) = before else {
            return origin;
        };
        let after = inputs(cwd, &environment, &before.system);
        if settled
            && after.as_ref() == Some(&before)
            && !before
                .stamps
                .iter()
                .any(|(_, stamp)| stamp.racy(begun, self.racy))
        {
            let mut entries = crate::lock(&self.entries);
            if entries.len() >= CAPACITY {
                entries.clear();
            }
            entries.insert(
                cwd.to_owned(),
                Arc::new(Entry {
                    environment,
                    inputs: before,
                    origin: origin.clone(),
                }),
            );
        }
        origin
    }
}

/// The uncached answer, as a session's creation always asked for it, and
/// whether it is an answer at all rather than a failure to get one.
pub(crate) fn fresh(cwd: &str) -> (Option<String>, bool) {
    match Command::new("git")
        .args(["-C", cwd, "config", "--get", "remote.origin.url"])
        .output()
    {
        Ok(output) if output.status.success() => (
            Some(String::from_utf8_lossy(&output.stdout).trim().to_owned()),
            true,
        ),
        // 1: the key is not set.
        Ok(output) => (None, output.status.code() == Some(1)),
        Err(_) => (None, false),
    }
}

/// Whether git's config for `cwd` has an include directive, and the origin
/// it holds, from one listing; `None` when git gives no listing.
fn listed(cwd: &str) -> Option<(bool, Option<String>)> {
    let output = Command::new("git")
        .args(["-C", cwd, "config", "--list", "-z"])
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let (mut including, mut origin) = (false, None);
    // each entry is its name, a newline, and its value; the last one of a
    // name is the one `--get` answers.
    for entry in output.stdout.split(|byte| *byte == 0) {
        let (name, value) = match entry.iter().position(|byte| *byte == b'\n') {
            Some(at) => (&entry[..at], &entry[at + 1..]),
            None => (entry, &entry[entry.len()..]),
        };
        including |= include(name);
        if name == b"remote.origin.url" {
            origin = Some(String::from_utf8_lossy(value).trim().to_owned());
        }
    }
    Some((including, origin))
}

/// Whether a config name is an include directive.
fn include(name: &[u8]) -> bool {
    name == b"include.path" || (name.starts_with(b"includeif.") && name.ends_with(b".path"))
}

/// The system config file's path, as git reports it.
fn system() -> Option<PathBuf> {
    let output = Command::new("git")
        .args(["var", "GIT_CONFIG_SYSTEM"])
        .output()
        .ok()?;
    if output.status.success() {
        let path = String::from_utf8(output.stdout).ok()?;
        return Some(PathBuf::from(path.trim_end_matches('\n'))).filter(|path| path.is_absolute());
    }
    // git before 2.42 has no such variable: it names the file it reads, or
    // fails to read.
    let output = Command::new("git")
        .args(["config", "--system", "--list", "--show-origin"])
        .env("LC_ALL", "C")
        .output()
        .ok()?;
    let path = if output.status.success() {
        let stdout = String::from_utf8(output.stdout).ok()?;
        stdout
            .lines()
            .next()?
            .strip_prefix("file:")?
            .split('\t')
            .next()?
            .to_owned()
    } else {
        let stderr = String::from_utf8(output.stderr).ok()?;
        let rest = stderr.split_once("unable to read config file '")?.1;
        rest.split_once('\'')?.0.to_owned()
    };
    Some(PathBuf::from(path)).filter(|path| path.is_absolute())
}

fn environment() -> Vec<(OsString, OsString)> {
    let mut environment: Vec<_> = std::env::vars_os().collect();
    environment.sort();
    environment
}

/// Variables that move the repository, its objects, or the config file
/// `git config` reads; under any of them the inputs below are not git's.
const MOVES: [&str; 6] = [
    "GIT_DIR",
    "GIT_COMMON_DIR",
    "GIT_WORK_TREE",
    "GIT_CONFIG",
    "GIT_OBJECT_DIRECTORY",
    "GIT_NAMESPACE",
];

/// What git reads to answer for `cwd`, stamped; `None` when that set is
/// not known.
fn inputs(cwd: &str, environment: &[(OsString, OsString)], system: &Path) -> Option<Inputs> {
    let variable = |name: &str| {
        environment
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    };
    if MOVES.iter().any(|name| variable(name).is_some()) {
        return None;
    }
    let mut stamps = Stamps::default();
    // the binary `Command` runs, found on `PATH` as execvp finds it.
    let search = variable("PATH")?;
    let mut found = false;
    for directory in std::env::split_paths(&search) {
        if !directory.is_absolute() {
            return None;
        }
        if let Stamp::File { mode, .. } = stamps.follow(directory.join("git"))
            && mode & 0o111 != 0
        {
            found = true;
            break;
        }
    }
    if !found {
        return None;
    }
    if cfg!(target_os = "macos") {
        // /usr/bin/git runs the git of the selected developer directory.
        stamps.link(PathBuf::from("/var/db/xcode_select_link"));
    }
    stamps.follow(system.to_path_buf());
    if let Some(global) = variable("GIT_CONFIG_GLOBAL") {
        stamps.follow(PathBuf::from(global));
    } else {
        let home = variable("HOME")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from);
        let xdg = variable("XDG_CONFIG_HOME")
            .filter(|xdg| !xdg.is_empty())
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|home| home.join(".config")));
        if let Some(xdg) = xdg {
            stamps.follow(xdg.join("git/config"));
        }
        if let Some(home) = home {
            stamps.follow(home.join(".gitconfig"));
        }
    }
    let directory = fs::canonicalize(cwd).ok()?;
    for ancestor in directory.ancestors() {
        stamps.follow(ancestor.to_path_buf());
        let dot = ancestor.join(".git");
        match stamps.follow(dot.clone()) {
            Stamp::Directory { .. } => stamps.repository(&dot),
            Stamp::File { size, .. } if size <= SMALL => {
                if let Some(target) = gitfile(&dot) {
                    stamps.repository(&ancestor.join(target));
                }
            }
            _ => {}
        }
        if !matches!(stamps.link(ancestor.join("HEAD")), Stamp::Missing(..)) {
            stamps.repository(ancestor);
        }
    }
    Some(Inputs {
        directory,
        system: system.to_path_buf(),
        stamps: stamps.0,
    })
}

/// Pointer files git follows are this small; a larger one is stamped,
/// not read.
const SMALL: u64 = 64 << 10;

#[derive(Default)]
struct Stamps(Vec<(PathBuf, Stamp)>);
impl Stamps {
    /// Stamp `path`, following symlinks, as git's `stat` does.
    fn follow(&mut self, path: PathBuf) -> Stamp {
        let stamp = Stamp::of(fs::metadata(&path));
        self.0.push((path, stamp));
        stamp
    }

    /// Stamp `path` itself, as git's `lstat` of a `HEAD` does.
    fn link(&mut self, path: PathBuf) -> Stamp {
        let stamp = Stamp::of(fs::symlink_metadata(&path));
        self.0.push((path, stamp));
        stamp
    }

    /// Stamp what git reads of the git directory `gitdir`.
    fn repository(&mut self, gitdir: &Path) {
        self.follow(gitdir.to_path_buf());
        self.link(gitdir.join("HEAD"));
        for name in ["objects", "refs", "config", "config.worktree"] {
            self.follow(gitdir.join(name));
        }
        let commondir = gitdir.join("commondir");
        if let Stamp::File { size, .. } = self.follow(commondir.clone())
            && size <= SMALL
            && let Ok(text) = fs::read_to_string(&commondir)
        {
            let common = gitdir.join(text.trim_end_matches(['\n', '\r']));
            self.follow(common.clone());
            for name in ["config", "objects", "refs"] {
                self.follow(common.join(name));
            }
        }
    }
}

/// The target of a `gitdir:` file.
fn gitfile(path: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(path).ok()?;
    let target = text
        .strip_prefix("gitdir: ")?
        .trim_end_matches(['\n', '\r']);
    Some(PathBuf::from(target))
}

impl Stamp {
    fn of(metadata: io::Result<Metadata>) -> Self {
        match metadata {
            Err(error) => Self::Missing(error.raw_os_error(), error.kind()),
            Ok(metadata) if metadata.is_dir() => Self::Directory {
                dev: metadata.dev(),
                ino: metadata.ino(),
                mode: metadata.mode(),
                uid: metadata.uid(),
            },
            Ok(metadata) => Self::File {
                dev: metadata.dev(),
                ino: metadata.ino(),
                mode: metadata.mode(),
                uid: metadata.uid(),
                size: metadata.size(),
                modified: (metadata.mtime(), metadata.mtime_nsec()),
                changed: (metadata.ctime(), metadata.ctime_nsec()),
            },
        }
    }

    /// Whether the file changed too close to `begun` to trust its times.
    fn racy(&self, begun: SystemTime, margin: Duration) -> bool {
        let Self::File {
            modified, changed, ..
        } = self
        else {
            return false;
        };
        let Some(trusted) = begun
            .duration_since(SystemTime::UNIX_EPOCH)
            .ok()
            .and_then(|now| now.checked_sub(margin))
        else {
            return true;
        };
        [modified, changed].into_iter().any(|(seconds, nanos)| {
            let Ok(seconds) = u64::try_from(*seconds) else {
                return false;
            };
            Duration::new(seconds, u32::try_from(*nanos).unwrap_or(0)) >= trusted
        })
    }
}

/// Whether this test process may assert on caching: a developer's global
/// or system config with an include directive is, by design, never cached.
/// Outside the isolated child this reruns `test` in one with both files at
/// an empty file, requires it to pass, and returns false.
#[cfg(test)]
pub(crate) fn without_user_git_config(test: &str) -> bool {
    const ISOLATED: &str = "EV_TEST_GIT_ISOLATED";
    if std::env::var_os(ISOLATED).is_some() {
        return true;
    }
    // not /dev/null: any write to it anywhere moves its times on macOS,
    // so a cache stamping it would rightly miss under load.
    let empty = std::env::temp_dir().join(format!("ev-git-config-{}", crate::new_id()));
    fs::write(&empty, "").unwrap();
    // keep using the running binary if a concurrent build replaces its path.
    #[cfg(target_os = "linux")]
    let executable = PathBuf::from("/proc/self/exe");
    #[cfg(not(target_os = "linux"))]
    let executable = std::env::current_exe().unwrap();
    let output = Command::new(&executable)
        .args([test, "--exact", "--test-threads", "1"])
        .env(ISOLATED, "1")
        .env("GIT_CONFIG_GLOBAL", &empty)
        .env("GIT_CONFIG_SYSTEM", &empty)
        .output();
    fs::remove_file(&empty).unwrap();
    let output = output.unwrap_or_else(|error| {
        panic!(
            "could not run {test} using {}: {error}",
            executable.display()
        )
    });
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{test} in an isolated git config:\n{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn git(directory: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-C"])
            .arg(directory)
            .args(args)
            .output()
            .unwrap();
        assert!(status.status.success(), "git {args:?}: {status:?}");
    }

    /// Look `cwd` up; the answer must be git's own. Returns whether it
    /// came from the cache.
    fn check(origins: &Origins, cwd: &Path) -> bool {
        let cwd = cwd.to_str().unwrap();
        let (origin, hit) = origins.lookup(cwd);
        assert_eq!(origin, fresh(cwd).0, "{cwd}");
        hit
    }

    /// Back-date a file so a same-size rewrite in the same clock tick
    /// still changes its stamp; `RACY` covers that in production.
    fn age(path: &Path) {
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(3600))
            .unwrap();
    }

    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("ev-origins-{}", crate::new_id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn answers_match_git_and_every_change_is_seen() {
        if !without_user_git_config("origins::tests::answers_match_git_and_every_change_is_seen") {
            return;
        }
        let root = Scratch::new();
        let repo = root.path().join("repo");
        let sub = repo.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let origins = Origins::new(Duration::ZERO);
        // no repository yet, then one appears above the directory.
        assert!(!check(&origins, &sub));
        assert!(check(&origins, &sub));
        git(&repo, &["init", "-q"]);
        assert!(!check(&origins, &sub));
        git(
            &repo,
            &["remote", "add", "origin", "https://a.example/one.git"],
        );
        assert!(!check(&origins, &sub));
        assert!(check(&origins, &sub));
        // a same-size edit in place keeps the inode and the size.
        let config = repo.join(".git/config");
        age(&config);
        assert!(!check(&origins, &sub));
        assert!(check(&origins, &sub));
        let text = fs::read_to_string(&config).unwrap();
        fs::write(&config, text.replace("one.git", "two.git")).unwrap();
        assert!(!check(&origins, &sub));
        assert_eq!(
            origins.origin(sub.to_str().unwrap()).as_deref(),
            Some("https://a.example/two.git")
        );
        // a linked worktree reads the common config through its gitdir.
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "x"]);
        let tree = root.path().join("tree");
        git(&repo, &["worktree", "add", "-q", tree.to_str().unwrap()]);
        assert!(!check(&origins, &tree));
        assert!(check(&origins, &tree));
        git(
            &tree,
            &["remote", "set-url", "origin", "https://a.example/three.git"],
        );
        assert!(!check(&origins, &tree));
        assert_eq!(
            origins.origin(tree.to_str().unwrap()).as_deref(),
            Some("https://a.example/three.git")
        );
        // the worktree changed the config both share.
        assert!(!check(&origins, &sub));
        // a repository nearer the directory takes over.
        git(&sub, &["init", "-q"]);
        assert!(!check(&origins, &sub));
        assert!(check(&origins, &sub));
        fs::remove_dir_all(sub.join(".git")).unwrap();
        assert!(!check(&origins, &sub));
    }

    #[test]
    fn includes_and_recent_changes_are_never_cached() {
        // the last step expects a hit, which a user's own include denies.
        if !without_user_git_config("origins::tests::includes_and_recent_changes_are_never_cached")
        {
            return;
        }
        let root = Scratch::new();
        let repo = root.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        git(
            &repo,
            &["remote", "add", "origin", "https://a.example/one.git"],
        );
        // a file changed within the margin may change again unseen.
        let origins = Origins::new(Duration::from_secs(3600));
        assert!(!check(&origins, &repo));
        assert!(!check(&origins, &repo));
        let origins = Origins::new(Duration::ZERO);
        // an include can name any file, existing or not.
        let other = root.path().join("other.cfg");
        git(&repo, &["config", "include.path", other.to_str().unwrap()]);
        assert!(!check(&origins, &repo));
        fs::write(
            &other,
            "[remote \"origin\"]\n\turl = https://a.example/two.git\n",
        )
        .unwrap();
        assert!(!check(&origins, &repo));
        assert_eq!(
            origins.origin(repo.to_str().unwrap()).as_deref(),
            Some("https://a.example/two.git")
        );
        // without the include, the directory is cached again.
        git(&repo, &["config", "--unset", "include.path"]);
        assert!(!check(&origins, &repo));
        assert!(check(&origins, &repo));
    }
}
