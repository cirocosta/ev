//! Placement depends only on explicit organizational projects and machine health.
use crate::feed::MachineSessions;
use ev_client::Host;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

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

/// How a usable machine ranks; lower is better.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Rank<'a> {
    short: bool,
    load: u32,
    other: bool,
    name: &'a str,
}

/// The best online eligible machine; no repository or directory discovery.
fn place(sites: &[Site], eligible: &[&str], preferred: Option<&str>) -> Option<String> {
    sites
        .iter()
        .filter(|s| s.online && eligible.contains(&s.name))
        .min_by_key(|s| Rank {
            short: s.host.is_some_and(short_of_memory),
            load: s.host.and_then(load_per_cpu).map_or(u32::MAX, step),
            other: preferred != Some(s.name),
            name: s.name,
        })
        .map(|s| s.name.to_owned())
}

/// The load of a machine against its CPUs.
fn load_per_cpu(host: &Host) -> Option<f64> {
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

/// The machine Auto picks for each project, if any qualifies.
#[derive(Debug, Default)]
pub struct Placements {
    pub projects: HashMap<String, Option<String>>,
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
}

impl Preferences {
    pub fn load() -> Self {
        let path = crate::record::path("view-placement.json");
        crate::record::load(path.as_deref()).unwrap_or_default()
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
        assert_eq!(placements.projects[&key].as_deref(), Some("mac"));
        machines[0].work_projects.as_mut().unwrap()[0].archived = true;
        assert!(!all(&machines, &HashMap::new()).projects.contains_key(&key));
    }
}
