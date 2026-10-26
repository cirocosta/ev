//! Placement depends only on explicit organizational projects and machine health.
use crate::feed::MachineSessions;
use ev_client::Host;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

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
        self.online
    }
}

/// The machines offering an explicit organizational project, online first.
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

/// Rank explicitly eligible machines; no repository or directory discovery.
fn place(sites: &[Site], eligible: &[&str], preferred: Option<&str>) -> Placement {
    let mut ranked: Vec<(Rank, Choice)> = Vec::new();
    let mut rest: Vec<Choice> = Vec::new();
    for site in sites {
        let found = eligible.iter().position(|m| *m == site.name);
        let load = site.host.and_then(load_per_cpu);
        let mut choice = Choice {
            machine: site.name.to_string(),
            online: site.online && found.is_some(),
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
                choice.why = "project unavailable";
                rest.push(choice);
            }
        }
    }
    ranked.sort_by(|a, b| a.0.cmp(&b.0));
    explain(&mut ranked);
    // unavailable machines come last, ordered by name.
    rest.sort_by(|a, b| a.machine.cmp(&b.machine));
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
        None => "only available machine",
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

#[derive(Debug, Default)]
pub struct Placements {
    pub projects: HashMap<String, Placement>,
}

pub fn all(machines: &[MachineSessions], preferred: &HashMap<String, String>) -> Placements {
    let sites: Vec<_> = machines
        .iter()
        .map(|m| Site {
            name: &m.server.machine,
            online: m.sessions.is_ok() && m.stale.is_none(),
            host: m.server.host.as_ref(),
        })
        .collect();
    let mut available: HashMap<String, Vec<&str>> = HashMap::new();
    available.insert(
        crate::root::GENERAL_KEY.into(),
        sites.iter().map(|s| s.name).collect(),
    );
    for machine in machines {
        for project in machine
            .work_projects
            .iter()
            .flatten()
            .filter(|p| !p.archived)
        {
            available
                .entry(format!("{}{}", crate::root::PROJECT_PREFIX, project.id))
                .or_default()
                .push(&machine.server.machine);
        }
    }
    Placements {
        projects: available
            .into_iter()
            .map(|(key, names)| {
                let placed = place(&sites, &names, preferred.get(&key).map(String::as_str));
                (key, placed)
            })
            .collect(),
    }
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
    fn repositories_and_directories_never_supply_project_placement() {
        let mut session = crate::root::fixture::session(1);
        session.repo = "host/repository".into();
        session.cwd = "/personal/checkout".into();
        let machines = crate::root::fixture::listing(std::iter::once(session));
        let placements = all(&machines, &HashMap::new());
        assert_eq!(placements.projects.len(), 1);
        assert!(placements.projects.contains_key(crate::root::GENERAL_KEY));
    }

    #[test]
    fn only_explicit_active_projects_offer_placement() {
        let mut machines = crate::root::fixture::listing(std::iter::empty());
        let project = ev_client::WorkProject {
            id: "f".repeat(32),
            name: "Research".into(),
            description: None,
            archived: false,
        };
        machines[0].work_projects = Ok(vec![project.clone()]);
        let placements = all(&machines, &HashMap::new());
        let key = format!("{}{}", crate::root::PROJECT_PREFIX, project.id);
        assert_eq!(placements.projects[&key].auto().unwrap().machine, "mac");
        machines[0].work_projects.as_mut().unwrap()[0].archived = true;
        assert!(!all(&machines, &HashMap::new()).projects.contains_key(&key));
    }
}
