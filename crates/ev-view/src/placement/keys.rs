//! Repository identity for checkout placement, not organizational projects.

use crate::root::Entry;
use ev_client::SessionInfo;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

const PROJECT_PREFIX: &str = "\0project:";
const GENERAL_KEY: &str = "\0general";

/// The project a session belongs to: its repository's origin remote, or,
/// from servers that do not report one, the repository another session
/// in the same directory reports, or that directory.
pub(super) struct Keys(HashMap<String, String>);

impl Keys {
    pub(super) fn new(entries: &[Entry]) -> Self {
        // only the directories of sessions without a repository are
        // looked up, and most sessions report one.
        let wanted: HashSet<String> = entries
            .iter()
            .filter(|(_, s)| !s.general && Self::own(s).is_none())
            .map(|(_, s)| path_key(&s.cwd))
            .collect();
        if wanted.is_empty() {
            return Self(HashMap::new());
        }
        Self(
            entries
                .iter()
                .filter(|(_, s)| !s.general && !s.repo.is_empty())
                .map(|(_, s)| (path_key(&s.cwd), s))
                .filter(|(path, _)| wanted.contains(path))
                .map(|(path, s)| (path, s.repo.clone()))
                .collect(),
        )
    }

    /// The repository a session reports itself, if any.
    fn own(s: &SessionInfo) -> Option<&String> {
        s.workspace
            .as_ref()
            .map(|w| &w.repository)
            .filter(|r| !r.is_empty())
            .or(Some(&s.repo).filter(|r| !r.is_empty()))
    }

    pub(super) fn of(&self, s: &SessionInfo) -> String {
        self.key(s).into_owned()
    }

    /// The project of `s`, borrowed when the session names it.
    pub(super) fn key<'a>(&'a self, s: &'a SessionInfo) -> Cow<'a, str> {
        if let Some(id) = &s.project_id {
            return Cow::Owned(format!("{PROJECT_PREFIX}{id}"));
        }
        if s.general {
            return Cow::Borrowed(GENERAL_KEY);
        }
        if let Some(repo) = Self::own(s) {
            return Cow::Borrowed(repo);
        }
        let path = path_key(&s.cwd);
        match self.0.get(&path) {
            Some(repo) => Cow::Borrowed(repo),
            None => Cow::Owned(path),
        }
    }
}

/// A directory as the sidebar groups it, the same on every machine: the
/// home directory is `~` on macOS and Linux, and on macOS `/tmp` and
/// `/var` are links into `/private`, so both spellings name one project.
fn path_key(cwd: &str) -> String {
    let cwd = match cwd.trim_end_matches('/') {
        "" => cwd,
        trimmed => trimmed,
    };
    let cwd = match cwd.strip_prefix("/private") {
        Some(rest)
            if ["/tmp", "/var"].iter().any(|d| {
                rest.strip_prefix(d)
                    .is_some_and(|r| r.is_empty() || r.starts_with('/'))
            }) =>
        {
            rest
        }
        _ => cwd,
    };
    if let Some(rest) = cwd.strip_prefix("/root")
        && (rest.is_empty() || rest.starts_with('/'))
    {
        return format!("~{rest}");
    }
    for home in ["/Users/", "/home/"] {
        if let Some(rest) = cwd.strip_prefix(home) {
            let (user, rest) = rest.split_once('/').unwrap_or((rest, ""));
            if !user.is_empty() {
                let rest = rest.trim_end_matches('/');
                let mut key = String::with_capacity(rest.len() + 2);
                key.push('~');
                if !rest.is_empty() {
                    key.push('/');
                    key.push_str(rest);
                }
                return key;
            }
        }
    }
    cwd.to_string()
}
