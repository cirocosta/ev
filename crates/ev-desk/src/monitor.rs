//! A detached window for one pull request.
//!
//! The window is an ordinary Desk on the server of `$EV_STATE`, started from
//! a target instead of the workbench: it opens the pull request's reader and
//! keeps no presentation records, opens no settings file, and starts no
//! dictation host. Its instance key names the target, so a second launch for
//! the same pull request reaches the window that already reads it, while
//! another target gets another window, and, started through Launch Services,
//! another app instance.
//!
//! The target crosses processes as plain fields: the machine, the absolute
//! checkout root, the expected GitHub repository, and the number. Nothing
//! process-local (a route, a client, a credential) is serialized, and the
//! root of another machine is never resolved on this one.

use ev_protocol::git_review::GitHubRepository;

/// The field separator of [`Monitor::key_tag`]: no field a caller may name
/// contains it, so two targets cannot join into the same tag.
const SEPARATOR: char = '\u{1f}';

/// Which pull request a monitoring window reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Monitor {
    machine: String,
    root: String,
    owner: String,
    name: String,
    number: u64,
}

impl Monitor {
    /// Reads a target from the four values the command line and the handoff
    /// carry. `machine` is empty for this machine; `root` is the absolute
    /// checkout root as the machine sees it.
    pub fn new(machine: &str, root: &str, repository: &str, number: u64) -> Result<Self, String> {
        if machine.chars().any(char::is_control) {
            return Err("the machine name has a control character".into());
        }
        // a trailing slash would make one directory into two targets, and
        // the root is never resolved here: it may be another machine's.
        let root = match root.strip_suffix('/') {
            Some("") | None => root,
            Some(without) => without,
        };
        if root.is_empty() || !root.starts_with('/') {
            return Err(format!("the checkout root must be absolute: {root:?}"));
        }
        if root.chars().any(char::is_control) {
            return Err("the checkout root has a control character".into());
        }
        let (owner, name) = repository
            .split_once('/')
            .ok_or_else(|| format!("the repository must be OWNER/NAME: {repository:?}"))?;
        for part in [owner, name] {
            if part.is_empty()
                || part
                    .chars()
                    .any(|c| c == '/' || c.is_whitespace() || c.is_control())
            {
                return Err(format!("the repository must be OWNER/NAME: {repository:?}"));
            }
        }
        if number == 0 {
            return Err("a pull request number starts at 1".into());
        }
        Ok(Self {
            machine: machine.to_owned(),
            root: root.to_owned(),
            owner: owner.to_owned(),
            name: name.to_owned(),
            number,
        })
    }

    /// The same target from a handoff, whose fields the sender validated.
    /// A hand-built request only has to compare: an invalid one is simply
    /// not this window's target.
    pub(crate) fn from_fields(
        machine: String,
        root: String,
        owner: String,
        name: String,
        number: u64,
    ) -> Self {
        Self {
            machine,
            root,
            owner,
            name,
            number,
        }
    }

    /// The machine the checkout is on; empty is this machine.
    pub fn machine(&self) -> &str {
        &self.machine
    }

    /// The absolute checkout root, as that machine sees it.
    pub fn root(&self) -> &str {
        &self.root
    }

    /// The pull request number.
    pub fn number(&self) -> u64 {
        self.number
    }

    /// The expected repository as `OWNER/NAME`.
    pub fn repository(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }

    /// The expected repository, as the pull reader's target wants it. It
    /// names no host, so the host the checkout reports cannot contradict it.
    pub fn expected(&self) -> GitHubRepository {
        GitHubRepository {
            web_url: String::new(),
            owner: self.owner.clone(),
            name: self.name.clone(),
        }
    }

    /// Whether a handoff names this window's target exactly: the same
    /// machine, checkout root and number, in the same repository. The
    /// instance key already separates targets; this is the full check the
    /// window makes before it treats a request as its own.
    pub fn names(&self, machine: &str, root: &str, repository: &str, number: u64) -> bool {
        let Some((owner, name)) = repository.split_once('/') else {
            return false;
        };
        self.machine == machine
            && self.root == root
            && self.owner.eq_ignore_ascii_case(owner)
            && self.name.eq_ignore_ascii_case(name)
            && self.number == number
    }

    /// The target's part of the instance key: one value per field, so that
    /// no two targets share bytes, and a repository's case, which GitHub
    /// does not distinguish, does not make a second window.
    pub(crate) fn key_tag(&self) -> String {
        let (owner, name) = (
            self.owner.to_ascii_lowercase(),
            self.name.to_ascii_lowercase(),
        );
        format!(
            "{}{SEPARATOR}{}{SEPARATOR}{owner}{SEPARATOR}{name}{SEPARATOR}{}",
            self.machine, self.root, self.number
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> Monitor {
        Monitor::new("", "/src/ev", "Example/Ev", 42).expect("target")
    }

    #[test]
    fn a_target_keeps_the_root_it_was_given() {
        assert_eq!(target().root(), "/src/ev");
        // a trailing slash is the same directory, not another target.
        assert_eq!(
            Monitor::new("", "/src/ev/", "example/ev", 42)
                .expect("target")
                .root(),
            "/src/ev"
        );
        assert_eq!(
            Monitor::new("", "/", "example/ev", 42)
                .expect("root")
                .root(),
            "/"
        );
        // another machine's root is kept as text: it is never resolved here.
        let remote = Monitor::new("ssh:beta", "/srv/work/../ev", "example/ev", 42).expect("target");
        assert_eq!(remote.root(), "/srv/work/../ev");
    }

    #[test]
    fn a_target_names_its_pull_request_exactly() {
        let target = target();
        assert!(target.names("", "/src/ev", "example/ev", 42));
        // GitHub does not distinguish the case of a repository.
        assert!(target.names("", "/src/ev", "EXAMPLE/EV", 42));
        for (machine, root, repository, number) in [
            ("alpha", "/src/ev", "example/ev", 42),
            ("", "/src/other", "example/ev", 42),
            ("", "/src/ev", "example/other", 42),
            ("", "/src/ev", "other/ev", 42),
            ("", "/src/ev", "example/ev", 43),
            ("", "/src/ev", "example", 42),
        ] {
            assert!(
                !target.names(machine, root, repository, number),
                "{machine:?} {root:?} {repository:?} #{number} is not {target:?}"
            );
        }
    }

    #[test]
    fn a_tag_separates_every_field() {
        let a = Monitor::new("", "/a", "b/c", 4).expect("target");
        let tags = [
            a.key_tag(),
            Monitor::new("x", "/a", "b/c", 4).expect("target").key_tag(),
            Monitor::new("", "/ab", "b/c", 4).expect("target").key_tag(),
            Monitor::new("", "/a", "b/cd", 4).expect("target").key_tag(),
            Monitor::new("", "/a", "b/c", 44).expect("target").key_tag(),
        ];
        let unique: std::collections::HashSet<_> = tags.iter().collect();
        assert_eq!(unique.len(), tags.len());
        // a repository's case is the same target.
        assert_eq!(
            a.key_tag(),
            Monitor::new("", "/a", "B/C", 4).expect("target").key_tag()
        );
    }

    #[test]
    fn bad_targets_are_refused() {
        for (machine, root, repository, number) in [
            ("", "src/ev", "example/ev", 42),
            ("", "", "example/ev", 42),
            ("", "/src/ev", "example", 42),
            ("", "/src/ev", "example/", 42),
            ("", "/src/ev", "/ev", 42),
            ("", "/src/ev", "example/e v", 42),
            ("", "/src/ev", "example/ev", 0),
            ("al\npha", "/src/ev", "example/ev", 42),
        ] {
            assert!(
                Monitor::new(machine, root, repository, number).is_err(),
                "{machine:?} {root:?} {repository:?} #{number}"
            );
        }
    }
}
