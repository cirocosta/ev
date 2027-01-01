//! Revisioned machine configuration and destination-bound private credentials.
use crate::{
    Error,
    auth::{Stamp, lock, private_read, private_read_stamped, private_stamp, replace},
};
use ev_protocol::providers::CODEX_REALTIME_MODEL;
use ev_protocol::{Change, Settings};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

pub use ev_protocol::providers::{Assignment, Config, Connection, Defaults, WorkAssignment};
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct AuthRecord {
    #[serde(default)]
    source: String,
    #[serde(default)]
    adapter: String,
    #[serde(default)]
    destination: String,
    #[serde(default)]
    key: String,
}
#[derive(Clone)]
pub struct Store {
    home: PathBuf,
    codex_home: PathBuf,
    environment: BTreeMap<String, String>,
}
/// One connection as provider listings report it. Unlike
/// [`ev_protocol::providers::ProviderInfo`], it always sends
/// `model_efforts`, empty or not, as the wire always has.
#[derive(Debug, Serialize)]
pub struct Row {
    id: String,
    name: String,
    adapter: String,
    models: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_model: Option<String>,
    model_efforts: BTreeMap<&'static str, &'static [&'static str]>,
    capabilities: Vec<&'static str>,
    auth_configured: bool,
    auth_source: String,
    problem: String,
}
/// The provider parts of `GET /v1/info`.
#[derive(Debug)]
pub struct Info {
    /// The work role's settings, with a blank model resolved.
    pub defaults: ev_protocol::Settings,
    /// The role assignments after environment overrides.
    pub effective: Defaults,
    pub providers: Vec<Row>,
    /// Whether the default work adapter carries ev goal tools.
    pub goals: bool,
}
/// Settings parsed from a providers.json, with the stamp of the file they
/// came from; a changed file misses and is read again.
struct Parsed {
    stamp: Stamp,
    config: Config,
    revision: String,
}
static PARSED: Mutex<BTreeMap<PathBuf, Parsed>> = Mutex::new(BTreeMap::new());
const PARSED_PATHS: usize = 16;
fn parsed(path: &Path, stamp: Stamp) -> Option<(Config, String)> {
    let cache = PARSED.lock().ok()?;
    let hit = cache.get(path).filter(|hit| hit.stamp == stamp)?;
    Some((hit.config.clone(), hit.revision.clone()))
}
/// Reads the settings kept for `path` in place, while its stamp stands.
fn peek<T>(path: &Path, stamp: Stamp, read: impl FnOnce(&Config) -> T) -> Option<T> {
    let cache = PARSED.lock().ok()?;
    let hit = cache.get(path).filter(|hit| hit.stamp == stamp)?;
    Some(read(&hit.config))
}
fn remember(path: &Path, stamp: Stamp, config: &Config, revision: &str) {
    let Ok(mut cache) = PARSED.lock() else {
        return;
    };
    if cache.len() >= PARSED_PATHS && !cache.contains_key(path) {
        cache.clear();
    }
    cache.insert(
        path.to_owned(),
        Parsed {
            stamp,
            config: config.clone(),
            revision: revision.to_owned(),
        },
    );
}
impl Store {
    pub(crate) fn codex_home(&self) -> &Path {
        &self.codex_home
    }
    pub fn new(home: PathBuf, codex_home: PathBuf, environment: BTreeMap<String, String>) -> Self {
        Self {
            home,
            codex_home,
            environment,
        }
    }
    pub fn config(&self) -> Result<(Config, String), Error> {
        let path = self.home.join("providers.json");
        let fresh = match private_stamp(&path) {
            Ok(stamp) => match parsed(&path, stamp) {
                Some(hit) => return Ok(hit),
                None => private_read_stamped(&path, 1 << 20),
            },
            Err(e) => Err(e),
        };
        match fresh {
            Ok((bytes, stamp)) => {
                let (config, revision) = Self::parse(&bytes)?;
                remember(&path, stamp, &config, &revision);
                Ok((config, revision))
            }
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => Self::seeded(),
            Err(e) => Err(e),
        }
    }
    /// The built-in settings and their revision; `seed` is pure, so they
    /// are serialized, checked, and hashed once per process.
    fn seeded() -> Result<(Config, String), Error> {
        Self::seeded_kept().cloned()
    }
    fn seeded_kept() -> Result<&'static (Config, String), Error> {
        static SEEDED: OnceLock<(Config, String)> = OnceLock::new();
        if let Some(seeded) = SEEDED.get() {
            return Ok(seeded);
        }
        let parsed = Self::parse(&serde_json::to_vec(&seed())?)?;
        Ok(SEEDED.get_or_init(|| parsed))
    }
    fn parse(bytes: &[u8]) -> Result<(Config, String), Error> {
        let config: Config = serde_json::from_slice(bytes).map_err(|_| {
            Error::Protocol("invalid provider settings JSON; repair or remove the file".into())
        })?;
        validate_stored(&config)?;
        Ok((config, format!("{:x}", Sha256::digest(bytes))))
    }
    pub fn effective(&self) -> Result<Config, Error> {
        let (mut c, _) = self.config()?;
        // config already validated the file; only overrides can invalidate it.
        if !self.overrides(&mut c).is_empty() {
            validate_stored(&c)?;
        }
        Ok(c)
    }
    /// Whether the decisions role is on, as [`Self::effective`] says it.
    /// Listings ask on every request, so while no override applies the
    /// kept settings are read in place rather than copied.
    pub fn decisions_enabled(&self) -> bool {
        let overridden = ["EV_PROVIDER", "EV_MODEL", "EV_EFFORT", "EV_ROUTINES"]
            .iter()
            .any(|name| self.environment.get(*name).is_some_and(|v| !v.is_empty()));
        if !overridden {
            let path = self.home.join("providers.json");
            let kept = match private_stamp(&path) {
                Ok(stamp) => peek(&path, stamp, |c| c.defaults.decisions.enabled),
                // no file: the built-in settings apply.
                Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                    Self::seeded_kept()
                        .ok()
                        .map(|(c, _)| c.defaults.decisions.enabled)
                }
                Err(_) => None,
            };
            if let Some(enabled) = kept {
                return enabled;
            }
        }
        self.effective()
            .is_ok_and(|config| config.defaults.decisions.enabled)
    }
    pub fn connection(&self, id: &str) -> Result<Connection, Error> {
        self.config()?
            .0
            .connections
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| Error::Protocol("unknown provider connection".into()))
    }
    pub fn resolve(&self, role: &str) -> Result<(Connection, Assignment), Error> {
        let config = self.effective()?;
        let (connection, assignment) = resolve_in(&config, role)?;
        Ok((connection.clone(), assignment.clone()))
    }
    /// Resolve an optional role from the same configuration read that checks opt-in.
    pub fn resolve_if_enabled(
        &self,
        role: &str,
    ) -> Result<Option<(Connection, Assignment)>, Error> {
        let config = self.effective()?;
        let assignment = config
            .defaults
            .role(role)
            .ok_or_else(|| Error::Protocol("unknown provider role".into()))?;
        if !assignment.enabled {
            return Ok(None);
        }
        let (connection, assignment) = resolve_in(&config, role)?;
        Ok(Some((connection.clone(), assignment.clone())))
    }
    pub fn defaults(&self) -> Result<ev_protocol::Settings, Error> {
        work_settings(&self.effective()?)
    }
    /// What `GET /v1/info` reports about providers, all from one reading
    /// of the settings; credentials are still checked on every call.
    pub fn info(&self) -> Result<Info, Error> {
        let config = self.effective()?;
        let defaults = work_settings(&config)?;
        let providers: Vec<_> = config.connections.iter().map(|c| self.row(c)).collect();
        let goals = providers
            .iter()
            .any(|row| row.id == defaults.provider && row.capabilities.contains(&"goals-v2"));
        Ok(Info {
            defaults,
            effective: config.defaults,
            providers,
            goals,
        })
    }
    pub fn catalog(&self) -> Result<Value, Error> {
        self.build_catalog(false)
    }
    /// Read the catalog before taking the session lock. Reject unknown
    /// providers before a caller is asked to take control, but resolve the
    /// model and effort against the settings at admission.
    pub fn prepare_change(
        &self,
        change: Change,
    ) -> Result<impl FnOnce(&Settings) -> Result<Change, Error>, Error> {
        let catalog = self.build_catalog(true)?;
        if !change.provider.is_empty() && catalog_provider(&catalog, &change.provider).is_none() {
            return Err(Error::Protocol(format!(
                "unknown provider {:?}",
                change.provider
            )));
        }
        Ok(move |current: &Settings| resolve_change(&catalog, current, change))
    }
    fn build_catalog(&self, for_validation: bool) -> Result<Value, Error> {
        let config = if for_validation {
            // existing sessions use saved connections, not machine assignments.
            // retain picker model ordering for provider-only commands, but do
            // not require the unrelated default assignments to be runnable.
            let (mut config, _) = self.config()?;
            self.overrides(&mut config);
            config
        } else {
            self.effective()?
        };
        Ok(catalog_for(&config, for_validation))
    }
    /// Resolve a new session from one effective provider configuration.
    pub fn session_settings(
        &self,
        provider: &str,
        model: &str,
        effort: &str,
    ) -> Result<Settings, Error> {
        let config = self.effective()?;
        session_settings(&config, provider, model, effort, false)
    }

    /// Preserve implicit native connection models in volume session headers.
    pub fn volume_session_settings(
        &self,
        provider: &str,
        model: &str,
        effort: &str,
    ) -> Result<Settings, Error> {
        let config = self.effective()?;
        session_settings(&config, provider, model, effort, true)
    }

    pub fn read(&self) -> Result<Value, Error> {
        let (c, revision) = self.config()?;
        self.snapshot(&c, &revision)
    }
    fn snapshot(&self, config: &Config, revision: &str) -> Result<Value, Error> {
        let mut effective = config.clone();
        let overrides = self.overrides(&mut effective);
        validate_stored(&effective)?;
        let providers: Vec<_> = config.connections.iter().map(|c| self.row(c)).collect();
        Ok(
            json!({"revision":revision,"config":config,"effective":effective.defaults,"providers":providers,"adapters":adapters(),"overrides":overrides,"codex_realtime_model":CODEX_REALTIME_MODEL}),
        )
    }
    fn row(&self, c: &Connection) -> Row {
        let (auth_source, problem, auth_configured) = match self.credentials(c) {
            Ok((source, _)) => (source, String::new(), true),
            Err(error) => (
                if c.adapter == "claude" {
                    "cli"
                } else {
                    "unavailable"
                }
                .into(),
                error.to_string(),
                false,
            ),
        };
        Row {
            id: c.id.clone(),
            name: c.name.clone(),
            adapter: c.adapter.clone(),
            models: c.models.clone(),
            default_model: (c.adapter == "codex").then(|| codex_model(c, "").to_owned()),
            model_efforts: crate::catalog::model_efforts(&c.adapter),
            capabilities: capabilities(&c.adapter),
            auth_configured,
            auth_source,
            problem,
        }
    }
    pub fn save(&self, revision: &str, config: Config) -> Result<Value, Error> {
        self.update(revision, |_| config)
    }
    pub fn save_defaults(&self, revision: &str, defaults: Defaults) -> Result<Value, Error> {
        self.update(revision, |mut c| {
            c.defaults = defaults;
            c
        })
    }
    fn update(
        &self,
        revision: &str,
        update: impl FnOnce(Config) -> Config,
    ) -> Result<Value, Error> {
        let _lock = lock(&self.home.join(".providers.lock"))?;
        let (c, current) = self.config()?;
        if revision != current {
            return Err(Error::Conflict);
        }
        let config = update(c);
        validate(&config)?;
        let bytes = serde_json::to_vec_pretty(&config)?;
        if bytes.len() > 1 << 20 {
            return Err(Error::Protocol(
                "provider settings exceed size limit".into(),
            ));
        }
        let snapshot = self.snapshot(&config, &format!("{:x}", Sha256::digest(&bytes)))?;
        replace(&self.home.join("providers.json"), &bytes)?;
        Ok(snapshot)
    }
    pub fn set_auth(&self, revision: &str, id: &str, source: &str, key: &str) -> Result<(), Error> {
        let _lock = lock(&self.home.join(".providers.lock"))?;
        let (c, current) = self.config()?;
        if revision != current {
            return Err(Error::Conflict);
        }
        let conn = c
            .connections
            .iter()
            .find(|c| c.id == id)
            .ok_or_else(|| Error::Protocol("unknown provider connection".into()))?;
        let source = if source.is_empty() { "key" } else { source };
        match source {
            "key" if ["codex", "claude"].contains(&conn.adapter.as_str()) => {
                return Err(Error::Credentials(
                    "use the external subscription CLI login".into(),
                ));
            }
            "key" if key.trim().is_empty() || key.len() > 32 << 10 => {
                return Err(Error::Credentials(
                    "provide a nonempty API key within the size limit".into(),
                ));
            }
            "key" | "auto" | "logged-out" => {}
            _ => {
                return Err(Error::Credentials(
                    "select key, auto, or logged-out credentials".into(),
                ));
            }
        }
        let record = AuthRecord {
            source: source.into(),
            adapter: conn.adapter.clone(),
            destination: conn.base_url.clone(),
            key: if source == "key" {
                key.into()
            } else {
                String::new()
            },
        };
        replace(&self.auth_path(id), &serde_json::to_vec(&record)?)
    }
    fn auth_path(&self, id: &str) -> PathBuf {
        self.home.join(format!("provider-{id}-auth.json"))
    }
    pub fn session_enabled(&self, connection: &Connection) -> Result<(), Error> {
        validate_connection(connection)?;
        let record = read_auth(&self.auth_path(&connection.id))?;
        if record.source == "logged-out" {
            return Err(Error::Credentials(
                "provider is logged out; select credentials".into(),
            ));
        }
        if record.source != "auto"
            && (record.adapter != connection.adapter || record.destination != connection.base_url)
        {
            return Err(Error::Credentials(
                "credentials belong to another connection; select credentials again".into(),
            ));
        }
        Ok(())
    }
    pub fn key_for(&self, connection: &Connection) -> Result<String, Error> {
        validate_connection(connection)?;
        self.credentials(connection).map(|(_, key)| key)
    }
    fn credentials(&self, c: &Connection) -> Result<(String, String), Error> {
        let record = read_auth(&self.auth_path(&c.id))?;
        if record.source != "auto"
            && (record.adapter != c.adapter || record.destination != c.base_url)
        {
            return Err(Error::Credentials(
                "credentials belong to another connection; select credentials again".into(),
            ));
        }
        match record.source.as_str() {
            "logged-out" => {
                return Err(Error::Credentials(
                    "provider is logged out; select credentials".into(),
                ));
            }
            "key" => {
                return if record.key.trim().is_empty() {
                    Err(Error::Credentials("saved API key is empty".into()))
                } else {
                    Ok(("key".into(), bare_key(&record.key)?))
                };
            }
            _ => {}
        }
        if c.adapter == "codex" {
            // listing only checks local metadata; it never refreshes tokens or performs network I/O.
            let value = private_read(&self.codex_home.join("auth.json"), 64 << 10)?;
            let value: Value = serde_json::from_slice(&value)
                .map_err(|_| Error::Credentials("check the Codex subscription login".into()))?;
            let token = value["tokens"]["access_token"]
                .as_str()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| {
                    Error::Credentials("run codex login to configure the subscription".into())
                })?;
            return Ok(("subscription".into(), token.into()));
        }
        if c.adapter == "claude" {
            return Err(Error::Credentials(
                "use claude auth status to check the external CLI login".into(),
            ));
        }
        // only a built-in connection reads a key from the environment.
        let variable = match (c.adapter.as_str(), c.id.as_str()) {
            ("router", "ai-model-router") => "AI_MODEL_ROUTER_KEY",
            ("openrouter", "openrouter") => "OPENROUTER_API_KEY",
            _ => "",
        };
        if let Some(key) = self
            .environment
            .get(variable)
            .filter(|v| !v.trim().is_empty())
        {
            let key = bare_key(key).map_err(|e| Error::Credentials(format!("{variable}: {e}")))?;
            return Ok(("environment".into(), key));
        }
        Err(Error::MissingKey {
            connection: c.id.clone(),
            variable,
        })
    }
    fn overrides(&self, c: &mut Config) -> Vec<String> {
        let mut names = Vec::new();
        for name in ["EV_PROVIDER", "EV_MODEL", "EV_EFFORT", "EV_ROUTINES"] {
            let Some(value) = self.environment.get(name).filter(|v| !v.is_empty()) else {
                continue;
            };
            match name {
                "EV_PROVIDER" => {
                    if c.defaults.work.connection != *value {
                        c.defaults.work.connection.clone_from(value);
                        c.defaults.work.model = c
                            .connections
                            .iter()
                            .find(|x| x.id == *value)
                            .and_then(|x| x.models.first())
                            .cloned()
                            .unwrap_or_default();
                    }
                }
                "EV_MODEL" => c.defaults.work.model.clone_from(value),
                "EV_EFFORT" => c.defaults.work.effort.clone_from(value),
                "EV_ROUTINES" if value == "off" => {
                    c.defaults.background.enabled = false;
                    c.defaults.decisions.enabled = false;
                }
                _ => continue,
            }
            names.push(name.into());
        }
        names
    }
}
/// The key without the space or line break that a paste or a secret's file
/// leaves around it. Only one line can go in a request's header.
fn bare_key(key: &str) -> Result<String, Error> {
    let key = key.trim();
    if key.chars().any(char::is_control) {
        return Err(Error::Credentials(
            "the API key has a line break or another control character in it; save only the key"
                .into(),
        ));
    }
    Ok(key.into())
}
fn read_auth(path: &std::path::Path) -> Result<AuthRecord, Error> {
    let mut record = match private_read(path, 64 << 10) {
        Ok(bytes) => serde_json::from_slice::<AuthRecord>(&bytes).map_err(|_| {
            Error::Credentials("invalid provider credentials; select credentials again".into())
        })?,
        Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => AuthRecord::default(),
        Err(_) => {
            return Err(Error::Credentials(
                "cannot read private provider credentials".into(),
            ));
        }
    };
    if record.source.is_empty() {
        record.source = "auto".into();
    }
    if !["auto", "key", "logged-out"].contains(&record.source.as_str()) {
        return Err(Error::Credentials(
            "invalid provider credential source".into(),
        ));
    }
    Ok(record)
}
pub fn capabilities(adapter: &str) -> Vec<&'static str> {
    match adapter {
        "codex" => vec!["session", "text", "realtime", "transcription", "goals-v2"],
        "claude" => vec!["session"],
        "router" | "openrouter" | "chat" => vec!["session", "text", "goals-v2"],
        "typesafe" => vec!["completion-audit"],
        _ => vec![],
    }
}
pub fn supports(adapter: &str, capability: &str) -> bool {
    capabilities(adapter).contains(&capability)
}
pub fn adapters() -> Value {
    json!([("codex","Codex","subscription"),("claude","Claude Code","cli"),("router","Router","api-key"),("openrouter","OpenRouter","api-key"),("chat","Chat Completions","api-key"),("typesafe","Typesafe","api-key")].map(|(id,name,auth)|json!({"id":id,"name":name,"capabilities":capabilities(id),"auth":auth,"models":[]})))
}
fn default_models(adapter: &str) -> Vec<String> {
    if adapter == "openrouter" {
        return vec!["z-ai/glm-5.3-flash".into()];
    }
    crate::catalog::builtin(adapter)
        .into_iter()
        .map(|m| m.id)
        .collect()
}
fn seed() -> Config {
    let mut config = Config {
        connections: vec![],
        defaults: Defaults::default(),
    };
    for (id, name, adapter) in [
        ("codex", "Codex", "codex"),
        ("claude", "Claude Code", "claude"),
        ("ai-model-router", "Router", "router"),
        ("openrouter", "OpenRouter", "openrouter"),
        ("typesafe", "Typesafe", "typesafe"),
    ] {
        // the preferred models lead; the rest of the built-in catalog follows.
        let mut models = default_models(adapter);
        for model in crate::catalog::builtin(adapter) {
            if !models.contains(&model.id) {
                models.push(model.id);
            }
        }
        config.connections.push(Connection {
            id: id.into(),
            name: name.into(),
            adapter: adapter.into(),
            models,
            base_url: String::new(),
        });
    }
    config.defaults.work = WorkAssignment {
        connection: "codex".into(),
        model: "gpt-6.1-terra".into(),
        effort: "low".into(),
    };
    config.defaults.background = Assignment {
        connection: "codex".into(),
        model: "gpt-6-luna".into(),
        effort: "low".into(),
        enabled: false,
        budget: 120,
        voice: String::new(),
    };
    config.defaults.decisions = Assignment {
        connection: "typesafe".into(),
        model: "jev-1.14.0".into(),
        budget: 20,
        ..Assignment::default()
    };
    config.defaults.realtime = Assignment {
        connection: "codex".into(),
        model: CODEX_REALTIME_MODEL.into(),
        voice: "maple".into(),
        enabled: false,
        ..Assignment::default()
    };
    config.defaults.dictation = Assignment {
        connection: "codex".into(),
        enabled: true,
        ..Assignment::default()
    };
    config
}
pub fn safe_url(raw: &str) -> bool {
    let Ok(url) = url::Url::parse(raw) else {
        return false;
    };
    if url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    // host_str keeps an IPv6 address's brackets; match the parsed host.
    url.scheme() == "https"
        || url.scheme() == "http"
            && match url.host() {
                Some(url::Host::Domain(domain)) => domain == "localhost",
                Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                None => false,
            }
}
fn validate_connection(c: &Connection) -> Result<(), Error> {
    let id = c.id.as_bytes();
    let valid = !id.is_empty()
        && id.len() <= 64
        && id[0].is_ascii_lowercase()
        && id
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-');
    if !valid
        || c.name.trim().is_empty()
        || c.name.len() > 256
        || c.name.chars().any(char::is_control)
    {
        return Err(Error::Protocol(
            "connection needs a valid ID and name".into(),
        ));
    }
    if capabilities(&c.adapter).is_empty() {
        return Err(Error::Protocol("unknown adapter".into()));
    }
    if ["codex", "claude"].contains(&c.adapter.as_str()) && c.id != c.adapter {
        return Err(Error::Protocol(
            "subscription connection ID must equal its adapter".into(),
        ));
    }
    if c.adapter == "chat" && !safe_url(&c.base_url) {
        return Err(Error::Protocol(
            "chat requires HTTPS or loopback HTTP without credentials, query, or fragment".into(),
        ));
    }
    if c.adapter != "chat" && !c.base_url.is_empty() {
        return Err(Error::Protocol(
            "only chat connections accept a base URL".into(),
        ));
    }
    if c.models.iter().any(|m| !valid_model_id(m)) {
        return Err(Error::Protocol("invalid model ID".into()));
    }
    if c.adapter == "claude" && c.models.iter().any(|m| crate::claude::is_alias(m)) {
        return Err(claude_alias());
    }
    Ok(())
}

fn valid_model_id(model: &str) -> bool {
    !model.trim().is_empty() && model.len() <= 512 && !model.chars().any(char::is_control)
}

fn claude_alias() -> Error {
    Error::Protocol("select an exact Claude model ID, such as claude-sonnet-5-5".into())
}

fn resolve_in<'a>(
    config: &'a Config,
    role: &str,
) -> Result<(&'a Connection, &'a Assignment), Error> {
    let assignment = config
        .defaults
        .role(role)
        .ok_or_else(|| Error::Protocol("unknown provider role".into()))?;
    if !assignment.enabled {
        return Err(Error::Protocol(format!("{role} provider role is disabled")));
    }
    let connection = config
        .connections
        .iter()
        .find(|c| c.id == assignment.connection)
        .ok_or_else(|| Error::Protocol("provider connection is unavailable".into()))?;
    Ok((connection, assignment))
}
fn session_settings(
    config: &Config,
    provider: &str,
    model: &str,
    effort: &str,
    volume: bool,
) -> Result<Settings, Error> {
    let catalog = catalog_for(config, true);
    let mut settings = work_settings(config)?;
    let mut selected = model;
    let mut inherit_model = false;
    if volume && !provider.is_empty() && model.is_empty() {
        let connection = config
            .connections
            .iter()
            .find(|c| c.id == provider)
            .filter(|c| supports(&c.adapter, "session"))
            .ok_or_else(|| Error::Protocol(format!("unknown provider {provider:?}")))?;
        if let Some(first) = connection.models.first() {
            selected = first;
        } else if let Some(effective) = crate::selected_session_model(connection, "") {
            // Validate the model a native adapter currently resolves, then
            // preserve the empty selection for future configuration changes.
            selected = effective;
            inherit_model = true;
        }
        if (inherit_model || !connection.models.is_empty())
            && (!valid_model_id(selected)
                || (connection.adapter == "claude" && !crate::claude::is_exact_model(selected)))
        {
            return Err(Error::Protocol(format!(
                "default model {selected:?} for provider {provider:?} is invalid; specify an exact model ID"
            )));
        }
    }
    if !provider.is_empty() && provider != settings.provider {
        settings.model = switch_model(&catalog, provider, selected)?.into();
        provider.clone_into(&mut settings.provider);
    } else if !selected.is_empty() {
        selected.clone_into(&mut settings.model);
    }
    if settings.model.is_empty() {
        return Err(Error::Protocol(
            "provider has no default model; specify a model".into(),
        ));
    }
    if !effort.is_empty() {
        effort.clone_into(&mut settings.effort);
    }
    validate_selection(
        &catalog,
        &settings.provider,
        &settings.model,
        &settings.effort,
    )?;
    if inherit_model {
        settings.model.clear();
    }
    Ok(settings)
}

fn work_settings(config: &Config) -> Result<ev_protocol::Settings, Error> {
    let a = &config.defaults.work;
    let connection = config
        .connections
        .iter()
        .find(|c| c.id == a.connection)
        .ok_or_else(|| Error::Protocol("provider connection is unavailable".into()))?;
    let model = if !a.model.is_empty() {
        a.model.clone()
    } else if connection.adapter == "codex" {
        codex_model(connection, "").into()
    } else {
        connection
            .models
            .first()
            .cloned()
            .or_else(|| default_models(&connection.adapter).into_iter().next())
            .unwrap_or_default()
    };
    Ok(ev_protocol::Settings {
        provider: a.connection.clone(),
        model,
        effort: a.effort.clone(),
    })
}
pub(crate) fn codex_model<'a>(connection: &'a Connection, model: &'a str) -> &'a str {
    if model.is_empty() {
        connection
            .models
            .first()
            .map_or("gpt-6.1-terra", String::as_str)
    } else {
        model
    }
}

fn catalog_for(config: &Config, for_validation: bool) -> Value {
    let providers: Vec<_> = config
        .connections
        .iter()
        .filter(|c| supports(&c.adapter, "session"))
        .map(|c| {
            let mut models = Vec::new();
            if c.id == config.defaults.work.connection && !config.defaults.work.model.is_empty() {
                models.push(config.defaults.work.model.clone());
            }
            for id in if c.models.is_empty() {
                default_models(&c.adapter)
            } else {
                c.models.clone()
            } {
                if !models.contains(&id) {
                    models.push(id);
                }
            }
            let efforts: &[&str] = match (c.adapter.as_str(), for_validation) {
                ("claude", true) => crate::claude::EFFORTS,
                ("claude", false) => &["low", "medium", "high"],
                (_, true) => &[],
                (_, false) => &["minimal", "low", "medium", "high"],
            };
            let mut entry = json!({
                "name": c.id, "models": models, "efforts": efforts,
                "model_efforts": crate::catalog::model_efforts(&c.adapter)
            });
            if for_validation {
                entry["adapter"] = json!(c.adapter);
            }
            if for_validation
                && let Some(model) = models.first()
                && (!valid_model_id(model)
                    || (c.adapter == "claude" && !crate::claude::is_exact_model(model)))
            {
                entry["invalid_default_model"] = json!(true);
            }
            if c.adapter == "codex" {
                entry["default_model"] = json!(codex_model(c, ""));
                if for_validation {
                    entry["legacy_efforts"] = json!(crate::codex::LEGACY_EFFORTS);
                }
            }
            entry
        })
        .collect();
    let models = providers
        .first()
        .and_then(|p| p.get("models"))
        .cloned()
        .unwrap_or_else(|| json!([]));
    json!({"models":models,"providers":providers,"efforts":["minimal","low","medium","high"]})
}

pub fn validate(config: &Config) -> Result<(), Error> {
    validate_config(config, true)
}

fn validate_stored(config: &Config) -> Result<(), Error> {
    // old files may contain Claude's formerly accepted empty or minimal effort.
    validate_config(config, false)
}

fn validate_config(config: &Config, strict: bool) -> Result<(), Error> {
    let mut seen = HashSet::new();
    for c in &config.connections {
        validate_connection(c)?;
        if !seen.insert(&c.id) {
            return Err(Error::Protocol("duplicate connection ID".into()));
        }
    }
    let work = &config.defaults.work;
    let connection = config.connections.iter().find(|c| c.id == work.connection);
    validate_model(
        "work",
        &work.connection,
        &work.model,
        &work.effort,
        connection,
        strict,
    )?;
    validate_role_connection("work", "session", &work.model, connection)?;
    for (role, a) in config.defaults.named_roles() {
        if a.voice.len() > 128 || a.voice.chars().any(char::is_control) {
            return Err(Error::Protocol("invalid assignment value".into()));
        }
        let connection = config.connections.iter().find(|c| c.id == a.connection);
        validate_model(role, &a.connection, &a.model, &a.effort, connection, strict)?;
        if a.budget < 0 || a.enabled && ["background", "decisions"].contains(&role) && a.budget <= 0
        {
            return Err(Error::Protocol(
                "enabled role requires a positive budget".into(),
            ));
        }
        if !a.enabled && a.connection.is_empty() {
            continue;
        }
        let capability = match role {
            "background" => "text",
            "decisions" => "completion-audit",
            "realtime" => "realtime",
            _ => "transcription",
        };
        validate_role_connection(role, capability, &a.model, connection)?;
        if role == "decisions" && !a.model.is_empty() && a.model != "jev-1.14.0" {
            return Err(Error::Protocol("unsupported completion audit model".into()));
        }
        if role == "realtime"
            && !a.voice.is_empty()
            && ![
                "arbor", "breeze", "cove", "ember", "juniper", "maple", "sol", "spruce", "vale",
            ]
            .contains(&a.voice.trim().to_ascii_lowercase().as_str())
        {
            return Err(Error::Protocol("unsupported realtime voice".into()));
        }
        if role == "realtime" && a.model != CODEX_REALTIME_MODEL
            || role == "dictation" && !a.model.is_empty()
        {
            return Err(Error::Protocol("invalid role model".into()));
        }
    }
    Ok(())
}

fn validate_model(
    role: &str,
    id: &str,
    model: &str,
    effort: &str,
    connection: Option<&Connection>,
    strict: bool,
) -> Result<(), Error> {
    if [id, model]
        .into_iter()
        .any(|s| s.chars().any(char::is_control))
        || model.len() > 512
        || effort.len() > 64
    {
        return Err(Error::Protocol("invalid assignment value".into()));
    }
    if role == "work" && connection.is_some_and(|c| c.adapter == "claude") {
        return if crate::claude::EFFORTS.contains(&effort)
            || (!strict && matches!(effort, "" | "minimal"))
        {
            Ok(())
        } else {
            Err(Error::Protocol(format!(
                "{role}: effort is unsupported for the selected model"
            )))
        };
    }
    let common = matches!(effort, "" | "minimal" | "low" | "medium" | "high");
    let known_codex = connection
        .filter(|c| c.adapter == "codex")
        .and_then(|c| crate::catalog::codex_efforts(codex_model(c, model)));
    if !common && !known_codex.is_some_and(|efforts| efforts.contains(&effort)) {
        return Err(Error::Protocol(format!(
            "{role}: effort is unsupported for the selected model"
        )));
    }
    Ok(())
}

fn validate_role_connection(
    role: &str,
    capability: &str,
    model: &str,
    connection: Option<&Connection>,
) -> Result<(), Error> {
    let c = connection
        .ok_or_else(|| Error::Protocol(format!("{role}: select an existing connection")))?;
    if !supports(&c.adapter, capability) {
        return Err(Error::Protocol(format!(
            "{role}: connection does not support this role"
        )));
    }
    if c.adapter == "claude" && crate::claude::is_alias(model) {
        return Err(claude_alias());
    }
    if c.adapter == "chat" && model.trim().is_empty() {
        return Err(Error::Protocol("chat requires a model".into()));
    }
    Ok(())
}

fn resolve_change(
    catalog: &Value,
    current: &Settings,
    mut change: Change,
) -> Result<Change, Error> {
    let current_provider = nonempty(&current.provider).unwrap_or("codex");
    let provider = nonempty(&change.provider).unwrap_or(current_provider);
    if provider != current_provider && change.model.is_empty() {
        change.model = switch_model(catalog, provider, "")?.into();
    }
    let model = nonempty(&change.model).unwrap_or(&current.model);
    if change.effort.is_empty() && provider == current_provider && model == current.model {
        // a no-op may refer to a historical selection no longer in the catalog.
        return Ok(change);
    }
    let effort = nonempty(&change.effort).unwrap_or(&current.effort);
    validate_selection(catalog, provider, model, effort)?;
    Ok(change)
}

fn validate_selection(
    catalog: &Value,
    provider: &str,
    model: &str,
    effort: &str,
) -> Result<(), Error> {
    if !model.is_empty() && !valid_model_id(model) {
        return Err(Error::Protocol("invalid model ID".into()));
    }
    let Some(entry) = catalog_provider(catalog, provider) else {
        return Ok(());
    };
    let model = nonempty(model)
        .or_else(|| entry["default_model"].as_str())
        .unwrap_or_default();
    if entry["adapter"] == "claude" && !crate::claude::is_exact_model(model) {
        return Err(Error::Protocol(
            "select an exact Claude model ID, such as claude-sonnet-5-5".into(),
        ));
    }
    let Some(allowed) = entry["model_efforts"][model]
        .as_array()
        .or_else(|| entry["efforts"].as_array())
    else {
        return Ok(());
    };
    let accepts = |values: &[Value]| values.iter().any(|value| value.as_str() == Some(effort));
    if !allowed.is_empty()
        && !accepts(allowed)
        && !entry["legacy_efforts"]
            .as_array()
            .is_some_and(|values| accepts(values))
    {
        let allowed = allowed.iter().filter_map(Value::as_str).collect::<Vec<_>>();
        return Err(Error::Protocol(format!(
            "effort {effort:?} is not supported for model {model:?} on provider {provider:?}; allowed efforts: {}",
            allowed.join(", ")
        )));
    }
    Ok(())
}

fn nonempty(value: &str) -> Option<&str> {
    (!value.is_empty()).then_some(value)
}

fn catalog_provider<'a>(catalog: &'a Value, provider: &str) -> Option<&'a Value> {
    catalog["providers"]
        .as_array()?
        .iter()
        .find(|p| p["name"].as_str() == Some(provider))
}

fn switch_model<'a>(catalog: &'a Value, provider: &str, model: &'a str) -> Result<&'a str, Error> {
    let entry = catalog_provider(catalog, provider)
        .ok_or_else(|| Error::Protocol(format!("unknown provider {provider:?}")))?;
    if !model.is_empty() {
        return Ok(model);
    }
    let default = entry["models"][0].as_str().unwrap_or_default();
    if entry["invalid_default_model"].as_bool() == Some(true) {
        return Err(Error::Protocol(format!(
            "default model {default:?} for provider {provider:?} is invalid; specify an exact model ID"
        )));
    }
    nonempty(default)
        .ok_or_else(|| Error::Protocol("provider has no default model; specify a model".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};
    fn store_in(temp: &tempfile::TempDir) -> Store {
        Store::new(
            temp.path().to_path_buf(),
            temp.path().join("codex"),
            BTreeMap::new(),
        )
    }
    #[test]
    fn session_selection_rejects_malformed_models_but_keeps_custom_ids() {
        let temp = tempfile::tempdir().unwrap();
        let store = store_in(&temp);
        let current = store
            .session_settings("codex", "custom/model-v1", "high")
            .unwrap();
        for model in [" ".to_owned(), "bad\nmodel".to_owned(), "a".repeat(513)] {
            assert!(
                store.session_settings("codex", &model, "high").is_err(),
                "create {model:?}"
            );
            let change = Change {
                model: model.clone(),
                ..Change::default()
            };
            assert!(
                store.prepare_change(change).unwrap()(&current).is_err(),
                "change {model:?}"
            );
        }
        assert_eq!(current.model, "custom/model-v1");
        let (mut config, revision) = store.config().unwrap();
        config.defaults.work.model = " ".into();
        store.save(&revision, config).unwrap();
        assert!(
            store.session_settings("", "", "").is_err(),
            "implicit default"
        );
    }

    #[test]
    fn claude_work_effort_matches_runtime() {
        let mut config = seed();
        config.defaults.work.connection = "claude".into();
        config.defaults.work.model = "claude-sonnet-5-5".into();
        for effort in ["low", "medium", "high", "xhigh", "max"] {
            config.defaults.work.effort = effort.into();
            assert!(validate(&config).is_ok(), "{effort}");
        }
        for effort in ["", "minimal"] {
            config.defaults.work.effort = effort.into();
            assert!(validate(&config).is_err(), "{effort:?}");
            assert!(validate_stored(&config).is_ok(), "{effort:?}");
        }
    }
    #[test]
    fn codex_advertises_the_default_of_a_blank_assignment() {
        let temp = tempfile::tempdir().unwrap();
        let store = store_in(&temp);
        let (mut config, revision) = store.config().unwrap();
        let codex = config
            .connections
            .iter_mut()
            .find(|c| c.id == "codex")
            .unwrap();
        codex.models.clear();
        config.defaults.work.model.clear();
        config.defaults.work.effort = "max".into();
        store.save(&revision, config).unwrap();

        let snapshot: ev_protocol::providers::Snapshot =
            serde_json::from_value(store.read().unwrap()).unwrap();
        assert_eq!(snapshot.config.defaults.work.model, "");
        assert_eq!(snapshot.config.defaults.work.effort, "max");
        let settings = store.defaults().unwrap();
        assert_eq!(settings.model, "gpt-6.1-terra");
        assert_eq!(settings.effort, "max");
        let codex = store.read().unwrap()["providers"][0].clone();
        assert_eq!(codex["models"], json!([]));
        assert_eq!(codex["default_model"], settings.model);
        assert_eq!(
            store.catalog().unwrap()["providers"][0]["default_model"],
            settings.model
        );
        assert_eq!(
            codex["model_efforts"][&settings.model],
            json!(["low", "medium", "high", "xhigh", "max"])
        );
    }

    #[test]
    fn router_offers_three_tiers_and_defaults_to_smart() {
        let temp = tempfile::tempdir().unwrap();
        let store = store_in(&temp);
        let (mut config, revision) = store.config().unwrap();
        let router = config
            .connections
            .iter_mut()
            .find(|c| c.adapter == "router")
            .unwrap();
        assert_eq!(router.models, ["Smart", "Fast", "Heavy"]);
        router.models.clear();
        config.defaults.work.connection = "ai-model-router".into();
        config.defaults.work.model.clear();
        store.save(&revision, config).unwrap();
        assert_eq!(store.defaults().unwrap().model, "Smart");
        let catalog = store.catalog().unwrap();
        let router = catalog["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "ai-model-router")
            .unwrap();
        assert_eq!(router["models"], json!(["Smart", "Fast", "Heavy"]));
    }

    #[test]
    fn claude_picker_aliases_are_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let mut config = seed();
        let claude = config
            .connections
            .iter_mut()
            .find(|c| c.adapter == "claude")
            .unwrap();
        assert_eq!(
            claude.models,
            ["claude-sonnet-5-5", "claude-opus-5-5", "claude-haiku-5-5"]
        );
        claude.models.push("sonnet".into());
        let path = temp.path().join("providers.json");
        replace(&path, &serde_json::to_vec(&config).unwrap()).unwrap();
        let store = store_in(&temp);
        assert!(store.config().is_err());
        let mut config = seed();
        config.defaults.work.connection = "claude".into();
        config.defaults.work.model = "opus".into();
        assert!(validate(&config).is_err());
        config.defaults.work.model = "claude-opus-5-5".into();
        validate(&config).unwrap();
    }
    fn chat(c: &mut Config, url: &str) {
        c.connections.push(Connection {
            id: "custom".into(),
            name: "Custom".into(),
            adapter: "chat".into(),
            base_url: url.into(),
            models: vec!["m".into()],
        });
    }
    #[test]
    fn absent_settings_use_built_in_defaults_and_ignore_settings_json() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join("settings.json"),
            br#"{"provider":"openrouter"}"#,
        )
        .unwrap();
        let store = store_in(&temp);
        let (config, _) = store.config().unwrap();
        assert_eq!(config.defaults.work.connection, "codex");
        assert_eq!(config.defaults.work.model, "gpt-6.1-terra");
        assert_eq!(store.defaults().unwrap().model, "gpt-6.1-terra");
        assert_eq!(config.defaults.background.model, "gpt-6-luna");
        assert!(!config.defaults.background.enabled);
        assert_eq!(config.defaults.realtime.model, "gpt-live-1.1-codex");
        assert!(!config.defaults.realtime.enabled);
        assert_eq!(
            store.read().unwrap()["codex_realtime_model"],
            "gpt-live-1.1-codex"
        );
        let codex = config.connections.iter().find(|c| c.id == "codex").unwrap();
        assert_eq!(
            codex.models,
            [
                "gpt-6.1-terra",
                "gpt-6.2-sol",
                "gpt-6.2-astra",
                "gpt-6-luna"
            ]
        );
        assert_eq!(store.catalog().unwrap()["models"], json!(codex.models));
        assert!(!temp.path().join("providers.json").exists());
    }
    #[test]
    fn saved_optional_roles_stay_enabled() {
        let temp = tempfile::tempdir().unwrap();
        let store = store_in(&temp);
        let (mut config, revision) = store.config().unwrap();
        config.defaults.background.enabled = true;
        config.defaults.realtime.enabled = true;
        store.save_defaults(&revision, config.defaults).unwrap();

        assert!(store.resolve("background").is_ok());
        assert!(store.resolve("realtime").is_ok());
    }
    #[test]
    fn saved_work_model_is_not_replaced_by_built_in_default() {
        let temp = tempfile::tempdir().unwrap();
        let store = store_in(&temp);
        let (mut config, revision) = store.config().unwrap();
        config.defaults.work.model = "gpt-6.1-sol".into();
        store.save(&revision, config).unwrap();
        assert_eq!(store.defaults().unwrap().model, "gpt-6.1-sol");
    }
    #[test]
    fn work_is_required_without_an_enable_setting() {
        let mut config = seed();
        let work = &serde_json::to_value(&config).unwrap()["defaults"]["work"];
        assert_eq!(
            work,
            &json!({"connection":"codex","model":"gpt-6.1-terra","effort":"low"})
        );
        assert_eq!(work_settings(&config).unwrap().effort, "low");
        config.defaults.work.connection.clear();
        assert!(validate(&config).is_err());
    }

    #[test]
    fn adapter_auth_files_do_not_supply_built_in_keys() {
        let temp = tempfile::tempdir().unwrap();
        replace(
            &temp.path().join("openrouter-auth.json"),
            br#"{"source":"key","key":"old-secret"}"#,
        )
        .unwrap();
        let store = store_in(&temp);
        let connection = store.connection("openrouter").unwrap();
        assert!(store.key_for(&connection).is_err());
    }
    #[test]
    fn discovery_reports_only_local_auth_readiness_without_secrets_or_requests() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(
            temp.path().to_path_buf(),
            temp.path().join("codex"),
            BTreeMap::from([("OPENROUTER_API_KEY".into(), "environment-secret".into())]),
        );
        let (mut config, revision) = store.config().unwrap();
        // an unreachable endpoint proves discovery does not need a live provider.
        chat(&mut config, "http://127.0.0.1:1/v1");
        let snapshot = store.save(&revision, config).unwrap();
        let revision = snapshot["revision"].as_str().unwrap();
        store
            .set_auth(revision, "custom", "key", "saved-secret")
            .unwrap();
        let snapshot = store.read().unwrap();
        let providers = snapshot["providers"].as_array().unwrap();
        let custom = providers.iter().find(|p| p["id"] == "custom").unwrap();
        assert_eq!(custom["auth_configured"], true);
        assert_eq!(custom["auth_source"], "key");
        assert_eq!(custom["problem"], "");
        let router = providers.iter().find(|p| p["id"] == "openrouter").unwrap();
        assert_eq!(router["auth_configured"], true);
        assert_eq!(router["auth_source"], "environment");
        let claude = providers.iter().find(|p| p["id"] == "claude").unwrap();
        assert_eq!(claude["auth_configured"], false);
        assert_eq!(claude["auth_source"], "cli");
        let codex = providers.iter().find(|p| p["id"] == "codex").unwrap();
        assert_eq!(codex["auth_configured"], false);
        for secret in ["saved-secret", "environment-secret"] {
            assert!(!snapshot.to_string().contains(secret));
        }
        store
            .set_auth(revision, "custom", "logged-out", "")
            .unwrap();
        let snapshot = store.read().unwrap();
        let custom = snapshot["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "custom")
            .unwrap();
        assert_eq!(custom["auth_configured"], false);
        assert!(custom["problem"].as_str().unwrap().contains("logged out"));
        assert!(!snapshot.to_string().contains("saved-secret"));
    }
    #[test]
    fn subscription_logged_out_selection_is_enforced_before_runtime_creation() {
        let temp = tempfile::tempdir().unwrap();
        let store = store_in(&temp);
        let (_, rev) = store.config().unwrap();
        let connection = store.connection("claude").unwrap();
        assert!(store.session_enabled(&connection).is_ok());
        store.set_auth(&rev, "claude", "logged-out", "").unwrap();
        assert!(store.session_enabled(&connection).is_err());
    }
    #[test]
    fn stale_auth_writes_cannot_bind_key_to_new_destination() {
        let temp = tempfile::tempdir().unwrap();
        let store = store_in(&temp);
        let (mut config, rev) = store.config().unwrap();
        chat(&mut config, "https://first.example/v1");
        let snap = store.save(&rev, config).unwrap();
        let old = snap["revision"].as_str().unwrap();
        store.set_auth(old, "custom", "key", "secret-a").unwrap();
        let (mut config, _) = store.config().unwrap();
        let captured = config.connections.last().unwrap().clone();
        config.connections.last_mut().unwrap().base_url = "https://second.example/v1".into();
        let snap = store.save(old, config).unwrap();
        assert!(matches!(
            store.set_auth(old, "custom", "key", "secret-b"),
            Err(Error::Conflict)
        ));
        assert!(store.key_for(&store.connection("custom").unwrap()).is_err());
        assert_eq!(store.key_for(&captured).unwrap(), "secret-a");
        assert!(!snap.to_string().contains("secret-a"));
    }
    #[test]
    fn logged_out_and_explicit_keys_do_not_fall_back_to_environment() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(
            temp.path().to_path_buf(),
            temp.path().join("codex"),
            BTreeMap::from([("OPENROUTER_API_KEY".into(), "env-key".into())]),
        );
        let (_, rev) = store.config().unwrap();
        let c = store.connection("openrouter").unwrap();
        assert_eq!(store.key_for(&c).unwrap(), "env-key");
        store
            .set_auth(&rev, "openrouter", "key", "saved-key")
            .unwrap();
        assert_eq!(store.key_for(&c).unwrap(), "saved-key");
        store
            .set_auth(&rev, "openrouter", "logged-out", "")
            .unwrap();
        assert!(store.key_for(&c).is_err());
    }
    #[test]
    fn a_key_loses_the_line_break_it_was_pasted_with() {
        let temp = tempfile::tempdir().unwrap();
        let key = |saved: &str, environment: &str| {
            let store = Store::new(
                temp.path().to_path_buf(),
                temp.path().join("codex"),
                BTreeMap::from([("OPENROUTER_API_KEY".into(), environment.into())]),
            );
            let revision = store.config().unwrap().1;
            let source = if saved.is_empty() { "auto" } else { "key" };
            store
                .set_auth(&revision, "openrouter", source, saved)
                .unwrap();
            store.key_for(&store.connection("openrouter").unwrap())
        };
        assert_eq!(key("", "sk-environment\n").unwrap(), "sk-environment");
        assert_eq!(key(" sk-saved\r\n", "").unwrap(), "sk-saved");
        // the error names the cause and never the key.
        for refused in [key("sk-one\nsk-two", ""), key("", "sk-one\nsk-two")] {
            let error = refused.unwrap_err().to_string();
            assert!(error.contains("line break"), "{error}");
            assert!(!error.contains("sk-"), "{error}");
        }
    }
    /// A store with the chat connection `custom` added and no key saved.
    fn store_with_chat(temp: &tempfile::TempDir, environment: &[(&str, &str)]) -> Store {
        let store = Store::new(
            temp.path().to_path_buf(),
            temp.path().join("codex"),
            environment
                .iter()
                .map(|(name, value)| ((*name).into(), (*value).into()))
                .collect(),
        );
        let (mut config, revision) = store.config().unwrap();
        chat(&mut config, "https://first.example/v1");
        store.save(&revision, config).unwrap();
        store
    }
    #[test]
    fn a_connection_without_a_key_names_itself_and_its_repair() {
        let temp = tempfile::tempdir().unwrap();
        // another connection's key and a key left in an unselected record
        // must not reach the text.
        let store = store_with_chat(&temp, &[("AI_MODEL_ROUTER_KEY", "environment-secret")]);
        replace(
            &temp.path().join("provider-custom-auth.json"),
            br#"{"source":"auto","key":"leftover-secret"}"#,
        )
        .unwrap();
        let error = store
            .key_for(&store.connection("custom").unwrap())
            .unwrap_err();
        assert!(
            matches!(&error, Error::MissingKey { connection, variable: "" } if connection == "custom"),
            "{error:?}"
        );
        assert_eq!(
            error.to_string(),
            "connection custom has no API key; save one in the viewer's settings or with PUT /v1/providers/custom/credentials"
        );
        // a built-in connection also takes its key from the server's environment.
        let error = store
            .key_for(&store.connection("openrouter").unwrap())
            .unwrap_err();
        assert!(
            matches!(
                &error,
                Error::MissingKey { connection, variable: "OPENROUTER_API_KEY" }
                    if connection == "openrouter"
            ),
            "{error:?}"
        );
        assert_eq!(
            error.to_string(),
            "connection openrouter has no API key; save one in the viewer's settings or with PUT /v1/providers/openrouter/credentials, or set OPENROUTER_API_KEY in the server's environment"
        );
        // a turn's provider fails the same way, before any request.
        let factory = crate::Factory {
            home: temp.path().to_path_buf(),
            codex_home: temp.path().join("codex"),
            version: String::new(),
            environment: BTreeMap::new(),
        };
        assert!(matches!(
            factory.provider("custom", "", "").err(),
            Some(Error::MissingKey { connection, .. }) if connection == "custom"
        ));
        let listing = store.read().unwrap().to_string();
        assert!(listing.contains("connection custom has no API key"));
        for secret in ["leftover-secret", "environment-secret"] {
            assert!(!listing.contains(secret));
        }
    }
    #[test]
    fn other_credential_errors_keep_their_text() {
        let temp = tempfile::tempdir().unwrap();
        let store = store_with_chat(&temp, &[]);
        let text = |id: &str| {
            store
                .credentials(&store.connection(id).unwrap())
                .unwrap_err()
                .to_string()
        };
        let record = |id: &str, bytes: &[u8]| {
            replace(&temp.path().join(format!("provider-{id}-auth.json")), bytes).unwrap();
        };
        assert_eq!(
            text("claude"),
            "use claude auth status to check the external CLI login"
        );
        let login = temp.path().join("codex/auth.json");
        replace(&login, b"not json").unwrap();
        assert_eq!(text("codex"), "check the Codex subscription login");
        replace(&login, br#"{"tokens":{"access_token":""}}"#).unwrap();
        assert_eq!(
            text("codex"),
            "run codex login to configure the subscription"
        );
        record(
            "custom",
            br#"{"source":"logged-out","adapter":"chat","destination":"https://first.example/v1"}"#,
        );
        assert_eq!(text("custom"), "provider is logged out; select credentials");
        record(
            "custom",
            br#"{"source":"key","adapter":"chat","destination":"https://other.example/v1","key":"k"}"#,
        );
        assert_eq!(
            text("custom"),
            "credentials belong to another connection; select credentials again"
        );
        record(
            "custom",
            br#"{"source":"key","adapter":"chat","destination":"https://first.example/v1","key":" "}"#,
        );
        assert_eq!(text("custom"), "saved API key is empty");
        record("custom", b"not json");
        assert_eq!(
            text("custom"),
            "invalid provider credentials; select credentials again"
        );
    }
    #[test]
    fn revision_covers_exact_bytes_and_unknown_fields_fail() {
        let temp = tempfile::tempdir().unwrap();
        let store = store_in(&temp);
        let (c, rev) = store.config().unwrap();
        let saved = store.save(&rev, c).unwrap();
        assert_ne!(saved["revision"], rev);
        let (_, rev) = store.config().unwrap();
        let path = temp.path().join("providers.json");
        let mut bytes = fs::read(&path).unwrap();
        bytes.push(b'\n');
        replace(&path, &bytes).unwrap();
        assert_ne!(store.config().unwrap().1, rev);
        let mut v: Value = serde_json::from_slice(&bytes).unwrap();
        v["unexpected"] = json!(true);
        replace(&path, &serde_json::to_vec(&v).unwrap()).unwrap();
        assert!(store.config().is_err());
    }
    #[test]
    fn cached_settings_follow_edits_permissions_and_removal() {
        let temp = tempfile::tempdir().unwrap();
        let store = store_in(&temp);
        let (seeded, seed_rev) = store.config().unwrap();
        store.save(&seed_rev, seeded).unwrap();
        let (mut config, rev) = store.config().unwrap();
        assert_eq!(store.config().unwrap().1, rev);
        // an in-place edit keeps the inode, so only the stamp's size and times change.
        let path = temp.path().join("providers.json");
        chat(&mut config, "https://example.com/v1");
        fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
        let other = store_in(&temp);
        for store in [&store, &other] {
            let (loaded, edited) = store.config().unwrap();
            assert_ne!(edited, rev);
            assert!(loaded.connections.iter().any(|c| c.id == "custom"));
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(store.config().is_err());
        assert!(store.effective().is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(store.connection("custom").is_ok());
        fs::write(&path, b"{").unwrap();
        assert!(store.config().is_err());
        assert!(store.config().is_err());
        fs::remove_file(&path).unwrap();
        assert_eq!(store.config().unwrap().1, seed_rev);
        assert!(store.connection("custom").is_err());
    }
    #[test]
    fn absent_settings_stay_the_same_until_the_file_appears() {
        let temp = tempfile::tempdir().unwrap();
        let store = store_in(&temp);
        let (first, revision) = store.config().unwrap();
        assert_eq!(store.config().unwrap(), (first.clone(), revision.clone()));
        assert_eq!(store.effective().unwrap(), store.effective().unwrap());
        assert_eq!(store.effective().unwrap(), first);
        assert_eq!(
            revision,
            format!("{:x}", Sha256::digest(serde_json::to_vec(&seed()).unwrap()))
        );
        // a file created afterwards is noticed on the next call.
        let mut config = first.clone();
        config.defaults.work.model = "gpt-6.1-sol".into();
        replace(
            &temp.path().join("providers.json"),
            &serde_json::to_vec(&config).unwrap(),
        )
        .unwrap();
        let (created, created_revision) = store.config().unwrap();
        assert_eq!(created, config);
        assert_ne!(created_revision, revision);
        assert_eq!(
            store.effective().unwrap().defaults.work.model,
            "gpt-6.1-sol"
        );
    }
    #[test]
    fn private_files_and_symlinks_are_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("a");
        fs::write(&path, b"{}").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(private_read(&path, 100).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&path, temp.path().join("link")).unwrap();
        assert!(private_read(&temp.path().join("link"), 100).is_err());
    }
    #[test]
    fn unsafe_endpoint_and_invalid_role_configurations_are_rejected() {
        for url in [
            "http://remote.example/v1",
            "https://user:pass@example.com",
            "https://example.com?q=x",
            "https://example.com/#",
        ] {
            assert!(!safe_url(url));
        }
        for url in [
            "https://example.com/v1",
            "http://127.0.0.1:123/v1",
            "http://localhost/v1",
            "http://[::1]:8080/v1",
        ] {
            assert!(safe_url(url));
        }
        assert!(!safe_url("http://[2001:db8::1]/v1"));
        let mut c = seed();
        chat(&mut c, "https://example.com");
        c.defaults.work.connection = "custom".into();
        c.defaults.work.model.clear();
        assert!(validate(&c).is_err());
    }
    #[test]
    fn routines_off_disables_background_and_decisions() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(
            temp.path().to_path_buf(),
            temp.path().join("codex"),
            BTreeMap::from([("EV_ROUTINES".into(), "off".into())]),
        );
        let (mut config, revision) = store.config().unwrap();
        config.defaults.background.enabled = true;
        config.defaults.decisions.enabled = true;
        store.save_defaults(&revision, config.defaults).unwrap();

        let c = store.effective().unwrap();
        assert!(!c.defaults.background.enabled);
        assert!(!c.defaults.decisions.enabled);
    }
}
