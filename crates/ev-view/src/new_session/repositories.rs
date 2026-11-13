//! Suggestions derived from recorded inputs, never from a network search.
use std::collections::{HashMap, HashSet};

use ev_client::SessionInfo;

pub(super) const LIMIT: usize = 128;
const RECENT_SESSIONS: usize = 2048;

#[derive(Clone, Debug)]
pub(super) struct Repository {
    pub endpoint: String,
    pub branch: String,
    pub name: String,
    search: String,
    name_lower: String,
    uses: usize,
    last_used: ev_protocol::Time,
}

impl Repository {
    pub fn matches(&self, query: &str) -> bool {
        self.rank(query).is_some()
    }
    pub fn rank(&self, query: &str) -> Option<u8> {
        if !self.search.contains(query) {
            return None;
        }
        Some(
            if self.name_lower == query || self.name_lower.rsplit('/').next() == Some(query) {
                0
            } else if self.name_lower.starts_with(query) {
                1
            } else {
                2
            },
        )
    }
}

/// Preserve transport, SSH aliases, users, ports and case in the identity.
pub(super) fn recent(mut sessions: Vec<SessionInfo>) -> Vec<Repository> {
    sessions.sort_unstable_by_key(|s| std::cmp::Reverse(s.created.unwrap_or(s.updated)));
    let mut entries: HashMap<String, Repository> = HashMap::new();
    for session in sessions.into_iter().take(RECENT_SESSIONS) {
        let Some(volume) = session.volume else {
            continue;
        };
        let mut seen = HashSet::new();
        for input in volume.inputs {
            if input.repository.is_empty() || !seen.insert(input.repository.clone()) {
                continue;
            }
            if let Some(entry) = entries.get_mut(&input.repository) {
                entry.uses += 1;
            } else if entries.len() < LIMIT {
                let name = name(&input.repository);
                let search = format!("{name} {}", input.repository).to_lowercase();
                entries.insert(
                    input.repository.clone(),
                    Repository {
                        endpoint: input.repository,
                        branch: input.branch,
                        name_lower: name.to_lowercase(),
                        name,
                        search,
                        uses: 1,
                        last_used: session.created.unwrap_or(session.updated),
                    },
                );
            }
        }
    }
    let mut entries: Vec<_> = entries.into_values().collect();
    entries.sort_unstable_by(|a, b| {
        b.uses
            .cmp(&a.uses)
            .then_with(|| b.last_used.cmp(&a.last_used))
            .then_with(|| a.endpoint.cmp(&b.endpoint))
    });
    entries
}

/// A display name only: never use it to choose an endpoint or checkout path.
pub(super) fn name(endpoint: &str) -> String {
    let path = if let Some((_, authority)) = endpoint.split_once("://") {
        authority
            .split_once('/')
            .map_or(authority, |(_, path)| path)
    } else if let Some((_, path)) = endpoint.split_once(':') {
        path
    } else {
        endpoint
    };
    let parts: Vec<_> = path
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .split('/')
        .collect();
    parts[parts.len().saturating_sub(2)..].join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(index: usize, endpoints: &[(&str, &str)]) -> SessionInfo {
        let mut session = crate::root::fixture::session(index);
        session.volume = Some(ev_protocol::SessionVolume {
            inputs: endpoints
                .iter()
                .map(|(endpoint, branch)| ev_protocol::VolumeInput {
                    repository: (*endpoint).into(),
                    branch: (*branch).into(),
                    commit: "a".repeat(40),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        });
        session
    }

    #[test]
    fn history_counts_sessions_and_keeps_latest_branch_without_pins() {
        let endpoint = "https://github.com/cirocosta/ev";
        let result = recent(vec![
            session(4, &[(endpoint, "old")]),
            session(0, &[(endpoint, "main"), (endpoint, "other")]),
        ]);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].uses, 2);
        assert_eq!(result[0].branch, "main");
        assert_eq!(result[0].name, "cirocosta/ev");
        assert!(result[0].matches("cirocosta"));
    }

    #[test]
    fn history_never_merges_distinct_access_methods() {
        let endpoints = [
            "https://github.com/a/repo.git",
            "git@github.com:a/repo.git",
            "git@alias:a/repo.git",
            "ssh://user@host:2222/a/repo.git",
            "https://github.com/A/repo.git",
        ];
        let result = recent(vec![session(
            0,
            &endpoints.iter().map(|e| (*e, "main")).collect::<Vec<_>>(),
        )]);
        assert_eq!(result.len(), endpoints.len());
        for endpoint in endpoints {
            assert!(result.iter().any(|r| r.endpoint == endpoint));
        }
    }

    #[test]
    fn history_bounds_retained_candidates_and_prefers_frequent_repositories() {
        let mut sessions: Vec<_> = (0..3000)
            .map(|i| {
                session(
                    i,
                    &[(format!("https://host/owner/repo-{i}").as_str(), "main")],
                )
            })
            .collect();
        sessions.push(session(1, &[("https://host/owner/repo-0", "main")]));
        let result = recent(sessions);
        assert_eq!(result.len(), LIMIT);
        assert_eq!(result[0].endpoint, "https://host/owner/repo-0");
    }
}
