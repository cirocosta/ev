//! Where a project's new session runs: on the machine Auto picks, or on
//! one the reader chooses from the "New session" row's menu.
//!
//! The Auto policy:
//!
//! 1. Only machines with a checkout of the project qualify: a directory
//!    where a listed session of the project ran, matched by the repository
//!    origin the server reports, else by the path. A session there starts
//!    in that machine's newest live session's directory, or its newest
//!    one's once all closed.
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

use ev_client::Host;
use serde::{Deserialize, Serialize};

use crate::feed::MachineSessions;
use crate::root::{Keys, archived, entries};

/// The free memory under which a machine is a last resort.
pub const MIN_FREE: u64 = 1 << 30;
/// The steps of load per CPU that tell machines apart.
pub const LOAD_STEP: f64 = 0.25;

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
        self.online && self.cwd.is_some()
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
    pub checkouts: HashMap<String, Vec<String>>,
}

/// A project's checkout per machine, newest first: the machine, the
/// directory, and whether a live session works there.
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
    let mut found: Vec<(String, Checkouts)> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for &(machine, s) in &all {
        let key = keys.of(s);
        let i = *index.entry(key.clone()).or_insert_with(|| {
            found.push((key, Vec::new()));
            found.len() - 1
        });
        let list = &mut found[i].1;
        let live = !archived(s);
        match list.iter_mut().find(|c| c.0 == machine) {
            Some(c) if live && !c.2 => *c = (machine, s.cwd.as_str(), true),
            Some(_) => {}
            None => list.push((machine, s.cwd.as_str(), live)),
        }
    }
    let mut out = Placements::default();
    for (key, list) in &found {
        for (machine, _, _) in list {
            out.checkouts
                .entry((*machine).to_string())
                .or_default()
                .push(key.clone());
        }
        let checkouts: Vec<(&str, &str)> = list.iter().map(|&(m, cwd, _)| (m, cwd)).collect();
        let placement = place(&sites, &checkouts, preferred.get(key).map(String::as_str));
        out.projects.insert(key.clone(), placement);
    }
    out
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
        let path = ev_client::default_socket()
            .parent()
            .map(|dir| dir.join("view-placement.json"));
        let mut prefs = path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .unwrap_or_default();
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
        assert_eq!(placed.checkouts["xps"], ["github.com/c/ev", "~/other"]);
        let other = &placed.projects["~/other"];
        assert_eq!(names(other)[1], ("mac", "no checkout"));
    }
}
