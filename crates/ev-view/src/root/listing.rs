//! The window's listing of every machine as the sidebar reads it: the
//! sessions newest first, their projects, their subagents, and where
//! each sits.

use std::borrow::Cow;
use std::collections::HashSet;

use ev_client::{SESSION_CLOSED, SESSION_RUNNING, SessionInfo};

use super::Key;
use crate::crumbs::{Crumb, Trail};
use crate::feed::MachineSessions;
use crate::session::short;

pub(crate) const PROJECT_PREFIX: &str = "\0project:";

pub(crate) const GENERAL_KEY: &str = "\0general";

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

/// Sidebar conversations stay newest-created first, regardless of activity.
/// Older servers omit creation time; those entries keep a stable machine/id order.
/// The sort is stable, so duplicate listings keep one order in every caller.
pub(super) fn sort_created(all: &mut [Entry]) {
    all.sort_by(|(am, a), (bm, b)| {
        b.created
            .cmp(&a.created)
            .then_with(|| am.cmp(bm))
            .then_with(|| a.id.cmp(&b.id))
    });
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

/// What a machine is doing in a few characters, such as
/// `2 running, 1 shell`; empty when nothing runs or keeps a shell. What
/// waits shows as a blue count beside it.
pub(super) fn activity(sessions: &[SessionInfo]) -> String {
    let running = sessions
        .iter()
        .filter(|s| s.status == SESSION_RUNNING)
        .count();
    let shells = open_shells(sessions);
    match (running, shells) {
        (0, 0) => String::new(),
        (0, n) => format!("{n} {}", shells_noun(n)),
        (n, 0) => format!("{n} running"),
        (n, m) => format!("{n} running, {m} {}", shells_noun(m)),
    }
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

/// One page grouped by explicit project association.
pub fn machine_projects<'a>(
    machine: &'a str,
    sessions: &'a [SessionInfo],
    page: &[&'a SessionInfo],
    projects: &[ev_client::WorkProject],
) -> Vec<(String, Vec<&'a SessionInfo>)> {
    let all: Vec<Entry> = sessions.iter().map(|s| (machine, s)).collect();
    let keys = Keys::new(&all);
    let page: Vec<Entry> = page.iter().map(|&s| (machine, s)).collect();
    by_project(&page, &keys)
        .into_iter()
        .map(|(key, members)| {
            (
                key.strip_prefix(PROJECT_PREFIX)
                    .and_then(|id| projects.iter().find(|p| p.id == id))
                    .map_or_else(|| project_name(&key), |p| p.name.clone()),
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

/// Where a project's new sessions start: where its most recently updated
/// live session runs, or its most recently updated one once all closed.
pub(super) fn newest<'a>(members: &[Entry<'a>]) -> Entry<'a> {
    members
        .iter()
        .copied()
        .max_by(|(am, a), (bm, b)| {
            (!archived(a))
                .cmp(&!archived(b))
                .then_with(|| a.updated.cmp(&b.updated))
                .then_with(|| bm.cmp(am))
                .then_with(|| b.id.cmp(&a.id))
        })
        .expect("a project has members")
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
    // one lookup per session on every sidebar frame: SipHash cost more
    // than the rest of the grouping.
    let mut index: rustc_hash::FxHashMap<Cow<str>, usize> = rustc_hash::FxHashMap::default();
    for &entry in sessions {
        let key = keys.key(entry.1);
        if let Some(&i) = index.get(&key) {
            groups[i].1.push(entry);
        } else {
            groups.push((key.to_string(), vec![entry]));
            index.insert(key, groups.len() - 1);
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
            m.work_projects
                .iter()
                .flatten()
                .filter(|p| !p.archived)
                .map(|p| format!("{PROJECT_PREFIX}{}", p.id))
        })
        .collect();
    let missing: Vec<_> = configured
        .iter()
        .filter(|key| !groups.iter().any(|(k, _)| k == *key))
        .cloned()
        .collect();
    groups.extend(missing.into_iter().map(|key| (key, Vec::new())));
    groups.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
    (groups, configured)
}

/// Only an explicit project association organizes a session as a project.
pub(crate) struct Keys;

impl Keys {
    pub(crate) fn new(_: &[Entry]) -> Self {
        Self
    }

    pub(crate) fn of(&self, s: &SessionInfo) -> String {
        self.key(s).into_owned()
    }

    pub(super) fn key<'a>(&self, s: &'a SessionInfo) -> Cow<'a, str> {
        match s.project_id.as_deref().filter(|id| !id.is_empty()) {
            Some(id) => Cow::Owned(format!("{PROJECT_PREFIX}{id}")),
            None => Cow::Borrowed(GENERAL_KEY),
        }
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
        project: top.map(|(_, s)| {
            let key = keys.of(s);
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

/// A project by the last two parts of its key, such as `cirocosta/ev`.
pub fn project_name(key: &str) -> String {
    if key.starts_with(PROJECT_PREFIX) {
        return "Project unavailable".into();
    }
    if key == GENERAL_KEY {
        return "Unassigned".into();
    }
    let mut parts = key.trim_end_matches('/').rsplit('/');
    match (parts.next(), parts.next()) {
        (Some(name), Some(parent)) if !parent.is_empty() => format!("{parent}/{name}"),
        (Some(name), _) if !name.is_empty() => name.to_string(),
        _ => key.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, cwd: &str, repo: &str, parent: Option<(&str, &str)>) -> SessionInfo {
        SessionInfo {
            project_revision: 0,
            project_id: None,
            general: false,
            fork: None,
            workspace: None,
            provisioning: None,
            volume: None,
            pod: None,
            archive: None,
            review: None,
            id: id.into(),
            cwd: cwd.into(),
            title: String::new(),
            status: "idle".into(),
            created: None,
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
    fn unassigned_sessions_ignore_general_repository_and_directory() {
        let mut general = session("g", "/work/General", "host/accidental", None);
        general.general = true;
        let ordinary = session("p", "/work/General", "", None);
        let all = [("mac", &general), ("mac", &ordinary)];
        let keys = Keys::new(&all);
        assert_eq!(keys.of(&general), "\0general");
        assert_eq!(keys.of(&ordinary), GENERAL_KEY);
        assert_eq!(project_name("\0general"), "Unassigned");
        assert_eq!(by_project(&all, &keys).len(), 1);
    }

    #[test]
    fn organizational_project_wins_over_general_and_repository() {
        let mut general = session("g", "/work", "host/repo", None);
        general.general = true;
        general.project_id = Some("stable-id".into());
        let all = [("mac", &general)];
        assert_eq!(Keys::new(&all).of(&general), "\0project:stable-id");
    }

    #[test]
    fn empty_organizational_projects_have_stable_sidebar_slots() {
        let mut machines = crate::root::fixture::listing(std::iter::empty());
        machines[0].work_projects = Ok(vec![ev_client::WorkProject {
            archived: false,
            id: "stable".into(),
            name: "Research".into(),
            description: None,
        }]);
        let keys = Keys::new(&[]);
        let (groups, registered) = configured_groups(&[], &keys, &machines, None);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].0, "\0project:stable");
        assert_eq!(groups[0].1, []);
        assert!(registered.contains("\0project:stable"));
    }

    #[test]
    fn creation_order_has_stable_ties_and_missing_times() {
        let mut known = session("z", "/w", "", None);
        known.created = Some(known.updated);
        let mut tied = known.clone();
        tied.id = "a".into();
        let mut missing = session("b", "/w", "", None);
        let mut older = missing.clone();
        older.id = "a".into();
        let mut all = vec![
            ("xps", &known),
            ("mac", &known),
            ("mac", &tied),
            ("mac", &missing),
            ("mac", &older),
        ];
        sort_created(&mut all);
        let ids = |all: &[Entry]| {
            all.iter()
                .map(|(m, s)| (m.to_string(), s.id.clone()))
                .collect::<Vec<_>>()
        };
        let before = ids(&all);
        assert_eq!(
            before,
            [
                ("mac", "a"),
                ("mac", "z"),
                ("xps", "z"),
                ("mac", "a"),
                ("mac", "b")
            ]
            .map(|(m, s)| (m.to_string(), s.to_string()))
        );
        drop(all);
        missing.updated += chrono::Duration::days(1);
        let mut all = vec![
            ("mac", &older),
            ("mac", &missing),
            ("mac", &tied),
            ("mac", &known),
            ("xps", &known),
        ];
        sort_created(&mut all);
        assert_eq!(ids(&all), before);
    }

    #[test]
    fn placement_chooses_recent_live_member_independent_of_display_order() {
        let mut closed = session("closed", "/w", "", None);
        closed.status = "closed".into();
        let mut recent = session("recent", "/w", "", None);
        recent.updated = closed.updated - chrono::Duration::hours(1);
        let mut old = session("old", "/w", "", None);
        old.updated = recent.updated - chrono::Duration::hours(1);
        assert_eq!(
            newest(&[("mac", &old), ("mac", &closed), ("mac", &recent)])
                .1
                .id,
            "recent"
        );
        recent.status = "closed".into();
        old.status = "closed".into();
        assert_eq!(
            newest(&[("mac", &old), ("mac", &closed), ("mac", &recent)])
                .1
                .id,
            "closed"
        );
    }

    #[test]
    fn repository_catalog_does_not_create_project_groups() {
        let mut machines = crate::root::fixture::listing(std::iter::empty());
        machines[0].projects = Ok(vec![ev_client::ConfiguredProject {
            alias: "repo".into(),
            repository: "https://host/repo".into(),
            base_branch: "main".into(),
            repository_key: "host/repo".into(),
            endpoint_hash: "hash".into(),
        }]);
        machines[0].work_projects = Err("unavailable".into());
        let (groups, configured) = configured_groups(&[], &Keys::new(&[]), &machines, None);
        assert!(groups.is_empty());
        assert!(configured.is_empty());
    }

    #[test]
    fn project_names_preserve_path_edges() {
        for (key, expected) in [
            (GENERAL_KEY, "Unassigned"),
            ("host/repo", "host/repo"),
            ("host/team/repo", "team/repo"),
            ("/repo", "repo"),
            ("/work/repo/", "work/repo"),
            ("single", "single"),
            ("single/", "single"),
            ("", ""),
            ("/", "/"),
            ("///", "///"),
            ("host//repo", "repo"),
            ("//alpha///beta//", "beta"),
            ("~/notes", "~/notes"),
            ("host/研究/会話", "研究/会話"),
        ] {
            assert_eq!(project_name(key), expected, "key {key:?}");
        }
    }

    #[test]
    fn activity_preserves_count_wording() {
        assert_eq!(activity(&[]), "");
        for (running, shells, expected) in [
            (0, 0, ""),
            (1, 0, "1 running"),
            (3, 0, "3 running"),
            (0, 1, "1 shell"),
            (0, 3, "3 shells"),
            (1, 1, "1 running, 1 shell"),
            (2, 3, "2 running, 3 shells"),
        ] {
            let mut idle = session("idle", "/w", "", None);
            idle.shells = shells;
            let mut sessions = vec![idle];
            for _ in 0..running {
                let mut active = session("active", "/w", "", None);
                active.status = SESSION_RUNNING.into();
                sessions.push(active);
            }
            assert_eq!(activity(&sessions), expected);
        }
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
    fn repositories_and_directories_do_not_create_projects() {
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
        assert_eq!(names, [(GENERAL_KEY, 4)]);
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
        let seen = crate::attention::Seen::new(super::super::fixture::at(150));
        let forest = super::super::ancestry::Forest::new(&all, &seen).unwrap();
        let top: Vec<_> = forest.roots().map(|(_, s)| s.id.as_str()).collect();
        assert_eq!(top, ["p", "s"]);
    }

    #[test]
    fn trails_climb_parents_across_machines() {
        let mut root = session("r", "/Users/x/ev", "github.com/c/ev", None);
        root.title = "Implement planned feature\nmore".into();
        root.project_id = Some("explicit".into());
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
            Some(("\0project:explicit".into(), "Project unavailable".into())),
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
        assert_eq!(t.project.map(|p| p.1).as_deref(), Some("Unassigned"));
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

#[cfg(all(test, feature = "perf"))]
mod workload_perf {
    use super::super::ancestry::Forest;
    use crate::bench::{Timer, headless};
    use std::hint::black_box;

    #[test]
    #[ignore = "manual headless performance comparison"]
    fn bench_workload_forest() {
        let seen = crate::attention::Seen::new(super::super::fixture::at(150));
        for count in [8, 300, 2000] {
            for style in ["roots", "family", "orphans"] {
                let sessions: Vec<_> = (0..count)
                    .map(|i| {
                        let mut session = super::super::fixture::session(i);
                        if style != "roots" && i % 4 != 0 {
                            let parent = if style == "family" {
                                format!("{:032x}", i / 4 * 4)
                            } else {
                                format!("missing-{i}")
                            };
                            session.parent = Some(
                                serde_json::from_value(
                                    serde_json::json!({"session":parent,"call":"c"}),
                                )
                                .unwrap(),
                            );
                        }
                        session
                    })
                    .collect();
                let entries: Vec<_> = sessions.iter().map(|s| ("local", s)).collect();
                headless::measure(&format!("viewer.forest.{count}.{style}"), count, || {
                    let timer = Timer::start();
                    black_box(Forest::new(black_box(&entries), &seen));
                    (timer.stop(), 1)
                });
            }
        }
    }
}
