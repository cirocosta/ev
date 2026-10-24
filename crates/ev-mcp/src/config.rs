use crate::{Error, Result, digest, err};
use fs2::FileExt;
use serde::{
    Deserialize, Serialize,
    de::{self, MapAccess, SeqAccess, Visitor},
};
use serde_json::Value;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::{
    collections::BTreeMap,
    fmt,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

pub(crate) struct LockGuard {
    pub(crate) file: File,
}
impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.file);
    }
}

const LIMIT: usize = 1 << 20;
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde predicate signature"
)]
fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OAuthConfig {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_secret_env: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub issuer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scopes: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub redirect_uri: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub callback_port: u16,
}
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde predicate signature"
)]
fn is_zero(v: &u16) -> bool {
    *v == 0
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub transport: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub bearer_env: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub header_env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub disabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<OAuthConfig>,
}
impl Server {
    pub fn startup_timeout(&self) -> Duration {
        Duration::from_millis(self.startup_timeout_ms.unwrap_or(10_000))
    }
    pub fn operation_timeout(&self) -> Duration {
        Duration::from_millis(self.operation_timeout_ms.unwrap_or(60_000))
    }
    pub fn fingerprint(&self) -> Result<String> {
        Ok(digest(&go_json(self)?))
    }
    pub(crate) fn headers(
        &self,
        env: &BTreeMap<String, String>,
    ) -> Result<reqwest::header::HeaderMap> {
        let mut out = reqwest::header::HeaderMap::new();
        for (name, value) in &self.headers {
            insert_header(&mut out, name, value)?;
        }
        for (name, key) in &self.header_env {
            let value = env
                .get(key)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| err("MCP header environment missing or invalid"))?;
            insert_header(&mut out, name, value)?;
        }
        if !self.bearer_env.is_empty() {
            let value = env
                .get(&self.bearer_env)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| err("MCP bearer environment missing or invalid"))?;
            insert_header(&mut out, "Authorization", &format!("Bearer {value}"))?;
        }
        if out
            .iter()
            .map(|(n, v)| n.as_str().len() + v.as_bytes().len())
            .sum::<usize>()
            > 64 << 10
        {
            return Err(err("MCP headers exceed 64 KiB"));
        }
        Ok(out)
    }
}
fn insert_header(out: &mut reqwest::header::HeaderMap, name: &str, value: &str) -> Result<()> {
    if !valid_header_value(value) {
        return Err(err("invalid MCP header value"));
    }
    let name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
        .map_err(|_| err("invalid MCP header"))?;
    let value = reqwest::header::HeaderValue::from_str(value)
        .map_err(|_| err("invalid MCP header value"))?;
    out.insert(name, value);
    Ok(())
}

#[derive(Clone, Debug)]
pub struct Config {
    pub profile_dir: PathBuf,
    pub workspace: PathBuf,
}
#[derive(Clone, Debug, Serialize)]
pub struct Entry {
    pub name: String,
    pub source: String,
    pub transport: String,
    pub trust: String,
    pub fingerprint: String,
    pub disabled: bool,
    #[serde(skip)]
    pub server: Server,
}
impl Entry {
    pub fn authorized(&self) -> bool {
        !self.disabled && (self.source == "profile" || self.trust == "approved")
    }
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    #[serde(default)]
    servers: BTreeMap<String, Server>,
}

impl Config {
    pub fn list(&self) -> Result<Vec<Entry>> {
        self.entries(true)
    }
    pub fn usable(&self) -> Result<Vec<Entry>> {
        self.entries(false)
    }
    pub fn canonical_workspace(&self) -> Result<PathBuf> {
        self.workspace
            .canonicalize()
            .map_err(|_| err("MCP workspace is unavailable"))
    }
    fn entries(&self, strict: bool) -> Result<Vec<Entry>> {
        let cwd = self.canonical_workspace()?;
        let project = load_config(&cwd.join(".mcp.json"), false);
        let project = if strict {
            project?
        } else {
            project.unwrap_or_default()
        };
        let profile = if self.profile_dir.as_os_str().is_empty() {
            ConfigFile::default()
        } else {
            load_config(&self.profile_dir.join("mcp.json"), true)?
        };
        let trust = self.load_trust()?;
        let mut merged = BTreeMap::new();
        for (name, server) in project.servers {
            let fingerprint = server.fingerprint()?;
            let trust = trust
                .get(&trust_key(&cwd, &name, &fingerprint))
                .cloned()
                .unwrap_or_else(|| "unapproved".into());
            merged.insert(
                name.clone(),
                Entry {
                    name,
                    source: "project".into(),
                    transport: server.transport.clone(),
                    trust,
                    fingerprint,
                    disabled: server.disabled,
                    server,
                },
            );
        }
        for (name, server) in profile.servers {
            let fingerprint = server.fingerprint()?;
            merged.insert(
                name.clone(),
                Entry {
                    name,
                    source: "profile".into(),
                    transport: server.transport.clone(),
                    trust: "approved".into(),
                    fingerprint,
                    disabled: server.disabled,
                    server,
                },
            );
        }
        if merged.len() > 32 {
            return Err(err("MCP configuration exceeds 32 servers"));
        }
        Ok(merged.into_values().collect())
    }
    fn lock(&self) -> Result<LockGuard> {
        if self.profile_dir.as_os_str().is_empty() {
            return Err(err(
                "MCP profile storage unavailable; configure an execution-host profile directory",
            ));
        }
        create_private_dir(&self.profile_dir)?;
        let mut opts = OpenOptions::new();
        opts.create(true).read(true).write(true);
        #[cfg(unix)]
        opts.mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        let lock = opts.open(self.profile_dir.join("mcp.lock"))?;
        if !lock.metadata()?.is_file() {
            return Err(err("MCP lock must be a regular file"));
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            match lock.try_lock_exclusive() {
                Ok(()) => break,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if std::time::Instant::now() >= deadline {
                        return Err(err("MCP configuration lock timed out"));
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(LockGuard { file: lock })
    }
    fn mutate(&self, change: impl FnOnce(&mut ConfigFile) -> Result<()>) -> Result<()> {
        let _lock = self.lock()?;
        let path = self.profile_dir.join("mcp.json");
        let mut config = load_config(&path, true)?;
        change(&mut config)?;
        if config.servers.len() > 32 {
            return Err(err("MCP configuration exceeds 32 servers"));
        }
        save_json(&path, &config)
    }
    pub fn save(&self, name: &str, server: Server) -> Result<()> {
        validate_server(name, &server)?;
        self.mutate(|config| {
            config.servers.insert(name.into(), server);
            Ok(())
        })
    }
    pub fn remove(&self, name: &str) -> Result<()> {
        self.mutate(|config| {
            config
                .servers
                .remove(name)
                .map(|_| ())
                .ok_or_else(|| err("MCP profile server not found"))
        })
    }
    pub fn enable(&self, name: &str, enabled: bool) -> Result<()> {
        self.mutate(|config| {
            config
                .servers
                .get_mut(name)
                .ok_or_else(|| err("MCP profile server not found"))?
                .disabled = !enabled;
            Ok(())
        })
    }
    fn load_trust(&self) -> Result<BTreeMap<String, String>> {
        if self.profile_dir.as_os_str().is_empty() {
            return Ok(BTreeMap::new());
        }
        match read_bounded(&self.profile_dir.join("mcp-trust.json"), true) {
            Ok(bytes) => decode(&bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(_) => Err(err("cannot read MCP trust safely")),
        }
    }
    pub fn trust(&self, name: &str, fingerprint: &str, decision: &str) -> Result<()> {
        let value = match decision {
            "approve" => "approved",
            "reject" => "rejected",
            _ => return Err(err("MCP trust decision must be approve or reject")),
        };
        let _lock = self.lock()?;
        let cwd = self.canonical_workspace()?;
        if !self
            .list()?
            .iter()
            .any(|e| e.name == name && e.source == "project" && e.fingerprint == fingerprint)
        {
            return Err(err(
                "MCP project definition changed or missing; inspect and retry with current fingerprint",
            ));
        }
        let mut trust = self.load_trust()?;
        trust.insert(trust_key(&cwd, name, fingerprint), value.into());
        save_json(&self.profile_dir.join("mcp-trust.json"), &trust)
    }
    pub(crate) fn revalidate(&self, entry: &Entry) -> Result<()> {
        if self.usable()?.iter().any(|now| {
            now.name == entry.name
                && now.source == entry.source
                && now.fingerprint == entry.fingerprint
                && now.authorized()
        }) {
            Ok(())
        } else {
            Err(err(format!(
                "MCP server {}: configuration or trust changed; inspect configuration and reselect the tool",
                entry.name
            )))
        }
    }
}
fn trust_key(cwd: &Path, name: &str, fingerprint: &str) -> String {
    format!("{}\n{name}\n{fingerprint}", cwd.display())
}
fn load_config(path: &Path, private: bool) -> Result<ConfigFile> {
    let bytes = match read_bounded(path, private) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(ConfigFile::default()),
        Err(_) => {
            return Err(err(format!(
                "cannot read {} safely: keep it a bounded regular file{}",
                path.display(),
                if private {
                    " that only you can read (chmod 600)"
                } else {
                    ""
                }
            )));
        }
    };
    let config: ConfigFile = decode(&bytes)
        .map_err(|_| err(format!("{} is not ev MCP configuration", path.display())))?;
    if config.servers.len() > 32 {
        return Err(err("MCP configuration exceeds 32 servers"));
    }
    for (name, server) in &config.servers {
        validate_server(name, server)?;
    }
    Ok(config)
}
pub(crate) fn read_bounded(path: &Path, private: bool) -> std::io::Result<Vec<u8>> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = opts.open(path)?;
    let stat = file.metadata()?;
    if !stat.is_file() || stat.len() > LIMIT as u64 {
        return Err(std::io::Error::other(
            "MCP config must be a bounded regular file",
        ));
    }
    #[cfg(unix)]
    if private && stat.permissions().mode() & 0o077 != 0 {
        return Err(std::io::Error::other(
            "MCP private file must be accessible only to its owner",
        ));
    }
    let mut bytes = Vec::new();
    file.take((LIMIT + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > LIMIT {
        return Err(std::io::Error::other("MCP config exceeds limit"));
    }
    Ok(bytes)
}
pub(crate) fn create_private_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}
pub(crate) fn save_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    if bytes.len() > LIMIT {
        return Err(err("MCP data exceeds 1 MiB"));
    }
    let parent = path
        .parent()
        .ok_or_else(|| err("MCP storage path has no parent"))?;
    create_private_dir(parent)?;
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|_| err("system random unavailable"))?;
    let temp = parent.join(format!(".mcp-{}.tmp", digest(&random)));
    let result = (|| {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        let mut file = opts.open(&temp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        File::open(parent)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}
pub(crate) fn go_json(value: &impl Serialize) -> Result<Vec<u8>> {
    Ok(serde_json::to_string(value)?
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
        .into_bytes())
}
pub(crate) fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .as_bytes()
            .last()
            .is_some_and(u8::is_ascii_alphanumeric)
        && !name
            .as_bytes()
            .windows(2)
            .any(|w| !w[0].is_ascii_alphanumeric() && !w[1].is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
fn variable(name: &str) -> bool {
    !name.is_empty() && name.len() <= 256 && !name.contains(['=', '\0', '\r', '\n'])
}
fn valid_header_value(value: &str) -> bool {
    value.len() <= 64 << 10 && value.bytes().all(|b| b >= 32 && b != 127 || b == b'\t')
}
pub fn validate_server(name: &str, server: &Server) -> Result<()> {
    if !safe_name(name) {
        return Err(err(
            "MCP server name must be 1-32 ASCII letters and digits, joined by single hyphens or underscores",
        ));
    }
    match server.transport.as_str() {
        "stdio"
            if !server.command.is_empty()
                && !server.command.contains('\0')
                && server.url.is_empty()
                && server.bearer_env.is_empty()
                && server.headers.is_empty()
                && server.header_env.is_empty() => {}
        "http" if server.command.is_empty() && server.args.is_empty() && server.env.is_empty() => {
            validate_http_url(&server.url)?;
        }
        _ => {
            return Err(err(
                "MCP transport must be stdio with a command or http with a safe URL",
            ));
        }
    }
    if !server.bearer_env.is_empty() && !variable(&server.bearer_env) {
        return Err(err("invalid bearer environment variable"));
    }
    if server.args.len() > 256
        || server.env.len() > 256
        || server.args.iter().any(|s| s.contains('\0'))
        || server
            .env
            .iter()
            .any(|(k, v)| !variable(k) || v.contains('\0'))
    {
        return Err(err(
            "invalid or oversized MCP command environment or arguments",
        ));
    }
    if [server.startup_timeout_ms, server.operation_timeout_ms]
        .into_iter()
        .flatten()
        .any(|n| !(100..=300_000).contains(&n))
    {
        return Err(err("MCP timeout must be between 100 and 300000 ms"));
    }
    validate_headers(server)?;
    validate_oauth(server)
}
fn validate_headers(server: &Server) -> Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    if server.headers.len() + server.header_env.len() > 64 {
        return Err(err("MCP exceeds 64 headers"));
    }
    for (name, value, env) in server
        .headers
        .iter()
        .map(|(k, v)| (k, v, false))
        .chain(server.header_env.iter().map(|(k, v)| (k, v, true)))
    {
        let key = name.to_ascii_lowercase();
        if name.len() > 128
            || reqwest::header::HeaderName::from_bytes(name.as_bytes()).is_err()
            || !seen.insert(key.clone())
        {
            return Err(err("invalid or duplicate MCP header"));
        }
        if matches!(
            key.as_str(),
            "host"
                | "accept"
                | "content-type"
                | "content-length"
                | "connection"
                | "transfer-encoding"
                | "upgrade"
                | "trailer"
                | "te"
                | "mcp-session-id"
                | "mcp-protocol-version"
                | "last-event-id"
                | "proxy-authorization"
                | "proxy-authenticate"
        ) {
            return Err(err("MCP header reserved for protocol"));
        }
        if key == "authorization"
            && (!env || !server.bearer_env.is_empty() || server.oauth.is_some())
        {
            return Err(err("authorization requires exclusive header_env"));
        }
        if env && !variable(value) || !env && !valid_header_value(value) {
            return Err(err("invalid MCP header value or environment variable"));
        }
    }
    Ok(())
}
fn validate_oauth(server: &Server) -> Result<()> {
    if let Some(oauth) = &server.oauth {
        if server.transport != "http" || !server.bearer_env.is_empty() {
            return Err(err("OAuth requires HTTP without bearer_env"));
        }
        let scopes = oauth.scopes.as_deref().unwrap_or_default();
        if scopes.len() > 64
            || scopes
                .iter()
                .any(|s| s.is_empty() || s.len() > 256 || s.contains([' ', '\r', '\n', '\0']))
        {
            return Err(err("invalid OAuth scopes"));
        }
        if oauth.client_id.len() > 8192
            || !oauth.client_secret_env.is_empty()
                && (!variable(&oauth.client_secret_env)
                    || oauth.client_id.is_empty()
                    || oauth.issuer.is_empty())
        {
            return Err(err(
                "OAuth client secret requires client ID, pinned issuer and valid variable",
            ));
        }
        if !oauth.issuer.is_empty() {
            validate_http_url(&oauth.issuer)?;
        }
        if !oauth.redirect_uri.is_empty() {
            let uri = url::Url::parse(&oauth.redirect_uri)
                .map_err(|_| err("invalid OAuth redirect_uri"))?;
            if uri.scheme() != "http"
                || !loopback(&uri)
                || uri.port().is_none()
                || uri.path().is_empty()
                || !uri.username().is_empty()
                || uri.password().is_some()
                || uri.query().is_some()
                || uri.fragment().is_some()
                || oauth.client_id.is_empty()
                || oauth.callback_port != 0
            {
                return Err(err(
                    "OAuth redirect_uri requires HTTP loopback with explicit port and path, client_id and no callback_port",
                ));
            }
        }
    }
    Ok(())
}
pub(crate) fn validate_http_url(address: &str) -> Result<()> {
    let url = url::Url::parse(address).map_err(|_| err("invalid MCP HTTP URL"))?;
    if url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(err("invalid MCP HTTP URL"));
    }
    if url.scheme() != "https" && (url.scheme() != "http" || !loopback(&url)) {
        return Err(err("MCP URL requires HTTPS or loopback HTTP"));
    }
    Ok(())
}
fn loopback(url: &url::Url) -> bool {
    url.host_str().is_some_and(|h| {
        h.eq_ignore_ascii_case("localhost")
            || h.trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    })
}

/// Decode bounded, strict JSON, including duplicate object keys at every depth.
pub fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    if bytes.len() > LIMIT {
        return Err(err("MCP JSON exceeds 1 MiB"));
    }
    let value: UniqueValue = serde_json::from_slice(bytes)?;
    if !value.0.is_object() {
        return Err(err("MCP JSON must be an object"));
    }
    serde_json::from_value(value.0).map_err(Error::from)
}
struct UniqueValue(Value);
impl<'de> Deserialize<'de> for UniqueValue {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        struct UniqueVisitor;
        impl<'de> Visitor<'de> for UniqueVisitor {
            type Value = Value;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("JSON without duplicate object keys")
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> std::result::Result<Value, E> {
                Ok(Value::Bool(v))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> std::result::Result<Value, E> {
                Ok(v.into())
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> std::result::Result<Value, E> {
                Ok(v.into())
            }
            fn visit_f64<E: de::Error>(self, v: f64) -> std::result::Result<Value, E> {
                serde_json::Number::from_f64(v)
                    .map(Value::Number)
                    .ok_or_else(|| E::custom("invalid number"))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> std::result::Result<Value, E> {
                Ok(v.into())
            }
            fn visit_string<E: de::Error>(self, v: String) -> std::result::Result<Value, E> {
                Ok(v.into())
            }
            fn visit_unit<E: de::Error>(self) -> std::result::Result<Value, E> {
                Ok(Value::Null)
            }
            fn visit_none<E: de::Error>(self) -> std::result::Result<Value, E> {
                Ok(Value::Null)
            }
            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> std::result::Result<Value, A::Error> {
                let mut values = Vec::new();
                while let Some(value) = seq.next_element::<UniqueValue>()? {
                    values.push(value.0);
                }
                Ok(Value::Array(values))
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Value, A::Error> {
                let mut values = serde_json::Map::new();
                while let Some((key, value)) = map.next_entry::<String, UniqueValue>()? {
                    if values.insert(key, value.0).is_some() {
                        return Err(de::Error::custom("duplicate MCP JSON key"));
                    }
                }
                Ok(Value::Object(values))
            }
        }
        deserializer.deserialize_any(UniqueVisitor).map(Self)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mutation {
    action: String,
    name: String,
    #[serde(default)]
    fingerprint: String,
    #[serde(default)]
    server: Option<Server>,
    #[serde(default)]
    file: String,
}
impl Config {
    /// Apply a strict local management request. Transport must enforce Unix-only access.
    pub fn mutate_bytes(&self, bytes: &[u8]) -> Result<()> {
        let mutation: Mutation = decode(bytes)?;
        match mutation.action.as_str() {
            "add" => {
                let server = if mutation.file.is_empty() {
                    mutation.server.ok_or_else(|| err("missing server"))?
                } else {
                    let path = Path::new(&mutation.file);
                    let path = if path.is_absolute() {
                        path.to_path_buf()
                    } else {
                        self.workspace.join(path)
                    };
                    decode(&read_bounded(&path, false)?)?
                };
                self.save(&mutation.name, server)
            }
            "remove" => self.remove(&mutation.name),
            "enable" | "disable" => self.enable(&mutation.name, mutation.action == "enable"),
            "approve" | "reject" => {
                self.trust(&mutation.name, &mutation.fingerprint, &mutation.action)
            }
            _ => Err(err("invalid MCP action")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn fixture() -> (tempfile::TempDir, Config) {
        let dir = tempfile::tempdir().unwrap();
        let config = Config {
            profile_dir: dir.path().join("profile"),
            workspace: dir.path().to_path_buf(),
        };
        (dir, config)
    }
    fn server() -> Server {
        Server {
            transport: "stdio".into(),
            command: "/bin/cat".into(),
            ..Server::default()
        }
    }
    #[test]
    fn strict_json_rejects_duplicates_unknowns_and_case_aliases() {
        for bytes in [
            br#"{"transport":"stdio","transport":"http"}"#.as_slice(),
            br#"{"Transport":"stdio"}"#,
            br#"{"transport":"stdio","command":"cat","env":{"A":"one","A":"two"}}"#,
            br#"{"transport":"stdio","command":"cat","unknown":0}"#,
        ] {
            assert!(decode::<Server>(bytes).is_err());
        }
    }
    #[test]
    fn trust_binds_exact_canonical_workspace_and_definition() {
        let (dir, config) = fixture();
        fs::write(
            dir.path().join(".mcp.json"),
            serde_json::to_vec(&json!({"servers":{"local":server()}})).unwrap(),
        )
        .unwrap();
        let entry = config.list().unwrap().remove(0);
        assert!(!entry.authorized());
        config
            .trust("local", &entry.fingerprint, "approve")
            .unwrap();
        assert!(config.list().unwrap()[0].authorized());
        let mut changed = server();
        changed.args.push("different".into());
        fs::write(
            dir.path().join(".mcp.json"),
            serde_json::to_vec(&json!({"servers":{"local":changed}})).unwrap(),
        )
        .unwrap();
        assert!(!config.list().unwrap()[0].authorized());
        assert!(
            config
                .trust("local", &entry.fingerprint, "approve")
                .is_err()
        );
    }
    #[test]
    fn profile_override_and_disable_preserve_precedence() {
        let (dir, config) = fixture();
        fs::write(
            dir.path().join(".mcp.json"),
            serde_json::to_vec(&json!({"servers":{"local":server()}})).unwrap(),
        )
        .unwrap();
        config.save("local", server()).unwrap();
        config.enable("local", false).unwrap();
        let entry = config.list().unwrap().remove(0);
        assert_eq!(entry.source, "profile");
        assert!(entry.disabled);
        assert!(!entry.authorized());
        config.remove("local").unwrap();
        assert_eq!(config.list().unwrap()[0].source, "project");
    }
    #[test]
    fn malformed_project_is_reported_but_does_not_disable_profile() {
        let (dir, config) = fixture();
        config.save("local", server()).unwrap();
        fs::write(dir.path().join(".mcp.json"), br#"{"mcpServers":{}}"#).unwrap();
        assert!(config.list().is_err());
        assert_eq!(config.usable().unwrap().len(), 1);
    }
    #[test]
    fn credentials_and_protocol_headers_are_not_literal_config() {
        for server in [
            Server {
                transport: "http".into(),
                url: "http://example.com/mcp".into(),
                ..Default::default()
            },
            Server {
                transport: "http".into(),
                url: "http://localhost/mcp".into(),
                headers: BTreeMap::from([("Authorization".into(), "secret".into())]),
                ..Default::default()
            },
            Server {
                transport: "http".into(),
                url: "https://example.com/mcp".into(),
                headers: BTreeMap::from([("Mcp-Session-Id".into(), "injected".into())]),
                ..Default::default()
            },
        ] {
            assert!(validate_server("local", &server).is_err());
        }
    }
    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_and_world_readable_private_files() {
        use std::os::unix::fs::symlink;
        let (dir, config) = fixture();
        create_private_dir(&config.profile_dir).unwrap();
        let source = dir.path().join("source");
        fs::write(&source, b"{}").unwrap();
        symlink(&source, config.profile_dir.join("mcp.json")).unwrap();
        assert!(config.list().is_err());
        fs::remove_file(config.profile_dir.join("mcp.json")).unwrap();
        fs::write(config.profile_dir.join("mcp.json"), b"{}").unwrap();
        fs::set_permissions(
            config.profile_dir.join("mcp.json"),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert!(config.list().is_err());
    }
    #[test]
    fn explicit_empty_oauth_scopes_do_not_become_advertised_defaults() {
        let oauth: OAuthConfig = serde_json::from_value(serde_json::json!({"scopes":[]})).unwrap();
        assert_eq!(oauth.scopes, Some(Vec::new()));
        assert_eq!(
            serde_json::to_value(&oauth).unwrap()["scopes"],
            serde_json::json!([])
        );
        let default: OAuthConfig = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(default.scopes.is_none());
    }
    #[test]
    fn configuration_guard_unlocks_even_if_a_fork_retained_the_file_description() {
        let (_dir, config) = fixture();
        let guard = config.lock().unwrap();
        let inherited = guard.file.try_clone().unwrap();
        drop(guard);
        let independent = OpenOptions::new()
            .read(true)
            .write(true)
            .open(config.profile_dir.join("mcp.lock"))
            .unwrap();
        independent.try_lock_exclusive().unwrap();
        FileExt::unlock(&independent).unwrap();
        drop(inherited);
    }
    #[test]
    fn go_compatible_fingerprint_omits_zeros_and_escapes_html() {
        let server = Server {
            transport: "stdio".into(),
            command: "echo".into(),
            args: vec!["<>&".into()],
            ..Default::default()
        };
        assert_eq!(
            String::from_utf8(go_json(&server).unwrap()).unwrap(),
            r#"{"transport":"stdio","command":"echo","args":["\u003c\u003e\u0026"]}"#
        );
    }
}
