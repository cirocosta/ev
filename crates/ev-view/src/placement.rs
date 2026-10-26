//! Where a project's new session runs: on the machine Auto picks, or on
//! one the reader chooses from the "New session" row's menu.
//!
//! The Auto policy:
//!
//! 1. Only machines with a checkout of the project qualify: one its server
//!    found in its directory with the project's origin remote, or a
//!    directory where a listed session of the project ran, matched by
//!    origin, else by path. A session there starts in the checkout the
//!    server found, unless the machine's newest session (live first)
//!    already works in one; else in that session's directory.
//! 2. A machine whose last listing failed (offline or stale) never
//!    qualifies.
//! 3. Among the rest, a machine with at least [`MIN_FREE`] of memory
//!    available wins over one without; then the lowest load per CPU, in
//!    steps of [`LOAD_STEP`], so that noise between idle machines does
//!    not decide; a machine that does not report its load comes last.
//! 4. Ties go to the machine the reader last chose for the project, then
//!    to the machine of the project's most recent session, then by name.
//!
//! Dirty work trees do not count: uncommitted changes are normal in
//! development. Everything comes from the listings the sidebar already
//! polls; choosing costs no request.

use std::collections::HashMap;
use std::path::PathBuf;

use ev_client::{Checkout, Host};
use serde::{Deserialize, Serialize};

use crate::feed::MachineSessions;
use crate::root::{Entry, archived, entries};

mod keys;
use keys::Keys;

/// The free memory under which a machine is a last resort.
const MIN_FREE: u64 = 1 << 30;
/// The steps of load per CPU that tell machines apart.
const LOAD_STEP: f64 = 0.25;

/// What the policy knows of a machine.
#[derive(Debug, Clone, Copy)]
pub struct Site<'a> {
    pub name: &'a str,
    /// Whether its last listing answered.
    pub online: bool,
    pub host: Option<&'a Host>,
}

/// A machine as the menu offers it.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub machine: String,
    /// The directory a session there starts in; `None` without a
    /// checkout.
    pub cwd: Option<String>,
    pub project: Option<ev_client::ConfiguredProject>,
    pub online: bool,
    /// The load per CPU, when the machine reports it.
    pub load: Option<f64>,
    /// Why Auto picked it, or why not, in a few faint words.
    pub why: &'static str,
    /// Whether the reader last chose it for the project.
    pub preferred: bool,
}

impl Choice {
    /// Whether a session can start there.
    pub fn usable(&self) -> bool {
        self.online && (self.cwd.is_some() || self.project.is_some())
    }
}

/// The machines of one project: those Auto may pick, best first, then
/// those offline, then those without a checkout.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Placement {
    pub choices: Vec<Choice>,
}

impl Placement {
    /// The machine Auto picks, if any qualifies.
    pub fn auto(&self) -> Option<&Choice> {
        self.choices.first().filter(|c| c.usable())
    }
}

/// How a usable machine ranks; lower is better.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Rank<'a> {
    short: bool,
    load: u32,
    other: bool,
    /// The place of its newest session among the project's.
    recent: usize,
    name: &'a str,
}

/// Places a project. `checkouts` holds each machine's checkout of it,
/// newest session first; `preferred` is the machine the reader last
/// chose.
pub fn place(sites: &[Site], checkouts: &[(&str, &str)], preferred: Option<&str>) -> Placement {
    let mut ranked: Vec<(Rank, Choice)> = Vec::new();
    let mut rest: Vec<Choice> = Vec::new();
    for site in sites {
        let found = checkouts.iter().position(|(m, _)| *m == site.name);
        let load = site.host.and_then(load_per_cpu);
        let mut choice = Choice {
            machine: site.name.to_string(),
            project: None,
            cwd: found.map(|i| checkouts[i].1.to_string()),
            online: site.online,
            load,
            why: "",
            preferred: preferred == Some(site.name),
        };
        match found {
            Some(recent) if site.online => {
                let rank = Rank {
                    short: site.host.is_some_and(short_of_memory),
                    load: load.map_or(u32::MAX, step),
                    other: !choice.preferred,
                    recent,
                    name: site.name,
                };
                ranked.push((rank, choice));
            }
            Some(_) => {
                choice.why = "offline";
                rest.push(choice);
            }
            None => {
                choice.why = "no checkout";
                rest.push(choice);
            }
        }
    }
    ranked.sort_by(|a, b| a.0.cmp(&b.0));
    explain(&mut ranked);
    // offline checkouts before machines without one, each by name.
    rest.sort_by(|a, b| (a.cwd.is_none(), &a.machine).cmp(&(b.cwd.is_none(), &b.machine)));
    let mut choices: Vec<Choice> = ranked.into_iter().map(|(_, c)| c).collect();
    choices.extend(rest);
    Placement { choices }
}

/// Says why the first machine won over the second, and why each other
/// one lost to the first.
fn explain(ranked: &mut [(Rank, Choice)]) {
    let Some(&(best, _)) = ranked.first() else {
        return;
    };
    let why = match ranked.get(1) {
        None => "only checkout",
        Some((next, _)) => won(&best, next),
    };
    ranked[0].1.why = why;
    for (rank, choice) in ranked.iter_mut().skip(1) {
        choice.why = lost(rank, &best);
    }
}

fn won(best: &Rank, next: &Rank) -> &'static str {
    if best.short != next.short {
        "enough memory"
    } else if best.load != next.load {
        "least loaded"
    } else if best.other != next.other {
        "last chosen"
    } else if best.recent != next.recent {
        "most recent"
    } else {
        ""
    }
}

fn lost(rank: &Rank, best: &Rank) -> &'static str {
    if rank.short != best.short {
        "low memory"
    } else if rank.load == u32::MAX {
        "load unknown"
    } else if rank.load != best.load {
        "busier"
    } else {
        ""
    }
}

/// The load of a machine against its CPUs.
pub fn load_per_cpu(host: &Host) -> Option<f64> {
    (host.cpus > 0).then(|| host.load1 / f64::from(host.cpus))
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a small step count
fn step(load: f64) -> u32 {
    (load.max(0.) / LOAD_STEP)
        .floor()
        .min(f64::from(u32::MAX - 1)) as u32
}

/// Whether a machine that reports its free memory has too little.
fn short_of_memory(host: &Host) -> bool {
    host.mem_available > 0 && host.mem_available < MIN_FREE
}

/// Every project's placement, and each machine's projects with a
/// checkout there, newest first, from one listing of every machine.
#[derive(Debug, Default)]
pub struct Placements {
    pub projects: HashMap<String, Placement>,
    /// Each machine's projects and their directory there: those of its
    /// sessions, newest first, then the other checkouts its server found.
    pub checkouts: HashMap<String, Vec<(String, String)>>,
}

/// A project's directory per machine, newest session first: the machine,
/// the directory, and whether a live session works there.
type Checkouts<'a> = Vec<(&'a str, &'a str, bool)>;

/// Places every listed project; `preferred` maps a project to the
/// machine the reader last chose for it.
pub fn all(machines: &[MachineSessions], preferred: &HashMap<String, String>) -> Placements {
    let all = entries(machines);
    let keys = Keys::new(&all);
    let sites: Vec<Site> = machines
        .iter()
        .map(|m| Site {
            name: &m.server.machine,
            online: m.sessions.is_ok() && m.stale.is_none(),
            host: m.server.host.as_ref(),
        })
        .collect();
    let mut out = Placements::default();
    for (key, list) in &session_dirs(&all, &keys) {
        let checkouts = with_found(key, list, &sites);
        for &(machine, cwd) in &checkouts {
            out.checkouts
                .entry(machine.to_string())
                .or_default()
                .push((key.clone(), cwd.to_string()));
        }
        let placement = place(&sites, &checkouts, preferred.get(key).map(String::as_str));
        out.projects.insert(key.clone(), placement);
    }
    for site in &sites {
        let mine = out.checkouts.entry(site.name.to_string()).or_default();
        for c in found(site) {
            if !mine.iter().any(|(key, _)| *key == c.repo) {
                mine.push((c.repo.clone(), c.dir.clone()));
            }
        }
    }
    // configured repositories never borrow a personal checkout, even when
    // their catalog is stale or a matching alias is absent on another host.
    let mut configured: Vec<String> = machines
        .iter()
        .flat_map(|m| {
            m.projects
                .iter()
                .flatten()
                .map(|p| p.repository_key.clone())
        })
        .collect();
    configured.extend(
        all.iter()
            .filter(|(_, s)| !s.general && s.workspace.is_some())
            .map(|(_, s)| keys.of(s)),
    );
    configured.sort();
    configured.dedup();
    for key in configured {
        let mut targets = HashMap::new();
        for m in machines {
            if m.project_error.is_some() {
                continue;
            }
            if let Ok(catalog) = &m.projects
                && let Some(p) = catalog
                    .iter()
                    .filter(|p| p.repository_key == key)
                    .min_by_key(|p| &p.alias)
            {
                targets.insert(m.server.machine.as_str(), p.clone());
                let mine = out.checkouts.entry(m.server.machine.clone()).or_default();
                if !mine.iter().any(|(k, _)| *k == key) {
                    mine.push((key.clone(), String::new()));
                }
            }
        }
        let mut dirs: Vec<(&str, &str)> = targets.keys().map(|m| (*m, "")).collect();
        dirs.sort_by_key(|(m, _)| {
            (
                all.iter()
                    .position(|(host, s)| host == m && keys.of(s) == key)
                    .unwrap_or(usize::MAX),
                *m,
            )
        });
        let mut eligible = sites.clone();
        for s in &mut eligible {
            s.online &= targets.contains_key(s.name);
        }
        let mut placement = place(&eligible, &dirs, preferred.get(&key).map(String::as_str));
        for c in &mut placement.choices {
            c.cwd = None;
            c.project = targets.get(c.machine.as_str()).cloned();
            if c.project.is_none() {
                c.why = "project unavailable; refresh or upgrade server";
            }
        }
        out.projects.insert(key, placement);
    }
    out
}

/// Each project's session directory per machine, by the newest session
/// there, preferring a live one's. Subagents run in workspaces of their
/// own, often long idle, so their directories count only on machines
/// where the reader started no session of the project.
fn session_dirs<'a>(all: &[Entry<'a>], keys: &Keys) -> Vec<(String, Checkouts<'a>)> {
    let mut found: Vec<(String, Checkouts)> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for pass in 0..2 {
        let own = pass == 0;
        // general chats live in private directories no project shares.
        for &(machine, s) in all
            .iter()
            .filter(|(_, s)| !s.general && s.parent.is_none() == own)
        {
            let key = keys.of(s);
            let i = *index.entry(key.clone()).or_insert_with(|| {
                found.push((key, Vec::new()));
                found.len() - 1
            });
            let list = &mut found[i].1;
            let live = !archived(s);
            match list.iter_mut().find(|c| c.0 == machine) {
                Some(c) if own && live && !c.2 => *c = (machine, s.cwd.as_str(), true),
                Some(_) => {}
                None => list.push((machine, s.cwd.as_str(), live)),
            }
        }
    }
    found
}

/// A project's checkout per machine. A session there starts in the
/// checkout the machine's server found in its directory, which outlives
/// the temporary workspaces sessions often run in, unless the newest
/// session already works in one of them. Machines whose server found a
/// checkout but ran no session of the project come last.
fn with_found<'a>(key: &str, list: &Checkouts<'a>, sites: &[Site<'a>]) -> Vec<(&'a str, &'a str)> {
    let mut out: Vec<(&str, &str)> = Vec::new();
    for &(machine, cwd, _) in list {
        let scanned: Vec<&str> = sites
            .iter()
            .filter(|s| s.name == machine)
            .flat_map(|s| found(s))
            .filter(|c| c.repo == key)
            .map(|c| c.dir.as_str())
            .collect();
        let dir = match scanned.first() {
            Some(first) if !scanned.contains(&cwd) => first,
            _ => cwd,
        };
        out.push((machine, dir));
    }
    for site in sites {
        if out.iter().any(|(m, _)| *m == site.name) {
            continue;
        }
        if let Some(c) = found(site).iter().find(|c| c.repo == key) {
            out.push((site.name, c.dir.as_str()));
        }
    }
    out
}

/// The checkouts a machine's server found in its directory.
fn found<'a>(site: &Site<'a>) -> &'a [Checkout] {
    site.host
        .and_then(|h| h.checkouts.as_deref())
        .unwrap_or_default()
}

/// The machine the reader last chose for each project, kept beside the
/// viewer's other records in `$EV_STATE`.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Preferences {
    pub projects: HashMap<String, String>,
    #[serde(skip)]
    path: Option<PathBuf>,
}

impl Preferences {
    pub fn load() -> Self {
        let path = crate::record::path("view-placement.json");
        let mut prefs: Self = crate::record::load(path.as_deref()).unwrap_or_default();
        prefs.path = path;
        prefs
    }

    /// Remembers `machine` for `project`, or forgets the choice when the
    /// reader picked Auto; true when that changed the record.
    pub fn choose(&mut self, project: &str, machine: Option<&str>) -> bool {
        match machine {
            Some(m) if self.projects.get(project).map(String::as_str) != Some(m) => {
                self.projects.insert(project.to_string(), m.to_string());
                true
            }
            Some(_) => false,
            None => self.projects.remove(project).is_some(),
        }
    }

    /// The record as its file holds it, and where.
    pub fn snapshot(&self) -> Option<(PathBuf, Vec<u8>)> {
        Some((self.path.clone()?, serde_json::to_vec(self).ok()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn general_sessions_never_supply_placement_or_checkouts() {
        let mut session = crate::root::fixture::session(1);
        session.general = true;
        session.workspace = Some(ev_protocol::WorkspaceIntent {
            repository: session.repo.clone(),
            ..Default::default()
        });
        let machines = crate::root::fixture::listing(std::iter::once(session));
        let placements = all(&machines, &HashMap::new());
        assert!(placements.projects.is_empty());
        assert!(placements.checkouts.values().all(Vec::is_empty));
    }

    const GIB: u64 = 1 << 30;

    fn host(cpus: u32, load1: f64, free: u64) -> Host {
        Host {
            cpus,
            load1,
            mem_total: 16 * GIB,
            mem_available: free,
            ..Host::default()
        }
    }

    fn site<'a>(name: &'a str, host: &'a Host) -> Site<'a> {
        Site {
            name,
            online: true,
            host: Some(host),
        }
    }

    fn names(p: &Placement) -> Vec<(&str, &str)> {
        p.choices
            .iter()
            .map(|c| (c.machine.as_str(), c.why))
            .collect()
    }

    // #323: a newer, idle subagent workspace must not become the place a
    // new session starts.
    #[test]
    fn subagent_workspaces_never_win_over_the_readers_directory() {
        let session = |id: &str, cwd: &str, ended: i64, parent: bool| {
            let mut s: ev_client::SessionInfo = serde_json::from_value(serde_json::json!({
                "id": id, "cwd": cwd, "repo": "host/repo", "status": "idle",
                "updated": crate::root::fixture::at(ended),
            }))
            .unwrap();
            if parent {
                s.parent =
                    serde_json::from_value(serde_json::json!({"session": "own", "call": "c"}))
                        .unwrap();
            }
            s
        };
        let machines = crate::root::fixture::listing(
            [
                session("own", "/home/me/repo", 50, false),
                session("child", "/home/me/workspaces/review-b", 5, true),
            ]
            .into_iter(),
        );
        let p = all(&machines, &HashMap::new());
        let choice = p.projects["host/repo"].auto().unwrap();
        assert_eq!(choice.cwd.as_deref(), Some("/home/me/repo"));
        // with only subagents, their directory is still better than none.
        let machines = crate::root::fixture::listing(
            [session("child", "/home/me/workspaces/review-b", 5, true)].into_iter(),
        );
        let p = all(&machines, &HashMap::new());
        let choice = p.projects["host/repo"].auto().unwrap();
        assert_eq!(choice.cwd.as_deref(), Some("/home/me/workspaces/review-b"));
    }

    #[test]
    fn configured_targets_need_no_checkout_and_never_downgrade() {
        let mut machines = crate::root::fixture::listing(std::iter::empty());
        let target = |alias: &str| ev_client::ConfiguredProject {
            alias: alias.into(),
            repository: "ssh://host/repo".into(),
            base_branch: "main".into(),
            repository_key: "host/repo".into(),
            endpoint_hash: "pinned".into(),
        };
        machines[0].projects = Ok(vec![target("z"), target("a")]);
        let mut remote = machines[0].clone();
        remote.server.machine = "remote".into();
        remote.projects = Ok(vec![target("other")]);
        machines.push(remote);
        let p = all(&machines, &HashMap::new());
        let choice = p.projects["host/repo"].auto().unwrap();
        assert!(choice.cwd.is_none());
        assert_eq!(choice.project.as_ref().unwrap().alias, "a");
        assert_eq!(choice.project.as_ref().unwrap().endpoint_hash, "pinned");
        let p = all(
            &machines,
            &HashMap::from([("host/repo".into(), "remote".into())]),
        );
        assert_eq!(
            p.projects["host/repo"]
                .auto()
                .unwrap()
                .project
                .as_ref()
                .unwrap()
                .alias,
            "other"
        );
        machines[0].project_error = Some("server lost capability".into());
        machines[1].stale = Some("offline".into());
        let p = all(&machines, &HashMap::new());
        assert!(p.projects["host/repo"].auto().is_none());
        assert!(
            p.projects["host/repo"]
                .choices
                .iter()
                .all(|c| c.cwd.is_none())
        );
    }

    #[test]
    fn persisted_managed_binding_never_becomes_a_legacy_checkout() {
        let mut session = crate::root::fixture::session(0);
        session.repo = "wrong/discovery".into();
        session.workspace = Some(ev_protocol::WorkspaceIntent {
            repository: "host/repo".into(),
            ..Default::default()
        });
        let mut machines = crate::root::fixture::listing(std::iter::once(session));
        for m in &mut machines {
            m.projects = Err("old server".into());
        }
        let placed = all(&machines, &HashMap::new());
        assert!(placed.projects["host/repo"].auto().is_none());
        assert!(!placed.projects.contains_key("wrong/discovery"));
        assert!(
            placed.projects["host/repo"]
                .choices
                .iter()
                .all(|c| c.cwd.is_none())
        );
    }

    #[test]
    fn auto_picks_the_least_loaded_checkout() {
        let (mac, xps, tokyo) = (
            host(8, 4., 8 * GIB),
            host(16, 1., 8 * GIB),
            host(1, 0., 8 * GIB),
        );
        let sites = [site("mac", &mac), site("xps", &xps), site("tokyo", &tokyo)];
        let p = place(&sites, &[("mac", "/m/ev"), ("xps", "/x/ev")], None);
        assert_eq!(
            names(&p),
            [
                ("xps", "least loaded"),
                ("mac", "busier"),
                ("tokyo", "no checkout")
            ]
        );
        assert_eq!(p.auto().and_then(|c| c.cwd.as_deref()), Some("/x/ev"));
    }

    #[test]
    fn close_loads_go_to_the_most_recent_machine() {
        let (mac, xps) = (host(8, 0.4, 8 * GIB), host(16, 0.1, 8 * GIB));
        let sites = [site("mac", &mac), site("xps", &xps)];
        let p = place(&sites, &[("mac", "/m"), ("xps", "/x")], None);
        assert_eq!(names(&p), [("mac", "most recent"), ("xps", "")]);
        let p = place(&sites, &[("mac", "/m"), ("xps", "/x")], Some("xps"));
        assert_eq!(names(&p), [("xps", "last chosen"), ("mac", "")]);
        assert!(p.choices[0].preferred);
    }

    #[test]
    fn a_tie_breaks_by_name() {
        let h = host(4, 0., 8 * GIB);
        let sites = [site("b", &h), site("a", &h)];
        let p = place(&sites, &[("b", "/w"), ("a", "/w")], None);
        assert_eq!(
            p.auto().map(|c| c.machine.as_str()),
            Some("b"),
            "b is more recent"
        );
        let a = Rank {
            short: false,
            load: 0,
            other: true,
            recent: 0,
            name: "a",
        };
        assert!(a < Rank { name: "b", ..a });
    }

    #[test]
    fn memory_comes_before_load() {
        let (busy, idle) = (host(8, 6., 8 * GIB), host(1, 0., GIB / 2));
        let sites = [site("busy", &busy), site("idle", &idle)];
        let p = place(&sites, &[("idle", "/i"), ("busy", "/b")], None);
        assert_eq!(
            names(&p),
            [("busy", "enough memory"), ("idle", "low memory")]
        );
        // a machine that does not report free memory is not short of it.
        let unknown = host(1, 0., 0);
        let sites = [site("busy", &busy), site("idle", &unknown)];
        let p = place(&sites, &[("busy", "/b"), ("idle", "/i")], None);
        assert_eq!(p.auto().map(|c| c.machine.as_str()), Some("idle"));
    }

    #[test]
    fn offline_and_unknown_machines() {
        let h = host(4, 3., 8 * GIB);
        let sites = [
            Site {
                name: "gone",
                online: false,
                host: Some(&h),
            },
            Site {
                name: "old",
                online: true,
                host: None,
            },
            site("busy", &h),
        ];
        let p = place(
            &sites,
            &[("gone", "/g"), ("old", "/o"), ("busy", "/b")],
            None,
        );
        assert_eq!(
            names(&p),
            [
                ("busy", "least loaded"),
                ("old", "load unknown"),
                ("gone", "offline")
            ]
        );
        assert!(!p.choices[2].usable());
        let p = place(&sites[..1], &[("gone", "/g")], None);
        assert!(p.auto().is_none(), "nothing qualifies");
        let p = place(&sites[1..2], &[("old", "/o")], Some("old"));
        assert_eq!(names(&p), [("old", "only checkout")]);
    }

    #[test]
    fn preferences_remember_explicit_choices() {
        let mut prefs = Preferences::default();
        assert!(prefs.choose("p", Some("xps")));
        assert!(!prefs.choose("p", Some("xps")));
        assert_eq!(prefs.projects["p"], "xps");
        assert!(prefs.choose("p", None), "auto forgets");
        assert!(!prefs.choose("p", None));
        assert!(prefs.snapshot().is_none(), "no file, no snapshot");
    }

    #[test]
    fn found_checkouts_qualify_and_outlive_workspaces() {
        use crate::root::fixture::listing;
        let session = |id: &str, cwd: &str| {
            serde_json::from_value::<ev_client::SessionInfo>(serde_json::json!({
                "id": id, "cwd": cwd, "repo": "github.com/c/ev", "status": "idle",
                "updated": crate::root::fixture::at(1),
            }))
            .unwrap()
        };
        let checkout = |dir: &str, repo: &str| Checkout {
            dir: dir.into(),
            repo: repo.into(),
        };
        let mut mac = listing([session("a", "/u/ws/pr-1")].into_iter()).remove(0);
        let mut h = host(8, 4., 8 * GIB);
        h.checkouts = Some(vec![checkout("/u/ev", "github.com/c/ev")]);
        mac.server.host = Some(h);
        let mut xps = listing(std::iter::empty()).remove(0);
        xps.server.machine = "xps".into();
        let mut h = host(16, 0., 8 * GIB);
        h.checkouts = Some(vec![
            checkout("/h/dev/claude/ev", "github.com/c/ev"),
            checkout("/h/dev/desk", "github.com/c/desk"),
        ]);
        xps.server.host = Some(h);
        let placed = all(&[mac, xps], &HashMap::new());
        let ev = &placed.projects["github.com/c/ev"];
        assert_eq!(
            ev.choices
                .iter()
                .map(|c| (c.machine.as_str(), c.cwd.as_deref(), c.why))
                .collect::<Vec<_>>(),
            [
                ("xps", Some("/h/dev/claude/ev"), "least loaded"),
                ("mac", Some("/u/ev"), "busier")
            ],
            "a machine with no session of it qualifies by its checkout"
        );
        let xps: Vec<&str> = placed.checkouts["xps"]
            .iter()
            .map(|(k, _)| k.as_str())
            .collect();
        assert_eq!(xps, ["github.com/c/ev", "github.com/c/desk"]);
    }

    #[test]
    fn all_finds_checkouts_by_repo_and_prefers_live_directories() {
        use crate::root::fixture::listing;
        let session = |id: &str, cwd: &str, repo: &str, status: &str, minutes: i64| {
            serde_json::from_value::<ev_client::SessionInfo>(serde_json::json!({
                "id": id, "cwd": cwd, "repo": repo, "status": status,
                "updated": crate::root::fixture::at(minutes),
            }))
            .unwrap()
        };
        let mut mac = listing(
            [
                session("a", "/Users/x/ws/one", "github.com/c/ev", "closed", 1),
                session("b", "/Users/x/ev", "github.com/c/ev", "idle", 5),
            ]
            .into_iter(),
        )
        .remove(0);
        mac.server.host = Some(host(8, 4., 8 * GIB));
        let mut xps = listing(
            [
                session("c", "/home/x/ev", "", "idle", 2),
                session("d", "/home/x/other", "", "idle", 3),
            ]
            .into_iter(),
        )
        .remove(0);
        xps.server.machine = "xps".into();
        xps.server.host = Some(host(16, 1., 8 * GIB));
        let placed = all(&[mac, xps], &HashMap::new());
        let ev = &placed.projects["github.com/c/ev"];
        assert_eq!(
            ev.choices
                .iter()
                .map(|c| (c.machine.as_str(), c.cwd.as_deref()))
                .collect::<Vec<_>>(),
            [("xps", Some("/home/x/ev")), ("mac", Some("/Users/x/ev"))],
            "a path match on an old server counts; a live directory beats a newer closed one"
        );
        let keys: Vec<&str> = placed.checkouts["xps"]
            .iter()
            .map(|(k, _)| k.as_str())
            .collect();
        assert_eq!(keys, ["github.com/c/ev", "~/other"]);
        let other = &placed.projects["~/other"];
        assert_eq!(names(other)[1], ("mac", "no checkout"));
    }
}
