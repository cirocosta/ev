//! The synthetic machines' provider configuration: a small catalog with
//! a revision, as a server keeps it, so that a viewer's reads, writes,
//! conflicts and refusals run against something. `alpha` is the machine
//! the viewer's own server runs on; the others are remote, where the
//! connections and logins cannot be managed and the defaults can.

use std::collections::HashMap;

use ev_protocol::providers::{
    AdapterInfo, Assignment, AuthSource, CODEX_REALTIME_MODEL, Config, Connection, Defaults,
    ProviderInfo, Snapshot, WorkAssignment,
};

use crate::providers::{ProviderError, ProviderRequest, Providers};

/// The local machine of the synthetic world.
const LOCAL: &str = "alpha";

/// One machine's configuration.
struct Machine {
    revision: u64,
    config: Config,
    /// What each connection's login is.
    logins: HashMap<String, String>,
}

impl Machine {
    fn new() -> Self {
        let role = |connection: &str, model: &str, enabled, budget| Assignment {
            connection: connection.into(),
            model: model.into(),
            enabled,
            budget,
            ..Assignment::default()
        };
        let mut defaults = Defaults {
            work: WorkAssignment {
                connection: "codex".into(),
                model: "gpt-5".into(),
                effort: "medium".into(),
            },
            background: role("codex", "gpt-5-mini", true, 20),
            decisions: role("codex", "", false, 5),
            realtime: role("codex", CODEX_REALTIME_MODEL, true, 0),
            dictation: role("codex", "", true, 0),
        };
        defaults.realtime.voice = "maple".into();
        Self {
            revision: 1,
            config: Config {
                connections: vec![
                    Connection {
                        id: "codex".into(),
                        name: "Codex".into(),
                        adapter: "codex".into(),
                        ..Connection::default()
                    },
                    Connection {
                        id: "router".into(),
                        name: "Router".into(),
                        adapter: "chat".into(),
                        base_url: "https://router.example/v1".into(),
                        models: vec!["synthetic".into(), "synthetic-large".into()],
                    },
                ],
                defaults,
            },
            logins: HashMap::from([("codex".into(), "auto".into())]),
        }
    }

    fn snapshot(&self, manage: bool) -> Snapshot {
        let providers = self
            .config
            .connections
            .iter()
            .map(|c| {
                let source = self.logins.get(&c.id).cloned().unwrap_or_default();
                ProviderInfo {
                    id: c.id.clone(),
                    name: c.name.clone(),
                    adapter: c.adapter.clone(),
                    capabilities: ["session", "text", "completion-audit", "realtime"]
                        .map(String::from)
                        .to_vec(),
                    models: if c.models.is_empty() {
                        vec!["gpt-5".into(), "gpt-5-mini".into()]
                    } else {
                        c.models.clone()
                    },
                    auth_configured: !source.is_empty(),
                    auth_source: source,
                    problem: String::new(),
                    ..ProviderInfo::default()
                }
            })
            .collect();
        let adapter = |id: &str, name: &str, auth: &str| AdapterInfo {
            id: id.into(),
            name: name.into(),
            capabilities: vec!["session".into(), "text".into()],
            auth: auth.into(),
            models: Vec::new(),
        };
        Snapshot {
            revision: format!("r{}", self.revision),
            config: self.config.clone(),
            effective: self.config.defaults.clone(),
            providers,
            adapters: vec![
                adapter("codex", "Codex", "login"),
                adapter("claude", "Claude", "login"),
                adapter("chat", "Chat API", "key"),
            ],
            overrides: Vec::new(),
            codex_realtime_model: CODEX_REALTIME_MODEL.into(),
            can_manage: manage,
            can_set_defaults: true,
        }
    }
}

/// The configuration of every machine asked about.
#[derive(Default)]
pub(super) struct Store {
    machines: HashMap<String, Machine>,
    /// Writes are applied and their answers lost, as a cut connection
    /// leaves them.
    pub(super) lose_answers: bool,
    /// The keys the server received, in order: what a test reads to see
    /// what was sent. A real server keeps its keys write-only.
    pub(super) keys: Vec<String>,
    /// A key write is refused with this message; `{key}` in it stands for
    /// the key, as a server that echoes what it was given would say it.
    pub(super) refuse_keys: Option<String>,
    /// Answers wait while this is set: the server has acted, and the
    /// caller has not heard yet.
    pub(super) hold: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

fn conflict() -> ProviderError {
    ProviderError {
        message: "provider configuration changed; reload and try again".into(),
        conflict: true,
        uncertain: false,
        code: "conflict".into(),
    }
}

impl Store {
    /// Answers `request` for `machine`.
    pub(super) fn ask(
        &mut self,
        machine: &str,
        request: ProviderRequest,
    ) -> Result<Providers, ProviderError> {
        let local = machine == LOCAL;
        let lose = self.lose_answers && !matches!(request, ProviderRequest::Read);
        let state = self
            .machines
            .entry(machine.to_owned())
            .or_insert_with(Machine::new);
        let current = format!("r{}", state.revision);
        let owner_only = || ProviderError::new("only the machine's own viewer may change this");
        match request {
            ProviderRequest::Read => {}
            ProviderRequest::Settings { revision, config } => {
                if !local {
                    return Err(owner_only());
                }
                if revision != current {
                    return Err(conflict());
                }
                state.config = config;
                state.revision += 1;
            }
            ProviderRequest::Defaults {
                revision, defaults, ..
            } => {
                if revision != current {
                    return Err(conflict());
                }
                state.config.defaults = defaults;
                state.revision += 1;
            }
            ProviderRequest::Auth {
                revision,
                id,
                source,
                key,
            } => {
                if !local {
                    return Err(owner_only());
                }
                if revision != current {
                    return Err(conflict());
                }
                if matches!(source, AuthSource::Key) {
                    self.keys.push(key.clone());
                    if let Some(message) = &self.refuse_keys {
                        let echoed = message
                            .replace("{key}", &key)
                            .replace("{rev}", &key.chars().rev().collect::<String>());
                        return Err(ProviderError::coded(&echoed, "invalid_key"));
                    }
                }
                let how = match source {
                    AuthSource::Key if key.is_empty() => {
                        return Err(ProviderError::new("a key is required"));
                    }
                    AuthSource::Key => "key",
                    AuthSource::Auto => "auto",
                    AuthSource::LoggedOut => "",
                };
                state.logins.insert(id, how.to_owned());
                state.revision += 1;
            }
        }
        if lose {
            return Err(ProviderError::uncertain(
                "connection lost before the answer",
            ));
        }
        Ok(Providers {
            snapshot: state.snapshot(local),
            local,
        })
    }
}
