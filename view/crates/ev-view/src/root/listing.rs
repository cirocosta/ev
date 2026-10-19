//! The window's listing of every machine as the sidebar reads it: the
//! sessions newest first, their projects, their subagents, and where
//! each sits.

use std::collections::{HashMap, HashSet};

use ev_client::{SESSION_CLOSED, SESSION_RUNNING, SessionInfo};

use super::Key;
use crate::crumbs::{Crumb, Trail};
use crate::feed::MachineSessions;
use crate::session::short;

/// A session and the name of the machine that lists it.
pub(crate) type Entry<'a> = (&'a str, &'a SessionInfo);

/// The sessions of every machine that could be listed, most recently
/// updated first.
pub(crate) fn entries(machines: &[MachineSessions]) -> Vec<Entry<'_>> {
    let mut all: Vec<Entry> = machines
        .iter()
        .filter_map(|m| Some((m.server.machine.as_str(), m.sessions.as_ref().ok()?)))
        .flat_map(|(machine, sessions)| sessions.iter().map(move |s| (machine, s)))
        .collect();
    // ties break by machine and id, so equal times keep one order.
    all.sort_by(|(am, a), (bm, b)| {
        b.updated
            .cmp(&a.updated)
            .then_with(|| am.cmp(bm))
            .then_with(|| a.id.cmp(&b.id))
    });
    all
}

/// The listed session `key` names.
pub(super) fn listed<'a>(
    machines: &'a [MachineSessions],
    (machine, id): &Key,
) -> Option<&'a SessionInfo> {
    machines
        .iter()
        .filter(|m| m.server.machine == *machine)
        .filter_map(|m| m.sessions.as_ref().ok())
        .flatten()
        .find(|s| s.id == *id)
}

/// Whether `child` is a subagent session that `parent` started. Session
/// ids are random, so the id alone finds the parent: the link's machine
/// is empty from older servers, and names this machine differently
/// without Tailscale.
pub(super) fn is_child((_, child): Entry, (_, parent): Entry) -> bool {
    child
        .parent
        .as_ref()
        .is_some_and(|link| link.session == parent.id)
}

/// Splits sessions into those shown at the top, and subagent sessions
/// whose parent is listed, which show under it.
pub(super) fn nest<'a>(entries: &[Entry<'a>]) -> (Vec<Entry<'a>>, Vec<Entry<'a>>) {
    entries
        .iter()
        .copied()
        .partition(|&e| !entries.iter().any(|&p| is_child(e, p)))
}

/// What a machine is doing in a few characters, such as
/// `2 running, 1 shell`; empty when nothing runs or keeps a shell. What
/// waits shows as a blue count beside it.
pub(super) fn activity(sessions: &[SessionInfo]) -> String {
    let running = sessions
        .iter()
        .filter(|s| s.status == SESSION_RUNNING)
        .count();
    let shells = open_shells(sessions);
    [(running, "running"), (shells, shells_noun(shells))]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, name)| format!("{n} {name}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// How many shells the sessions that are still open keep.
pub(super) fn open_shells(sessions: &[SessionInfo]) -> usize {
    sessions
        .iter()
        .filter(|s| !archived(s))
        .map(|s| s.shells as usize)
        .sum()
}

pub(super) fn shells_noun(n: usize) -> &'static str {
    if n == 1 { "shell" } else { "shells" }
}

/// One machine's sessions by project, named as the sidebar names them.
pub fn machine_projects<'a>(
    machine: &'a str,
    sessions: &'a [SessionInfo],
) -> Vec<(String, Vec<&'a SessionInfo>)> {
    let all: Vec<Entry> = sessions.iter().map(|s| (machine, s)).collect();
    let keys = Keys::new(&all);
    by_project(&all, &keys)
        .into_iter()
        .map(|(key, members)| {
            (
                project_name(&key),
                members.into_iter().map(|(_, s)| s).collect(),
            )
        })
        .collect()
}

/// Whether a session is archived: closed sessions leave the sidebar
/// until the reader asks to see them.
pub(crate) fn archived(s: &SessionInfo) -> bool {
    s.status == SESSION_CLOSED
}

/// A place in a list of projects: a project, or the row that shows the
/// archived projects after it.
pub(super) enum Slot<'a> {
    Project(String, Vec<Entry<'a>>),
    Archived(usize),
}

/// Projects with a live session, then a row for those whose sessions
/// all closed, and those projects when `shown`.
pub(super) fn project_slots<'a>(
    groups: Vec<(String, Vec<Entry<'a>>)>,
    shown: bool,
    configured: &HashSet<String>,
) -> Vec<Slot<'a>> {
    let (live, gone): (Vec<_>, Vec<_>) = groups.into_iter().partition(|(key, members)| {
        configured.contains(key) || members.is_empty() || members.iter().any(|e| !archived(e.1))
    });
    let mut out: Vec<Slot> = live.into_iter().map(|(k, m)| Slot::Project(k, m)).collect();
    if !gone.is_empty() {
        out.push(Slot::Archived(gone.len()));
    }
    if shown {
        out.extend(gone.into_iter().map(|(k, m)| Slot::Project(k, m)));
    }
    out
}

/// Where a project's new sessions start: where its newest live session
/// runs, or its newest one once all closed. Members come newest first.
pub(super) fn newest<'a>(members: &[Entry<'a>]) -> Entry<'a> {
    members
        .iter()
        .copied()
        .find(|e| !archived(e.1))
        .unwrap_or(members[0])
}

/// What a project's header counts: its live sessions, or all of them
/// once every one closed.
pub(super) fn live_count(members: &[Entry]) -> usize {
    match members.iter().filter(|e| !archived(e.1)).count() {
        0 => members.len(),
        n => n,
    }
}

/// Sessions grouped by project, in the order given.
pub(super) fn by_project<'a>(sessions: &[Entry<'a>], keys: &Keys) -> Vec<(String, Vec<Entry<'a>>)> {
    let mut groups: Vec<(String, Vec<Entry>)> = Vec::new();
    for &entry in sessions {
        let key = keys.of(entry);
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, members)) => members.push(entry),
            None => groups.push((key, vec![entry])),
        }
    }
    groups
}

/// Catalog keys supplement real sessions; no synthetic session stands for a project.
pub(super) fn configured_groups<'a>(
    sessions: &[Entry<'a>],
    keys: &Keys,
    machines: &[MachineSessions],
    machine: Option<&str>,
) -> (Vec<(String, Vec<Entry<'a>>)>, HashSet<String>) {
    let mut groups = by_project(sessions, keys);
    let configured: HashSet<String> = machines
        .iter()
        .filter(|m| machine.is_none_or(|name| name == m.server.machine))
        .flat_map(|m| {
            m.projects
                .iter()
                .flatten()
                .map(|p| p.repository_key.clone())
        })
        .collect();
    let mut missing: Vec<_> = configured
        .iter()
        .filter(|key| !groups.iter().any(|(k, _)| k == *key))
        .cloned()
        .collect();
    missing.sort();
    groups.extend(missing.into_iter().map(|key| (key, Vec::new())));
    (groups, configured)
}

/// The project a session belongs to: its repository's origin remote, or,
/// from servers that do not report one, the repository another session
/// in the same directory reports, or that directory.
pub const NO_PROJECT: &str = "ev:no-project";

pub(crate) struct Keys {
    repositories: HashMap<String, String>,
    empty_paths: HashSet<(String, String)>,
}

impl Keys {
    pub(crate) fn new(entries: &[Entry]) -> Self {
        let repositories = entries
            .iter()
            .filter(|(_, s)| !s.repo.is_empty())
            .map(|(_, s)| (path_key(&s.cwd), s.repo.clone()))
            .collect();
        let empty_paths = entries
            .iter()
            .filter(|(_, s)| {
                s.workspace
                    .as_ref()
                    .is_some_and(|w| w.materialization == "empty-v1")
            })
            .map(|(machine, s)| (machine.to_string(), path_key(&s.cwd)))
            .collect();
        Self {
            repositories,
            empty_paths,
        }
    }

    pub(crate) fn of(&self, (machine, s): Entry) -> String {
        if s.workspace
            .as_ref()
            .is_some_and(|w| w.materialization == "empty-v1")
        {
            return NO_PROJECT.into();
        }
        if let Some(w) = s.workspace.as_ref().filter(|w| !w.repository.is_empty()) {
            return w.repository.clone();
        }
        let path = path_key(&s.cwd);
        if self
            .empty_paths
            .contains(&(machine.to_string(), path.clone()))
        {
            return NO_PROJECT.into();
        }
        if !s.repo.is_empty() {
            return s.repo.clone();
        }
        self.repositories.get(&path).cloned().unwrap_or(path)
    }
}

/// Where the session `(machine, id)` sits: the project of its outermost
/// listed parent, as the sidebar files it there, and each parent by its
/// label, title, or id. A parent that no machine lists ends the path.
pub(super) fn trail(
    all: &[Entry],
    keys: &Keys,
    (machine, id): (&str, &str),
    local: Option<&str>,
) -> Trail {
    let current = all
        .iter()
        .copied()
        .find(|(m, s)| *m == machine && s.id == id);
    let mut parents = Vec::new();
    let mut top = current;
    let mut seen = HashSet::from([id.to_string()]);
    while let Some((child_machine, child)) = top {
        let Some(link) = &child.parent else { break };
        // a cycle of links would never end.
        if !seen.insert(link.session.clone()) {
            break;
        }
        let Some(parent) = all.iter().copied().find(|(_, s)| s.id == link.session) else {
            let machine = if link.machine.is_empty() {
                child_machine
            } else {
                &link.machine
            };
            parents.push(Crumb {
                machine: machine.to_string(),
                id: link.session.clone(),
                label: short(&link.session).to_string(),
            });
            break;
        };
        parents.push(Crumb {
            machine: parent.0.to_string(),
            id: parent.1.id.clone(),
            label: crumb_label(parent.1),
        });
        top = Some(parent);
    }
    parents.reverse();
    Trail {
        project: top.map(|entry| {
            let key = keys.of(entry);
            let name = project_name(&key);
            (key, name)
        }),
        parents,
        machine: local
            .filter(|local| *local != machine)
            .map(|_| machine.to_string()),
    }
}

/// A session as a crumb names it: by the title a person set, its label,
/// its first line, or its id.
fn crumb_label(s: &SessionInfo) -> String {
    match s.display_title() {
        title if !title.trim().is_empty() => title.to_string(),
        _ => short(&s.id).to_string(),
    }
}

/// A directory as the sidebar groups it, the same on every machine: the
/// home directory is `~` on macOS and Linux, and on macOS `/tmp` and
/// `/var` are links into `/private`, so both spellings name one project.
pub(super) fn path_key(cwd: &str) -> String {
    let cwd = match cwd.trim_end_matches('/') {
        "" => cwd,
        trimmed => trimmed,
    };
    let cwd = match cwd.strip_prefix("/private") {
        Some(rest)
            if ["/tmp", "/var"]
                .iter()
                .any(|d| rest == *d || rest.starts_with(&format!("{d}/"))) =>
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
                return format!("~/{rest}").trim_end_matches('/').to_string();
            }
        }
    }
    cwd.to_string()
}

/// A project by the last two parts of its key, such as `cirocosta/ev`.
pub fn project_name(key: &str) -> String {
    if key == NO_PROJECT {
        return "No project".into();
    }
    let parts: Vec<&str> = key.trim_end_matches('/').rsplit('/').take(2).collect();
    match parts.as_slice() {
        [name, parent] if !parent.is_empty() => format!("{parent}/{name}"),
        [name, ..] if !name.is_empty() => (*name).to_string(),
        _ => key.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, cwd: &str, repo: &str, parent: Option<(&str, &str)>) -> SessionInfo {
        SessionInfo {
            workspace: None,
            provisioning: None,
            id: id.into(),
            cwd: cwd.into(),
            title: String::new(),
            status: "idle".into(),
            updated: chrono::Utc::now().fixed_offset(),
            controller: String::new(),
            shells: 0,
            parent: parent.map(|(machine, session)| ev_protocol::Parent {
                session: session.into(),
                machine: machine.into(),
                call: String::new(),
            }),
            repo: repo.into(),
            label: None,
            meta: None,
            plan: None,
            model: String::new(),
            effort: String::new(),
            turn: String::new(),
            activity: String::new(),
            started: None,
            ended: None,
            approval: None,
            question: None,
            jev: None,
            routine: None,
            goal: None,
        }
    }

    #[test]
    fn empty_workspaces_and_same_volume_sessions_share_no_project_group() {
        let mut first = session("one", "/managed/workspaces/one", "", None);
        first.workspace = Some(ev_protocol::WorkspaceIntent {
            materialization: "empty-v1".into(),
            ..Default::default()
        });
        let derived = session("derived", &first.cwd, "", None);
        let mut second = first.clone();
        second.id = "two".into();
        second.cwd = "/managed/workspaces/two".into();
        let all = vec![("mac", &first), ("mac", &derived), ("mac", &second)];
        let keys = Keys::new(&all);
        for &entry in &all {
            assert_eq!(keys.of(entry), NO_PROJECT);
        }
        assert_eq!(project_name(NO_PROJECT), "No project");
        assert_eq!(by_project(&all, &keys).len(), 1);
        let legacy = session("old", "/unmanaged", "", None);
        assert_eq!(keys.of(("mac", &legacy)), "/unmanaged");
    }

    #[test]
    fn empty_inheritance_is_machine_scoped_and_preserves_git_workspaces() {
        let mut empty = session("empty", "/private/tmp/volume", "", None);
        empty.workspace = Some(ev_protocol::WorkspaceIntent {
            materialization: "empty-v1".into(),
            ..Default::default()
        });
        let derived = session("derived", "/tmp/volume/", "", None);
        let remote = session("remote", "/tmp/volume", "host/repo", None);
        let mut git = session("git", "/tmp/volume", "", None);
        git.workspace = Some(ev_protocol::WorkspaceIntent {
            materialization: "git-v1".into(),
            repository: "host/explicit".into(),
            ..Default::default()
        });
        let all = [
            ("mac", &empty),
            ("mac", &derived),
            ("xps", &remote),
            ("mac", &git),
        ];
        let keys = Keys::new(&all);
        assert_eq!(keys.of(("mac", &derived)), NO_PROJECT);
        assert_eq!(keys.of(("xps", &remote)), "host/repo");
        assert_eq!(keys.of(("mac", &git)), "host/explicit");
    }

    #[test]
    fn configured_empty_and_closed_groups_are_not_archived() {
        let mut machines = crate::root::fixture::listing(std::iter::empty());
        let target = |alias: &str, repo: &str| ev_client::ConfiguredProject {
            alias: alias.into(),
            repository: format!("https://{repo}"),
            base_branch: "main".into(),
            repository_key: repo.into(),
            endpoint_hash: "hash".into(),
        };
        machines[0].projects = Ok(vec![target("one", "host/repo"), target("two", "host/repo")]);
        let mut other = machines[0].clone();
        other.server.machine = "other".into();
        other.projects = Ok(vec![
            target("remote", "host/repo"),
            target("one", "host/different"),
        ]);
        machines.push(other);
        let all = entries(&machines);
        let (groups, configured) = configured_groups(&all, &Keys::new(&all), &machines, None);
        assert_eq!(groups.len(), 2, "aliases never define repository identity");
        let slots = project_slots(groups, false, &configured);
        assert_eq!(slots.len(), 2);
        assert!(
            slots
                .iter()
                .all(|s| matches!(s, Slot::Project(_, members) if members.is_empty()))
        );
        let mut closed = session("closed", "/w", "host/repo", None);
        closed.status = "closed".into();
        let groups = vec![("host/repo".into(), vec![("mac", &closed)])];
        assert!(matches!(
            &project_slots(groups, false, &configured)[0],
            Slot::Project(_, _)
        ));
    }

    #[test]
    fn activity_counts_shells() {
        let mut running = session("a", "/w", "", None);
        running.status = "running".into();
        running.shells = 1;
        let mut idle = session("b", "/w", "", None);
        idle.shells = 1;
        let mut closed = session("c", "/w", "", None);
        closed.status = "closed".into();
        closed.shells = 3;
        assert_eq!(activity(&[running, idle, closed]), "1 running, 2 shells");
        assert_eq!(activity(&[session("d", "/w", "", None)]), "");
    }

    #[test]
    fn path_keys_match_across_machines() {
        assert_eq!(path_key("/Users/x/workspace/ev"), "~/workspace/ev");
        assert_eq!(path_key("/home/x/workspace/ev"), "~/workspace/ev");
        assert_eq!(path_key("/root/workspace/ev/"), "~/workspace/ev");
        assert_eq!(path_key("/home/x"), "~");
        assert_eq!(path_key("/root"), "~");
        assert_eq!(path_key("/rootfs/ev"), "/rootfs/ev");
        assert_eq!(path_key("/Users/"), "/Users");
        assert_eq!(path_key("/private/tmp/ev-live"), "/tmp/ev-live");
        assert_eq!(path_key("/private/var"), "/var");
        assert_eq!(path_key("/private/tmpfoo"), "/private/tmpfoo");
        assert_eq!(
            project_name(&path_key("/home/x/workspace/ev")),
            "workspace/ev"
        );
        assert_eq!(project_name("github.com/cirocosta/ev"), "cirocosta/ev");
    }

    #[test]
    fn repos_name_projects() {
        let mac = session("a", "/Users/x/w/ev", "github.com/c/ev", None);
        let workspace = session("b", "/Users/x/.agi/ws/one", "github.com/c/ev", None);
        let old = session("c", "/home/x/w/ev", "", None);
        let other = session("d", "/home/x/w/dev", "", None);
        let all = [
            ("mac", &mac),
            ("mac", &workspace),
            ("xps", &old),
            ("xps", &other),
        ];
        let keys = Keys::new(&all);
        let groups = by_project(&all, &keys);
        let names: Vec<(&str, usize)> = groups.iter().map(|(k, m)| (k.as_str(), m.len())).collect();
        assert_eq!(names, [("github.com/c/ev", 3), ("~/w/dev", 1)]);
    }

    #[test]
    fn subagents_nest_across_machines() {
        let parent = session("p", "/Users/x/ev", "", None);
        let here = session("h", "/Users/x/ev", "", Some(("mac", "p")));
        let away = session("a", "/home/x/ev", "", Some(("", "p")));
        let stray = session("s", "/home/x/ev", "", Some(("gcp", "q")));
        let all = [
            ("mac", &parent),
            ("mac", &here),
            ("xps", &away),
            ("xps", &stray),
        ];
        let (top, children) = nest(&all);
        let ids = |e: &[Entry]| e.iter().map(|(_, s)| s.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&top), ["p", "s"]);
        assert_eq!(ids(&children), ["h", "a"]);
    }

    #[test]
    fn trails_climb_parents_across_machines() {
        let mut root = session("r", "/Users/x/ev", "github.com/c/ev", None);
        root.title = "Implement planned feature\nmore".into();
        let mut mid = session("m", "/home/x/ev", "", Some(("mac", "r")));
        mid.label = Some(ev_client::Label {
            title: "Review design".into(),
            ..Default::default()
        });
        let leaf = session("l", "/home/x/other", "", Some(("", "m")));
        let all = [("xps", &leaf), ("xps", &mid), ("mac", &root)];
        let keys = Keys::new(&all);
        let t = trail(&all, &keys, ("xps", "l"), Some("mac"));
        assert_eq!(
            t.project,
            Some(("github.com/c/ev".into(), "c/ev".into())),
            "the outermost parent names the project"
        );
        let labels: Vec<(&str, &str)> = t
            .parents
            .iter()
            .map(|p| (p.machine.as_str(), p.label.as_str()))
            .collect();
        assert_eq!(
            labels,
            [
                ("mac", "Implement planned feature"),
                ("xps", "Review design")
            ]
        );
        assert_eq!(t.machine.as_deref(), Some("xps"));
        let top = trail(&all, &keys, ("mac", "r"), Some("mac"));
        assert!(top.parents.is_empty() && top.machine.is_none());
    }

    #[test]
    fn trails_stop_at_missing_parents() {
        let lost = session(
            "abcdef0123456789",
            "/w/ev",
            "",
            Some(("gcp", "fedcba9876543210")),
        );
        let all = [("mac", &lost)];
        let t = trail(&all, &Keys::new(&all), ("mac", "abcdef0123456789"), None);
        assert_eq!(
            t.parents,
            [Crumb {
                machine: "gcp".into(),
                id: "fedcba9876543210".into(),
                label: "fedcba987654".into(),
            }]
        );
        assert_eq!(t.project.map(|p| p.1).as_deref(), Some("w/ev"));
        assert!(t.machine.is_none(), "no local machine, no tag");

        // a session no machine lists has no path yet.
        assert_eq!(
            trail(&all, &Keys::new(&all), ("mac", "x"), None),
            Trail::default()
        );

        let a = session("a", "/w", "", Some(("", "b")));
        let b = session("b", "/w", "", Some(("", "a")));
        let all = [("mac", &a), ("mac", &b)];
        let t = trail(&all, &Keys::new(&all), ("mac", "a"), None);
        assert_eq!(t.parents.len(), 1, "a cycle of links ends");
    }
}
