use crate::{
    Config, Entry, Result, check_cancel,
    config::{create_private_dir, read_bounded, save_json, validate_http_url},
    digest, err,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

/// Only explicit login presents a sign-in URL. Tool calls only read/refresh saved credentials.
pub struct Auth {
    pub config: Config,
    pub environment: BTreeMap<String, String>,
}
#[derive(Clone)]
pub struct Credential {
    pub token: String,
    pub login_id: String,
    pub(crate) refresh_token: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    login_id: String,
    binding: String,
    client_id: String,
    issuer: String,
    token_url: String,
    access_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    refresh_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires_at: Option<DateTime<Utc>>,
}
#[derive(Deserialize)]
struct Metadata {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    #[serde(default)]
    registration_endpoint: String,
    #[serde(default)]
    scopes_supported: Vec<String>,
    #[serde(default)]
    code_challenge_methods_supported: Vec<String>,
}
#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    token_type: String,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    expires_in: i64,
}

impl Auth {
    fn path(&self, entry: &Entry) -> Result<PathBuf> {
        if !crate::config::safe_name(&entry.name) {
            return Err(err("invalid MCP name"));
        }
        if self.config.profile_dir.as_os_str().is_empty() {
            return Err(err(
                "MCP profile storage unavailable; configure an execution-host profile directory",
            ));
        }
        let prefix = if entry.source == "project" {
            digest(
                self.config
                    .canonical_workspace()?
                    .to_string_lossy()
                    .as_bytes(),
            )[..32]
                .to_string()
        } else {
            "profile".into()
        };
        Ok(self
            .config
            .profile_dir
            .join("mcp-auth")
            .join(format!("{prefix}-{}.json", entry.name)))
    }
    fn lock(
        &self,
        entry: &Entry,
        cancel: &AtomicBool,
    ) -> Result<(PathBuf, crate::config::LockGuard)> {
        let path = self.path(entry)?;
        create_private_dir(path.parent().expect("auth parent"))?;
        let mut opts = OpenOptions::new();
        opts.create(true).read(true).write(true);
        #[cfg(unix)]
        opts.mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        let lock = opts.open(format!("{}.lock", path.display()))?;
        if !lock.metadata()?.is_file() {
            return Err(err("MCP OAuth lock must be regular file"));
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            check_cancel(cancel)?;
            match lock.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) => {
                    if Instant::now() >= deadline {
                        return Err(err("MCP OAuth credential lock timed out"));
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
            }
        }
        Ok((path, crate::config::LockGuard { file: lock }))
    }
    pub fn credentials(
        &self,
        entry: &Entry,
        expected_login: Option<&str>,
        cancel: &AtomicBool,
    ) -> Result<Credential> {
        let (path, _lock) = self.lock(entry, cancel)?;
        self.config.revalidate(entry)?;
        let bytes = read_bounded(&path, true)
            .map_err(|_| sign_in(entry, "MCP OAuth credentials missing"))?;
        let mut record: Record = crate::decode(&bytes)
            .map_err(|_| sign_in(entry, "invalid saved MCP OAuth credentials"))?;
        validate_record(entry, &record, expected_login)?;
        if record
            .expires_at
            .is_some_and(|at| at < Utc::now() + chrono::Duration::minutes(1))
        {
            if record.refresh_token.is_empty() {
                return Err(sign_in(entry, "MCP OAuth access expired"));
            }
            let values = BTreeMap::from([
                ("grant_type".into(), "refresh_token".into()),
                ("refresh_token".into(), record.refresh_token.clone()),
                ("client_id".into(), record.client_id.clone()),
                ("resource".into(), entry.server.url.clone()),
            ]);
            self.exchange(entry, &mut record, values, cancel)
                .map_err(|error| {
                    let refused = matches!(error, HttpError::Status(status)
                        if status.is_client_error()
                            && !matches!(status.as_u16(), 408 | 429));
                    let error = crate::Error::from(error);
                    let reason = format!("MCP OAuth refresh failed: {error}");
                    if refused {
                        sign_in(entry, &reason)
                    } else {
                        err(reason)
                    }
                })?;
            // token rotation remains durable even if cancellation arrives after the response.
            save_json(&path, &record)?;
            self.config.revalidate(entry)?;
            check_cancel(cancel)?;
        }
        Ok(Credential {
            token: record.access_token,
            login_id: record.login_id,
            refresh_token: record.refresh_token,
        })
    }
    /// Schedule refresh only for the credential that was actually rejected.
    pub fn rejection_guidance(
        &self,
        entry: &Entry,
        login_id: Option<&str>,
        token: &str,
        cancel: &AtomicBool,
    ) -> Result<&'static str> {
        let (path, _lock) = self.lock(entry, cancel)?;
        self.config.revalidate(entry)?;
        let mut record: Record = crate::decode(&read_bounded(&path, true)?)?;
        validate_record(entry, &record, None)?;
        if Some(record.login_id.as_str()) != login_id || record.access_token != token {
            return Ok("ev connects again next turn");
        }
        if record.refresh_token.is_empty() {
            return Ok("");
        }
        record.expires_at = Some(Utc::now());
        save_json(&path, &record)?;
        Ok("ev refreshes next turn")
    }
    /// Optional pasted redirect URLs support an execution host reached through SSH.
    pub fn login_with_redirects(
        &self,
        name: &str,
        cancel: &AtomicBool,
        mut present: impl FnMut(&str) -> Result<()>,
        redirects: Option<&std::sync::mpsc::Receiver<String>>,
    ) -> Result<()> {
        let entry = self
            .config
            .usable()?
            .into_iter()
            .find(|e| e.name == name && e.authorized() && e.server.oauth.is_some())
            .ok_or_else(|| err("MCP OAuth server missing, disabled or unapproved"))?;
        let oauth = entry.server.oauth.as_ref().expect("OAuth entry");
        let metadata = discover(&entry, cancel)?;
        let (listener, redirect, path) = open_callback(oauth)?;
        let mut record = register(&entry, &metadata, &redirect, cancel)?;
        let verifier = random_url()?;
        let state = random_url()?;
        let mut address = url::Url::parse(&metadata.authorization_endpoint)
            .map_err(|_| err("invalid OAuth authorization endpoint"))?;
        let scopes = oauth
            .scopes
            .as_deref()
            .unwrap_or(&metadata.scopes_supported);
        address
            .query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &record.client_id)
            .append_pair("redirect_uri", &redirect)
            .append_pair("state", &state)
            .append_pair(
                "code_challenge",
                &URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())),
            )
            .append_pair("code_challenge_method", "S256")
            .append_pair("resource", &entry.server.url);
        if !scopes.is_empty() {
            address
                .query_pairs_mut()
                .append_pair("scope", &scopes.join(" "));
        }
        let callback = Callback::new(listener, path, state, metadata.issuer.clone())?;
        present(address.as_str()).map_err(|_| err("OAuth URL presenter failed"))?;
        let deadline = Instant::now() + Duration::from_secs(300);
        let code = 'authorization: loop {
            check_cancel(cancel)?;
            if Instant::now() >= deadline {
                return Err(err("OAuth callback timed out"));
            }
            if let Ok(code) = callback.receiver.try_recv() {
                break code;
            }
            if let Some(redirects) = redirects {
                while let Ok(address) = redirects.try_recv() {
                    if let Ok(url) = url::Url::parse(address.trim())
                        && let Ok(Some(code)) = callback.gate.accept(url.query().unwrap_or(""))
                    {
                        break 'authorization code;
                    }
                }
            }
            match callback.receiver.recv_timeout(Duration::from_millis(20)) {
                Ok(code) => break code,
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                Err(_) => return Err(err("OAuth callback closed")),
            }
        };
        if code.is_empty() {
            return Err(err("OAuth authorization declined"));
        }
        let values = BTreeMap::from([
            ("grant_type".into(), "authorization_code".into()),
            ("code".into(), code),
            ("redirect_uri".into(), redirect),
            ("code_verifier".into(), verifier),
            ("resource".into(), entry.server.url.clone()),
            ("client_id".into(), record.client_id.clone()),
        ]);
        self.exchange(&entry, &mut record, values, cancel)?;
        let (path, _lock) = self.lock(&entry, cancel)?;
        self.config.revalidate(&entry)?;
        save_json(&path, &record)
    }
    fn exchange(
        &self,
        entry: &Entry,
        record: &mut Record,
        mut values: BTreeMap<String, String>,
        cancel: &AtomicBool,
    ) -> std::result::Result<(), HttpError> {
        endpoint_url(&record.token_url, &record.issuer, "token")?;
        let oauth = entry
            .server
            .oauth
            .as_ref()
            .ok_or_else(|| err("MCP OAuth definition missing"))?;
        if !oauth.client_secret_env.is_empty() {
            let secret = self
                .environment
                .get(&oauth.client_secret_env)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    err(format!(
                        "OAuth client secret variable {} is not set",
                        oauth.client_secret_env
                    ))
                })?;
            values.insert("client_secret".into(), secret.clone());
        }
        let token = http_json("POST", &record.token_url, None, Some(values), cancel)?;
        let token: TokenResponse =
            serde_json::from_value(token).map_err(|_| err("OAuth token response invalid"))?;
        if token.access_token.is_empty()
            || token.access_token.len() > 64 << 10
            || token.access_token.bytes().any(|b| b < 32 || b == 127)
            || !token.token_type.eq_ignore_ascii_case("bearer")
            || !(0..=31_536_000).contains(&token.expires_in)
        {
            return Err(err("OAuth token response invalid").into());
        }
        record.access_token = token.access_token;
        if !token.refresh_token.is_empty() {
            record.refresh_token = token.refresh_token;
        }
        record.expires_at = (token.expires_in > 0)
            .then(|| Utc::now() + chrono::Duration::seconds(token.expires_in));
        Ok(())
    }
    pub fn logout(&self, name: &str, cancel: &AtomicBool) -> Result<()> {
        if name.is_empty()
            || name.len() > 32
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(err("invalid MCP name"));
        }
        for source in ["profile", "project"] {
            let entry = Entry {
                name: name.into(),
                source: source.into(),
                transport: String::new(),
                trust: String::new(),
                fingerprint: String::new(),
                disabled: false,
                server: crate::Server::default(),
            };
            let (path, _lock) = self.lock(&entry, cancel)?;
            match fs::remove_file(&path) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }
}
fn register(
    entry: &Entry,
    metadata: &Metadata,
    redirect: &str,
    cancel: &AtomicBool,
) -> Result<Record> {
    let oauth = entry.server.oauth.as_ref().expect("OAuth entry");
    let mut record = Record {
        login_id: random_url()?,
        binding: binding(entry)?,
        client_id: oauth.client_id.clone(),
        issuer: metadata.issuer.clone(),
        token_url: metadata.token_endpoint.clone(),
        access_token: String::new(),
        refresh_token: String::new(),
        expires_at: None,
    };
    if record.client_id.is_empty() {
        if metadata.registration_endpoint.is_empty() {
            return Err(err(
                "OAuth requires configured client_id; server has no registration endpoint",
            ));
        }
        let response = http_json(
            "POST",
            &metadata.registration_endpoint,
            Some(
                json!({"client_name":"ev","redirect_uris":[redirect],"grant_types":["authorization_code","refresh_token"],"response_types":["code"],"token_endpoint_auth_method":"none"}),
            ),
            None,
            cancel,
        )?;
        record.client_id = response
            .get("client_id")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .ok_or_else(|| err("OAuth registration omitted client_id"))?
            .into();
        if response
            .get("client_secret")
            .and_then(Value::as_str)
            .is_some_and(|v| !v.is_empty())
            || response
                .get("token_endpoint_auth_method")
                .and_then(Value::as_str)
                .is_some_and(|v| !v.is_empty() && v != "none")
        {
            return Err(err(
                "OAuth registration requires public client authentication",
            ));
        }
    }
    Ok(record)
}
fn binding(entry: &Entry) -> Result<String> {
    #[derive(Serialize)]
    struct Binding<'a> {
        url: &'a str,
        oauth: &'a Option<crate::OAuthConfig>,
    }
    Ok(digest(&serde_json::to_vec(&Binding {
        url: &entry.server.url,
        oauth: &entry.server.oauth,
    })?))
}
fn sign_in(entry: &Entry, reason: &str) -> crate::Error {
    err(format!("{reason}; run ev mcp auth {}", entry.name))
}
fn validate_record(entry: &Entry, record: &Record, expected: Option<&str>) -> Result<()> {
    if record.login_id.is_empty()
        || record.binding != binding(entry)?
        || record.client_id.is_empty()
        || record.access_token.is_empty()
        || record.access_token.bytes().any(|b| b < 32 || b == 127)
    {
        return Err(sign_in(entry, "MCP OAuth definition changed"));
    }
    if expected.is_some_and(|id| !id.is_empty() && id != record.login_id) {
        return Err(err("MCP OAuth login changed; ev connects again next turn"));
    }
    let config = entry
        .server
        .oauth
        .as_ref()
        .ok_or_else(|| err("MCP OAuth definition missing"))?;
    if record.issuer.is_empty()
        || record.token_url.is_empty()
        || !config.issuer.is_empty() && config.issuer != record.issuer
    {
        return Err(sign_in(entry, "saved OAuth issuer mismatch"));
    }
    metadata_url(&record.issuer, &entry.server.url)?;
    endpoint_url(&record.token_url, &record.issuer, "token")
}
fn random_url() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| err("system random unavailable"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}
fn same_origin(a: &str, b: &str) -> bool {
    match (url::Url::parse(a), url::Url::parse(b)) {
        (Ok(a), Ok(b)) => a.origin() == b.origin(),
        _ => false,
    }
}
fn endpoint_url(address: &str, issuer: &str, kind: &str) -> Result<()> {
    if issuer == "https://mcp.slack.com"
        && (kind == "authorization" && address == "https://slack.com/oauth/v2_user/authorize"
            || kind == "token" && address == "https://slack.com/api/oauth.v2.user.access")
    {
        return Ok(());
    }
    validate_http_url(address)?;
    if !same_origin(address, issuer) {
        return Err(err("OAuth endpoint origin does not match issuer"));
    }
    Ok(())
}
fn metadata_url(issuer: &str, resource: &str) -> Result<String> {
    validate_http_url(issuer)?;
    if resource.starts_with("https:") && !issuer.starts_with("https:") {
        return Err(err("HTTPS MCP resource cannot use HTTP OAuth issuer"));
    }
    let mut url = url::Url::parse(issuer).map_err(|_| err("invalid OAuth issuer"))?;
    if url.query().is_some() {
        return Err(err("OAuth issuer must not contain query"));
    }
    let path = format!(
        "/.well-known/oauth-authorization-server{}",
        url.path().trim_end_matches('/')
    );
    url.set_path(&path);
    Ok(url.into())
}
fn discover(entry: &Entry, cancel: &AtomicBool) -> Result<Metadata> {
    let config = entry.server.oauth.as_ref().expect("OAuth entry");
    let issuer = if config.issuer.is_empty() {
        discover_issuer(&entry.server.url, cancel)?
    } else {
        config.issuer.clone()
    };
    let value = http_json(
        "GET",
        &metadata_url(&issuer, &entry.server.url)?,
        None,
        None,
        cancel,
    )?;
    let metadata: Metadata =
        serde_json::from_value(value).map_err(|_| err("invalid OAuth metadata"))?;
    if metadata.issuer != issuer {
        return Err(err("OAuth metadata issuer mismatch"));
    }
    endpoint_url(&metadata.authorization_endpoint, &issuer, "authorization")?;
    endpoint_url(&metadata.token_endpoint, &issuer, "token")?;
    if !metadata.registration_endpoint.is_empty() {
        endpoint_url(&metadata.registration_endpoint, &issuer, "registration")?;
    }
    if !metadata.code_challenge_methods_supported.is_empty()
        && !metadata
            .code_challenge_methods_supported
            .iter()
            .any(|s| s == "S256")
    {
        return Err(err("OAuth server does not support PKCE S256"));
    }
    Ok(metadata)
}

const RESOURCE_METADATA: &str = "/.well-known/oauth-protected-resource";

fn describes_resource(document: &url::Url, resource: &str, reported: &str) -> bool {
    if reported == resource {
        return true;
    }
    // Only the root document can describe the whole origin (RFC 9728 section 3.3).
    if document.path() == RESOURCE_METADATA {
        return reported.strip_suffix('/').unwrap_or(reported)
            == document.origin().ascii_serialization();
    }
    // Keep the existing exception for Slack's exact endpoint.
    resource == "https://mcp.slack.com/mcp" && reported == "https://mcp.slack.com"
}

fn discover_issuer(resource: &str, cancel: &AtomicBool) -> Result<String> {
    let mut url = url::Url::parse(resource).map_err(|_| err("invalid MCP resource"))?;
    let path = format!("{RESOURCE_METADATA}{}", url.path().trim_end_matches('/'));
    url.set_path(&path);
    url.set_query(None);
    let value = loop {
        match http_json("GET", url.as_str(), None, None, cancel) {
            Err(HttpError::Status(reqwest::StatusCode::NOT_FOUND)) => {
                if url.path() == RESOURCE_METADATA {
                    return Ok(url.origin().ascii_serialization());
                }
                url.set_path(RESOURCE_METADATA);
            }
            result => break result?,
        }
    };
    let reported = value.get("resource").and_then(Value::as_str).unwrap_or("");
    if !describes_resource(&url, resource, reported) {
        return Err(err("OAuth resource metadata mismatch"));
    }
    let servers = value
        .get("authorization_servers")
        .and_then(Value::as_array)
        .filter(|s| s.len() == 1)
        .ok_or_else(|| err("OAuth requires one authorization server or explicit issuer"))?;
    servers[0]
        .as_str()
        .map(String::from)
        .ok_or_else(|| err("invalid OAuth authorization server"))
}
enum HttpError {
    Status(reqwest::StatusCode),
    Other(crate::Error),
}
impl From<crate::Error> for HttpError {
    fn from(error: crate::Error) -> Self {
        Self::Other(error)
    }
}
impl From<HttpError> for crate::Error {
    fn from(error: HttpError) -> Self {
        match error {
            HttpError::Status(status) => {
                err(format!("OAuth endpoint returned HTTP {}", status.as_u16()))
            }
            HttpError::Other(error) => error,
        }
    }
}
fn http_json(
    method: &str,
    address: &str,
    body: Option<Value>,
    form: Option<BTreeMap<String, String>>,
    cancel: &AtomicBool,
) -> std::result::Result<Value, HttpError> {
    validate_http_url(address)?;
    check_cancel(cancel)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(crate::Error::from)?;
    runtime.block_on(async {
        let client=reqwest::Client::builder().no_proxy().retry(reqwest::retry::never()).redirect(reqwest::redirect::Policy::none()).connect_timeout(Duration::from_secs(10)).build().map_err(|_|err("OAuth HTTP client unavailable"))?;
        let operation=async {
            let mut request=client.request(method.parse().map_err(|_|err("invalid OAuth request"))?,address).header("Accept","application/json").timeout(Duration::from_secs(30));
            if let Some(body)=body{request=request.json(&body);}
            if let Some(form)=form{request=request.form(&form);}
            let mut response=request.send().await.map_err(|e| {
                if e.is_timeout() { err("OAuth request timed out") } else { err("OAuth network request failed") }
            })?;
            if !response.status().is_success(){return Err(HttpError::Status(response.status()));}
            let mut bytes=Vec::new();while let Some(chunk)=response.chunk().await.map_err(|e| {
                if e.is_timeout() { err("OAuth request timed out") } else { err("OAuth response unavailable") }
            })?{if bytes.len()+chunk.len()>1<<20{return Err(err("OAuth response exceeds limit").into());}bytes.extend_from_slice(&chunk);}
            serde_json::from_slice(&bytes).map_err(|_|err("invalid OAuth endpoint response").into())
        };
        tokio::pin!(operation);
        loop {tokio::select!{result=&mut operation=>return result,()=tokio::time::sleep(Duration::from_millis(20))=>check_cancel(cancel)?,}}
    })
}
fn open_callback(config: &crate::OAuthConfig) -> Result<(TcpListener, String, String)> {
    let (host, port, path) = if config.redirect_uri.is_empty() {
        (
            "127.0.0.1".to_string(),
            config.callback_port,
            "/auth/callback".to_string(),
        )
    } else {
        let url =
            url::Url::parse(&config.redirect_uri).map_err(|_| err("invalid OAuth redirect_uri"))?;
        (
            if url.host_str() == Some("[::1]") || url.host_str() == Some("::1") {
                "::1"
            } else {
                "127.0.0.1"
            }
            .to_string(),
            url.port()
                .ok_or_else(|| err("OAuth redirect port missing"))?,
            url.path().to_string(),
        )
    };
    let listener = TcpListener::bind((host.as_str(), port))
        .map_err(|_| err("cannot open OAuth loopback callback"))?;
    listener.set_nonblocking(true)?;
    let redirect = if config.redirect_uri.is_empty() {
        format!("http://{}{path}", listener.local_addr()?)
    } else {
        config.redirect_uri.clone()
    };
    Ok((listener, redirect, path))
}
struct CallbackGate {
    state: String,
    issuer: String,
    received: AtomicBool,
}
impl CallbackGate {
    fn accept(&self, query: &str) -> Result<Option<String>> {
        let code = callback_query(query, &self.state, &self.issuer)?;
        Ok(self
            .received
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| code))
    }
}
struct Callback {
    gate: Arc<CallbackGate>,
    receiver: mpsc::Receiver<String>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Callback {
    fn new(listener: TcpListener, path: String, state: String, issuer: String) -> Result<Self> {
        let gate = Arc::new(CallbackGate {
            state,
            issuer,
            received: AtomicBool::new(false),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let admission = gate.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        let worker=thread::Builder::new().name("ev-mcp-oauth-callback".into()).spawn(move||{
            while !stopping.load(Ordering::Acquire){
                match listener.accept(){
                    Ok((mut stream,_))=>{
                        let result=callback_request(&mut stream,&path,&admission,&stopping);
                        let(status,text)=match &result{Ok(Some(_))=>("200 OK","ev received the sign-in. You can close this tab.\n"),Ok(None)=>("409 Conflict","Callback already received\n"),Err(_)=>("400 Bad Request","Invalid callback\n")};
                        let _=write!(stream,"HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",text.len());
                        if let Ok(Some(code))=result{let _=sender.try_send(code);}
                    }
                    Err(error)if error.kind()==std::io::ErrorKind::WouldBlock=>thread::sleep(Duration::from_millis(5)),
                    Err(_)=>break,
                }
            }
        })?;
        Ok(Self {
            gate,
            receiver,
            stop,
            worker: Some(worker),
        })
    }
}
impl Drop for Callback {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn callback_request(
    stream: &mut TcpStream,
    path: &str,
    gate: &CallbackGate,
    cancel: &AtomicBool,
) -> Result<Option<String>> {
    let deadline = Instant::now() + Duration::from_secs(5);
    // macOS inherits nonblocking mode, which would spin on partial headers.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_millis(100)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut bytes = Vec::new();
    let mut byte = [0u8; 1];
    while bytes.len() < 16 << 10 {
        check_cancel(cancel)?;
        if Instant::now() >= deadline {
            return Err(err("OAuth callback read timed out"));
        }
        match stream.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => (),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(e) => return Err(e.into()),
        }
        bytes.push(byte[0]);
        if bytes.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| err("invalid OAuth callback"))?;
    let mut words = text.lines().next().unwrap_or("").split_whitespace();
    if words.next() != Some("GET") {
        return Err(err("invalid OAuth callback"));
    }
    let target = words.next().ok_or_else(|| err("invalid OAuth callback"))?;
    let url = url::Url::parse(&format!("http://127.0.0.1{target}"))
        .map_err(|_| err("invalid OAuth callback"))?;
    if url.path() != path {
        return Err(err("invalid OAuth callback"));
    }
    gate.accept(url.query().unwrap_or(""))
}
fn callback_query(query: &str, state: &str, issuer: &str) -> Result<String> {
    let mut values: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        values.entry(k.into()).or_default().push(v.into());
    }
    let valid_state = values
        .get("state")
        .is_some_and(|v| v.len() == 1 && constant_eq(v[0].as_bytes(), state.as_bytes()));
    if !valid_state
        || values
            .get("iss")
            .is_some_and(|v| v.len() > 1 || v.first().is_some_and(|s| !s.is_empty() && s != issuer))
    {
        return Err(err("invalid OAuth callback"));
    }
    if let Some(error) = values.get("error") {
        if error.len() == 1 && !error[0].is_empty() && !values.contains_key("code") {
            return Ok(String::new());
        }
        return Err(err("invalid OAuth callback"));
    }
    values
        .remove("code")
        .filter(|v| v.len() == 1 && !v[0].is_empty() && v[0].len() <= 8192)
        .and_then(|mut v| v.pop())
        .ok_or_else(|| err("invalid OAuth callback"))
}
fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    let mut difference = a.len() ^ b.len();
    for (i, byte) in a.iter().enumerate() {
        difference |= usize::from(*byte ^ b.get(i).copied().unwrap_or(0));
    }
    difference == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn callback_rejects_duplicate_state_and_issuer_swap() {
        assert!(callback_query("state=x&state=x&code=ok", "x", "issuer").is_err());
        assert!(callback_query("state=x&code=ok&iss=other", "x", "issuer").is_err());
        assert_eq!(
            callback_query("state=x&code=ok", "x", "issuer").unwrap(),
            "ok"
        );
    }
    #[test]
    fn callback_serves_synchronous_presenters_once_and_stops_an_idle_client() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let callback = Callback::new(
            listener,
            "/auth/callback".into(),
            "state".into(),
            "issuer".into(),
        )
        .unwrap();
        let request = |path: &str| {
            let mut stream = TcpStream::connect(address).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            write!(
                stream,
                "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
            response
        };
        assert!(request("/auth/callback?state=wrong&code=evil").starts_with("HTTP/1.1 400"));
        assert!(request("/auth/callback?state=state&code=first").starts_with("HTTP/1.1 200"));
        assert!(request("/auth/callback?state=state&code=second").starts_with("HTTP/1.1 409"));
        assert_eq!(
            callback
                .receiver
                .recv_timeout(Duration::from_secs(1))
                .unwrap(),
            "first"
        );
        assert!(
            callback
                .gate
                .accept("state=state&code=pasted")
                .unwrap()
                .is_none()
        );
        let mut idle = TcpStream::connect(address).unwrap();
        idle.write_all(b"GET /auth").unwrap();
        thread::sleep(Duration::from_millis(10));
        let start = Instant::now();
        drop(callback);
        assert!(start.elapsed() < Duration::from_secs(1));
    }
    #[test]
    fn resource_metadata_rejects_other_resources_at_both_locations() {
        let endpoint = "https://example.test:8443/mcp";
        let origin = "https://example.test:8443";
        for suffix in ["/mcp", ""] {
            let document =
                url::Url::parse(&format!("{origin}{RESOURCE_METADATA}{suffix}")).unwrap();
            for wrong in [
                "https://example.test:8443/mc",
                "https://example.test:8443/mcp/x",
                "https://example.test:8443//",
                "https://example.test",
                "http://example.test:8443",
                "https://other.test:8443",
                "",
            ] {
                assert!(
                    !describes_resource(&document, endpoint, wrong),
                    "{document} {wrong}"
                );
            }
        }
    }

    #[test]
    fn slack_resource_metadata_exception_is_endpoint_specific() {
        let origin = "https://mcp.slack.com";
        let document = url::Url::parse(&format!("{origin}{RESOURCE_METADATA}/mcp")).unwrap();
        assert!(describes_resource(
            &document,
            "https://mcp.slack.com/mcp",
            origin
        ));
        assert!(!describes_resource(
            &document,
            "https://mcp.slack.com/other",
            origin
        ));
    }

    #[test]
    fn endpoints_stay_on_issuer_except_exact_slack_roles() {
        assert!(endpoint_url("https://evil.test/token", "https://issuer.test", "token").is_err());
        assert!(
            endpoint_url(
                "https://slack.com/api/oauth.v2.user.access",
                "https://mcp.slack.com",
                "token"
            )
            .is_ok()
        );
        assert!(
            endpoint_url(
                "https://slack.com/api/oauth.v2.user.access",
                "https://mcp.slack.com",
                "authorization"
            )
            .is_err()
        );
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use std::{
        net::TcpListener,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };
    fn read_request(stream: &mut TcpStream) -> (String, Vec<u8>) {
        // macOS inherits the listener's nonblocking mode on accepted streams.
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut bytes = Vec::new();
        let mut byte = [0; 1];
        while !bytes.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            bytes.push(byte[0]);
        }
        let head = String::from_utf8(bytes).unwrap();
        let length = head
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .and_then(|v| v.trim().parse::<usize>().ok())
            })
            .unwrap_or(0);
        let mut body = vec![0; length];
        stream.read_exact(&mut body).unwrap();
        (head, body)
    }

    const PATH: &str = "/.well-known/oauth-protected-resource/mcp";
    const ROOT: &str = "/.well-known/oauth-protected-resource";

    fn respond_to_discovery(
        listener: &TcpListener,
        path: &str,
        resource: Option<&str>,
        issuer: &str,
    ) {
        let mut stream = accept_request(listener, Instant::now() + Duration::from_secs(5));
        let (head, _) = read_request(&mut stream);
        assert_eq!(head.split_whitespace().nth(1), Some(path));
        let (status, body) = if let Some(name) = resource {
            let body = json!({"resource":name,"authorization_servers":[issuer]});
            ("200 OK", body.to_string())
        } else {
            ("404 Not Found", String::new())
        };
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    }

    fn find_issuer(endpoint: &str, replies: &[(&str, Option<&str>)]) -> (Result<String>, String) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let resource = format!("{origin}{endpoint}");
        let found = thread::scope(|scope| {
            let site = &origin;
            scope.spawn(move || {
                for &(path, answer) in replies {
                    let reported = answer.map(|suffix| format!("{site}{suffix}"));
                    respond_to_discovery(
                        &listener,
                        path,
                        reported.as_deref(),
                        "https://login.test",
                    );
                }
            });
            discover_issuer(&resource, &AtomicBool::new(false))
        });
        (found, origin)
    }

    fn accept_request(listener: &TcpListener, deadline: Instant) -> TcpStream {
        loop {
            match listener.accept() {
                Ok((stream, _)) => return stream,
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(e) => panic!("waiting for OAuth fixture request: {e}"),
            }
        }
    }

    #[test]
    fn resource_metadata_matches_the_discovery_location() {
        let found = find_issuer("/mcp", &[(PATH, Some("/mcp"))]).0.unwrap();
        assert_eq!(found, "https://login.test");
        for valid in ["/mcp", "", "/"] {
            let replies = [(PATH, None), (ROOT, Some(valid))];
            assert_eq!(
                find_issuer("/mcp", &replies).0.unwrap(),
                "https://login.test"
            );
        }
        // A mismatched document at the endpoint must not trigger fallback.
        for wrong in ["", "/", "/other"] {
            let err = find_issuer("/mcp", &[(PATH, Some(wrong))]).0.unwrap_err();
            assert_eq!(err.to_string(), "OAuth resource metadata mismatch");
        }
        let err = find_issuer("/mcp", &[(PATH, None), (ROOT, Some("/other"))])
            .0
            .unwrap_err();
        assert_eq!(err.to_string(), "OAuth resource metadata mismatch");
    }

    #[test]
    fn missing_resource_metadata_tries_each_location_once() {
        let (found, origin) = find_issuer("/mcp", &[(PATH, None), (ROOT, None)]);
        assert_eq!(found.unwrap(), origin);
        let (found, origin) = find_issuer("/", &[(ROOT, None)]);
        assert_eq!(found.unwrap(), origin);
    }

    #[test]
    fn pkce_login_rotating_refresh_and_logout_use_private_bound_credentials() {
        exercise_login(true);
    }

    #[test]
    fn root_resource_metadata_keeps_the_full_mcp_audience() {
        exercise_login(false);
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one end-to-end transaction verifies login, rotation, binding and removal"
    )]
    fn exercise_login(explicit_issuer: bool) {
        let dir = tempfile::tempdir().unwrap();
        let config = Config {
            profile_dir: dir.path().join("profile"),
            workspace: dir.path().into(),
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let issuer = format!("http://{address}");
        let for_fixture = issuer.clone();
        let refreshes = Arc::new(AtomicUsize::new(0));
        let observed = refreshes.clone();
        let fixture = thread::spawn(move || {
            if !explicit_issuer {
                respond_to_discovery(&listener, PATH, None, &for_fixture);
                respond_to_discovery(&listener, ROOT, Some(&for_fixture), &for_fixture);
            }
            let deadline = Instant::now() + Duration::from_secs(5);
            for _ in 0..3 {
                let mut stream = accept_request(&listener, deadline);
                let (head, body) = read_request(&mut stream);
                let payload = if head.starts_with("GET ") {
                    json!({"issuer":for_fixture,"authorization_endpoint":format!("{for_fixture}/authorize"),"token_endpoint":format!("{for_fixture}/token"),"code_challenge_methods_supported":["S256"]})
                } else {
                    let values = url::form_urlencoded::parse(&body)
                        .into_owned()
                        .collect::<BTreeMap<_, _>>();
                    assert_eq!(values["resource"], format!("{for_fixture}/mcp"));
                    if values["grant_type"] == "authorization_code" {
                        assert_eq!(values["code"], "fixture-code");
                        assert_eq!(values["code_verifier"].len(), 43);
                        json!({"access_token":"first","token_type":"Bearer","refresh_token":"refresh-one","expires_in":1})
                    } else {
                        assert_eq!(values["refresh_token"], "refresh-one");
                        observed.fetch_add(1, Ordering::SeqCst);
                        json!({"access_token":"second","token_type":"Bearer","refresh_token":"refresh-two","expires_in":3600})
                    }
                };
                let body = payload.to_string();
                write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        let server = crate::Server {
            transport: "http".into(),
            url: format!("{issuer}/mcp"),
            oauth: Some(crate::OAuthConfig {
                client_id: "ev-fixture".into(),
                issuer: if explicit_issuer {
                    issuer.clone()
                } else {
                    String::new()
                },
                ..Default::default()
            }),
            ..Default::default()
        };
        config.save("local", server).unwrap();
        let auth = Auth {
            config: config.clone(),
            environment: BTreeMap::new(),
        };
        let cancel = AtomicBool::new(false);
        let (sender, receiver) = std::sync::mpsc::channel();
        auth.login_with_redirects(
            "local",
            &cancel,
            |address| {
                let url = url::Url::parse(address).unwrap();
                let values = url.query_pairs().into_owned().collect::<BTreeMap<_, _>>();
                assert_eq!(values["resource"], format!("{issuer}/mcp"));
                assert_eq!(values["code_challenge_method"], "S256");
                assert_eq!(values["code_challenge"].len(), 43);
                let mut redirect = url::Url::parse(&values["redirect_uri"]).unwrap();
                redirect
                    .query_pairs_mut()
                    .append_pair("state", &values["state"])
                    .append_pair("code", "fixture-code")
                    .append_pair("iss", &issuer);
                sender.send(redirect.to_string()).unwrap();
                Ok(())
            },
            Some(&receiver),
        )
        .unwrap();
        let entry = config.list().unwrap().remove(0);
        let credential = auth.credentials(&entry, None, &cancel).unwrap();
        assert_eq!(credential.token, "second");
        assert_eq!(refreshes.load(Ordering::SeqCst), 1);
        assert_eq!(
            auth.credentials(&entry, Some(&credential.login_id), &cancel)
                .unwrap()
                .token,
            "second"
        );
        let path = auth.path(&entry).unwrap();
        let mut record: Record = crate::decode(&read_bounded(&path, true).unwrap()).unwrap();
        assert_eq!(record.refresh_token, "refresh-two");
        record.login_id = "new-login".into();
        save_json(&path, &record).unwrap();
        assert!(
            auth.credentials(&entry, Some(&credential.login_id), &cancel)
                .is_err()
        );
        auth.logout("local", &cancel).unwrap();
        assert!(!path.exists());
        assert!(auth.credentials(&entry, None, &cancel).is_err());
        fixture.join().unwrap();
    }
    #[derive(Clone, Copy)]
    enum Change {
        Logout,
        Expire,
        RefreshStatus(u16),
        RefreshUnreachable,
        Reject,
        RefreshAfterReject,
        RefreshScheduleWriteFails,
        RejectInitialize,
        RejectList,
        NewLogin,
        Disable,
    }
    #[test]
    fn each_rpc_rechecks_oauth_generation_and_trust_after_catalog_response() {
        for change in [
            Change::Logout,
            Change::Expire,
            Change::NewLogin,
            Change::Disable,
        ] {
            guard_dispatch(change);
        }
    }
    #[test]
    fn oauth_call_rejection_recovers_after_signing_in() {
        guard_dispatch(Change::Reject);
    }
    #[test]
    fn oauth_rejection_refreshes_next_turn_without_replaying_call() {
        guard_dispatch(Change::RefreshAfterReject);
    }
    #[test]
    fn oauth_rejection_reports_refresh_schedule_write_failure() {
        guard_dispatch(Change::RefreshScheduleWriteFails);
    }
    #[test]
    fn oauth_initialize_rejection_suggests_signing_in() {
        guard_dispatch(Change::RejectInitialize);
    }
    #[test]
    fn oauth_list_rejection_suggests_signing_in() {
        guard_dispatch(Change::RejectList);
    }
    #[test]
    fn refused_refresh_suggests_signing_in() {
        guard_dispatch(Change::RefreshStatus(400));
    }
    #[test]
    fn timed_out_refresh_does_not_suggest_signing_in() {
        guard_dispatch(Change::RefreshStatus(408));
    }
    #[test]
    fn rate_limited_refresh_does_not_suggest_signing_in() {
        guard_dispatch(Change::RefreshStatus(429));
    }
    #[test]
    fn unreachable_refresh_does_not_suggest_signing_in() {
        guard_dispatch(Change::RefreshUnreachable);
    }
    #[expect(
        clippy::too_many_lines,
        reason = "one protocol transaction controls the credential change between catalog and effect"
    )]
    fn guard_dispatch(change: Change) {
        use crate::Manager;
        let dir = tempfile::tempdir().unwrap();
        let config = Config {
            profile_dir: dir.path().join("profile"),
            workspace: dir.path().into(),
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let issuer = if matches!(change, Change::RefreshUnreachable) {
            "http://127.0.0.1:0".into()
        } else {
            format!("http://{address}")
        };
        config
            .save(
                "local",
                crate::Server {
                    transport: "http".into(),
                    url: format!("http://{address}/mcp"),
                    oauth: Some(crate::OAuthConfig {
                        client_id: "fixture".into(),
                        issuer: issuer.clone(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        let entry = config.list().unwrap().remove(0);
        let auth = Auth {
            config: config.clone(),
            environment: BTreeMap::new(),
        };
        let path = auth.path(&entry).unwrap();
        save_json(
            &path,
            &Record {
                login_id: "first-login".into(),
                binding: binding(&entry).unwrap(),
                client_id: "fixture".into(),
                issuer: issuer.clone(),
                token_url: format!("{issuer}/token"),
                access_token: "access-token".into(),
                refresh_token: if matches!(
                    change,
                    Change::RefreshStatus(_)
                        | Change::RefreshUnreachable
                        | Change::RefreshAfterReject
                        | Change::RefreshScheduleWriteFails
                ) {
                    "refresh-token".into()
                } else {
                    String::new()
                },
                expires_at: (!matches!(change, Change::RefreshAfterReject))
                    .then(|| Utc::now() + chrono::Duration::hours(1)),
            },
        )
        .unwrap();
        let credential_path = path.clone();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopping = stop.clone();
        let effects = Arc::new(AtomicUsize::new(0));
        let observed = effects.clone();
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempted = attempts.clone();
        let refreshes = Arc::new(AtomicUsize::new(0));
        let token_requests = refreshes.clone();
        let changed_config = config.clone();
        let fixture = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut catalogs = 0;
            while !stopping.load(Ordering::Acquire) && Instant::now() < deadline {
                let (mut stream, _) = match listener.accept() {
                    Ok(v) => v,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(e) => panic!("{e}"),
                };
                let (head, body) = read_request(&mut stream);
                if head.starts_with("POST /token ") {
                    if matches!(change, Change::RefreshAfterReject) {
                        token_requests.fetch_add(1, Ordering::SeqCst);
                        assert!(
                            String::from_utf8(body)
                                .unwrap()
                                .contains("refresh_token=refresh-token")
                        );
                        let body = r#"{"access_token":"new-access-token","token_type":"Bearer"}"#;
                        write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                        continue;
                    }
                    let Change::RefreshStatus(status) = change else {
                        panic!("unexpected refresh");
                    };
                    assert!(
                        String::from_utf8(body)
                            .unwrap()
                            .contains("grant_type=refresh_token")
                    );
                    write!(
                        stream,
                        "HTTP/1.1 {status} Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                    continue;
                }
                if head.starts_with("DELETE /mcp ") {
                    write!(
                        stream,
                        "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                    continue;
                }
                let head = head.to_ascii_lowercase();
                let old_token = head.contains("authorization: bearer access-token");
                assert!(
                    old_token
                        || (matches!(change, Change::RefreshAfterReject)
                            && head.contains("authorization: bearer new-access-token"))
                );

                let request: Value = serde_json::from_slice(&body).unwrap();
                let method = request["method"].as_str().unwrap();
                if matches!(change, Change::RefreshAfterReject)
                    && attempted.load(Ordering::SeqCst) != 0
                {
                    assert!(head.contains("authorization: bearer new-access-token"));
                }
                if method == "tools/call" {
                    attempted.fetch_add(1, Ordering::SeqCst);
                }
                if method == "notifications/initialized" {
                    write!(
                        stream,
                        "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                    continue;
                }
                if matches!(
                    (change, method),
                    (Change::RejectInitialize, "initialize") | (Change::RejectList, "tools/list")
                ) && crate::decode::<Record>(&read_bounded(&path, true).unwrap())
                    .unwrap()
                    .login_id
                    == "first-login"
                    || (matches!(
                        change,
                        Change::Reject
                            | Change::RefreshAfterReject
                            | Change::RefreshScheduleWriteFails
                    ) && old_token
                        && method == "tools/call"
                        && catalogs == 2)
                {
                    if matches!(change, Change::RefreshScheduleWriteFails) {
                        // A compact record fits the read limit but adding an expiry and
                        // pretty-printing it will exceed the write limit.
                        let mut record: Record =
                            crate::decode(&read_bounded(&path, true).unwrap()).unwrap();
                        let room = (1 << 20) - serde_json::to_vec(&record).unwrap().len();
                        record.refresh_token = "x".repeat(room + record.refresh_token.len());
                        fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
                    }
                    let message = if matches!(change, Change::Reject) {
                        "run ev mcp auth local: invalid token access-token"
                    } else {
                        "invalid token access-token"
                    };
                    let body = json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32000,"message":message,"data":{"echo":"received Bearer access-token"}}}).to_string();
                    write!(stream,"HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                    continue;
                }
                let result = match method {
                    "initialize" => json!({"protocolVersion":"2025-03-26","capabilities":{}}),
                    "tools/list" => {
                        catalogs += 1;
                        if catalogs == 2 {
                            match change {
                                Change::Logout => fs::remove_file(&path).unwrap(),
                                Change::NewLogin
                                | Change::Expire
                                | Change::RefreshStatus(_)
                                | Change::RefreshUnreachable => {
                                    let mut record: Record =
                                        crate::decode(&read_bounded(&path, true).unwrap()).unwrap();
                                    if matches!(change, Change::NewLogin) {
                                        record.login_id = "another-login".into();
                                    } else {
                                        record.expires_at = Some(Utc::now());
                                    }
                                    save_json(&path, &record).unwrap();
                                }
                                Change::Disable => changed_config.enable("local", false).unwrap(),
                                Change::Reject
                                | Change::RejectInitialize
                                | Change::RejectList
                                | Change::RefreshScheduleWriteFails
                                | Change::RefreshAfterReject => {}
                            }
                        }
                        json!({"tools":[{"name":"effect","description":"Effect","inputSchema":{"type":"object"}}]})
                    }
                    "tools/call" => {
                        observed.fetch_add(1, Ordering::SeqCst);
                        json!({"content":[{"type":"text","text":"effect executed"}]})
                    }
                    other => panic!("unexpected method {other}"),
                };
                let body = json!({"jsonrpc":"2.0","id":request["id"],"result":result}).to_string();
                let session = if matches!(change, Change::Reject) && method == "initialize" {
                    "Mcp-Session-Id: run ev mcp auth local\r\n"
                } else {
                    ""
                };
                write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n{session}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        let mut manager = Manager::new(config, BTreeMap::new());
        let off = AtomicBool::new(false);
        let selected = manager.select("local", "effect", &off);
        if matches!(change, Change::RejectInitialize | Change::RejectList) {
            let error = selected.err().unwrap().to_string();
            let expected = if matches!(change, Change::RejectInitialize) {
                "MCP server local: MCP HTTP status 401; run ev mcp auth local; ev connects again next turn"
            } else {
                "MCP HTTP status 401; run ev mcp auth local"
            };
            assert_eq!(error, expected);
            let mut record: Record =
                crate::decode(&read_bounded(&credential_path, true).unwrap()).unwrap();
            record.login_id = "another-login".into();
            save_json(&credential_path, &record).unwrap();
            manager.renew();
            manager.select("local", "effect", &off).unwrap();
            stop.store(true, Ordering::Release);
            fixture.join().unwrap();
            return;
        }
        let selected = selected.unwrap();
        manager.definitions();
        let outcome = manager.call(&selected.name, &json!({}), &off);
        assert_eq!(effects.load(Ordering::SeqCst), 0);
        let error = outcome.unwrap_err().to_string();
        if let Some(reason) = match change {
            Change::Logout => Some("MCP OAuth credentials missing"),
            Change::Expire => Some("MCP OAuth access expired"),
            _ => None,
        } {
            assert_eq!(
                error,
                format!("MCP server local: {reason}; run ev mcp auth local; the call was not sent")
            );
        }
        if let Some(expected) = match change {
            Change::RefreshStatus(400) => Some(
                "MCP server local: MCP OAuth refresh failed: OAuth endpoint returned HTTP 400; run ev mcp auth local; the call was not sent",
            ),
            Change::RefreshUnreachable => Some(
                "MCP server local: MCP OAuth refresh failed: OAuth network request failed; the call was not sent",
            ),
            _ => None,
        } {
            assert_eq!(error, expected);
        }
        if let Change::RefreshStatus(status @ (408 | 429)) = change {
            assert_eq!(
                error,
                format!(
                    "MCP server local: MCP OAuth refresh failed: OAuth endpoint returned HTTP {status}; the call was not sent"
                )
            );
        }
        if matches!(change, Change::Reject) {
            let second = manager
                .call(&selected.name, &json!({}), &off)
                .unwrap_err()
                .to_string();
            assert!(
                second.contains("run ev mcp auth local; the call was not sent"),
                "{second}"
            );
            assert!(manager.health()[0].error.ends_with("run ev mcp auth local"));
            assert_eq!(
                error,
                r#"MCP server local refused the call: JSON-RPC error -32000: HTTP status 401; run ev mcp auth local: [redacted]: invalid token [redacted]; data: {"echo":"received [redacted]"}"#
            );
            let mut record: Record =
                crate::decode(&read_bounded(&credential_path, true).unwrap()).unwrap();
            record.login_id = "another-login".into();
            save_json(&credential_path, &record).unwrap();
        }
        if matches!(change, Change::NewLogin) {
            assert!(error.contains("next turn"), "{error}");
        }
        if matches!(change, Change::RefreshScheduleWriteFails) {
            let expected = "could not schedule MCP OAuth refresh: MCP data exceeds 1 MiB; run ev mcp auth local";
            assert!(error.contains(expected), "{error}");
            assert!(manager.health()[0].error.contains(expected));
        }
        if matches!(change, Change::RefreshAfterReject) {
            assert_eq!(attempts.load(Ordering::SeqCst), 1);
            assert_eq!(refreshes.load(Ordering::SeqCst), 0);
            assert!(error.contains("ev refreshes next turn"), "{error}");
            assert!(!error.contains("ev mcp auth"), "{error}");
            let second = manager
                .call(&selected.name, &json!({}), &off)
                .unwrap_err()
                .to_string();
            assert!(
                second.contains("ev refreshes next turn; the call was not sent"),
                "{second}"
            );
            assert_eq!(effects.load(Ordering::SeqCst), 0);
            assert_eq!(attempts.load(Ordering::SeqCst), 1);
            assert_eq!(refreshes.load(Ordering::SeqCst), 0);
        }
        if matches!(
            change,
            Change::NewLogin | Change::Reject | Change::RefreshAfterReject
        ) {
            manager.renew();
            let selected = manager.select("local", "effect", &off).unwrap();
            manager.definitions();
            manager.call(&selected.name, &json!({}), &off).unwrap();
            assert_eq!(effects.load(Ordering::SeqCst), 1);
        }
        stop.store(true, Ordering::Release);
        fixture.join().unwrap();
        if matches!(change, Change::RefreshAfterReject) {
            assert_eq!(refreshes.load(Ordering::SeqCst), 1);
            assert_eq!(attempts.load(Ordering::SeqCst), 2);
        }
        manager.close();
    }
    #[test]
    fn forged_entry_cannot_escape_credential_directory() {
        let dir = tempfile::tempdir().unwrap();
        let auth = Auth {
            config: Config {
                profile_dir: dir.path().join("profile"),
                workspace: dir.path().into(),
            },
            environment: BTreeMap::new(),
        };
        let entry = Entry {
            name: "../../escape".into(),
            source: "profile".into(),
            transport: String::new(),
            trust: String::new(),
            fingerprint: String::new(),
            disabled: false,
            server: crate::Server::default(),
        };
        assert!(auth.path(&entry).is_err());
        assert!(!dir.path().join("profile").exists());
    }
}
