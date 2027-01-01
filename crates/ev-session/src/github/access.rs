//! Who the server is to GitHub: its settings file, the credential or the
//! GitHub CLI login it uses, and the account and repository of a request.
use super::{
    SETTINGS_FILE, Service, WatchCache, check, read_gate, split_repository, valid_segment,
};
use crate::{ErrorCode, Result, SessionError, hex};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// How long a credential's login is reused before it is asked again.
const LOGIN_TTL: Duration = Duration::from_secs(600);

/// How long the GitHub CLI's token is reused before it is asked again: a
/// `gh auth login` or logout applies within this.
const GH_TTL: Duration = Duration::from_secs(300);

/// How long a failed ask of the GitHub CLI stands before it is tried again.
const GH_FAILURE_TTL: Duration = Duration::from_secs(30);

/// How long the GitHub CLI may take to answer before it is stopped.
pub(super) const GH_DEADLINE: Duration = Duration::from_secs(5);

/// The only origins the GitHub CLI's login is sent to: GitHub.com's. Any
/// other service needs a token in the file.
const GITHUB_WEB: &str = "https://github.com";

const GITHUB_API: &str = "https://api.github.com";

/// Where the GitHub CLI is looked for: on the server's path, then where
/// installers put it, as a service's path may be short.
pub(super) const GH_PROGRAMS: [&str; 4] = [
    "gh",
    "/opt/homebrew/bin/gh",
    "/usr/local/bin/gh",
    "/usr/bin/gh",
];

/// What the operator configured: where GitHub is, the credential, and the
/// repositories the server may act on. Every field may be left out.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Settings {
    /// Empty: the GitHub CLI's login for `web_url`'s host.
    #[serde(default)]
    pub(super) token: String,
    /// None: every repository the credential reaches. Empty: none.
    #[serde(default)]
    pub(super) repositories: Option<Vec<String>>,
    #[serde(default = "default_api")]
    pub(super) api_url: String,
    #[serde(default = "default_web")]
    pub(super) web_url: String,
    #[serde(default = "default_warm_budget")]
    pub(super) warm_pull_requests_per_hour: usize,
    #[serde(skip)]
    pub(super) generation: [u8; 32],
}

impl Settings {
    /// The repositories the operator named.
    pub(super) fn listed(&self) -> &[String] {
        self.repositories.as_deref().unwrap_or_default()
    }

    pub(super) fn check_allowed(&self, repository: &str) -> Result<()> {
        if self.repositories.is_none()
            || self
                .listed()
                .iter()
                .any(|listed| listed.eq_ignore_ascii_case(repository))
        {
            return Ok(());
        }
        Err(SessionError::new(
            ErrorCode::Forbidden,
            format!("{repository} is not a repository this server is configured for"),
        ))
    }
}

fn default_warm_budget() -> usize {
    900
}

fn default_api() -> String {
    GITHUB_API.into()
}

fn default_web() -> String {
    GITHUB_WEB.into()
}

/// The resolved scope of one request: the credential, whose account it is,
/// and the repository it acts on.
#[derive(Clone)]
pub(crate) struct Access {
    pub(super) settings: Settings,
    pub(super) watch: Option<Arc<Mutex<WatchCache>>>,
    pub(crate) login: String,
    /// A digest of the token, so a write is bound to the credential that
    /// submitted it without keeping the token itself.
    pub(crate) credential: String,
    pub(crate) owner: String,
    pub(crate) name: String,
}

impl Access {
    pub(crate) fn repository(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
    pub(super) fn repo_path(&self, rest: &str) -> String {
        format!("/repos/{}/{}{rest}", self.owner, self.name)
    }
}

impl Service {
    pub(super) fn settings(&self) -> Result<Settings> {
        let bytes = match ev_store::fs::read(&self.settings_path, 64 << 10) {
            Ok(bytes) => bytes,
            Err(ev_store::Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                b"{}".to_vec()
            }
            Err(error) => {
                return Err(SessionError::unavailable(format!(
                    "{SETTINGS_FILE} is unreadable: {error}"
                )));
            }
        };
        let mut settings: Settings = serde_json::from_slice(&bytes)
            .map_err(|error| SessionError::unavailable(format!("{SETTINGS_FILE}: {error}")))?;
        settings.warm_pull_requests_per_hour = settings.warm_pull_requests_per_hour.min(1200);
        for url in [&settings.api_url, &settings.web_url] {
            if !secure_url(url) {
                return Err(SessionError::unavailable(format!(
                    "{SETTINGS_FILE}: {url} must be HTTPS, or HTTP on a loopback address"
                )));
            }
        }
        settings.token = settings.token.trim().to_string();
        if settings.token.is_empty()
            && (settings.web_url.trim_end_matches('/') != GITHUB_WEB
                || settings.api_url.trim_end_matches('/') != GITHUB_API)
        {
            return Err(SessionError::unavailable(format!(
                "{SETTINGS_FILE} needs a token for {}: the GitHub CLI's login is used only for github.com",
                settings.api_url
            )));
        }
        if settings.token.chars().any(char::is_control) {
            return Err(SessionError::unavailable(format!(
                "{SETTINGS_FILE}: the token has control characters"
            )));
        }
        if settings
            .listed()
            .iter()
            .any(|repository| split_repository(repository).is_none())
        {
            return Err(SessionError::unavailable(format!(
                "{SETTINGS_FILE}: repositories are owner/name"
            )));
        }
        settings.generation = Sha256::digest(&bytes).into();
        Ok(settings)
    }

    /// `settings` with its credential: the file's token, or else the
    /// GitHub CLI's login, which `settings()` allows only for GitHub.com.
    pub(super) async fn credentialed(&self, mut settings: Settings) -> Result<Settings> {
        if settings.token.is_empty() {
            settings.token = self.gh_token(false).await?;
        }
        Ok(settings)
    }

    /// The GitHub CLI's token for github.com, as `gh auth token` prints it.
    /// One ask at a time, off the runtime's workers and within a deadline;
    /// a token is reused for minutes, a failure for seconds.
    pub(super) async fn gh_token(&self, fresh: bool) -> Result<String> {
        let mut cached = self.gh_token.lock().await;
        if let Some((answer, read)) = cached.as_ref() {
            let ttl = if answer.is_ok() {
                GH_TTL
            } else {
                GH_FAILURE_TTL
            };
            if read.elapsed()
                < if fresh {
                    ttl.min(Duration::from_secs(1))
                } else {
                    ttl
                }
            {
                return answer.clone().map_err(SessionError::unavailable);
            }
        }
        let answer = self.ask_gh().await;
        *cached = Some((answer.clone(), Instant::now()));
        answer.map_err(SessionError::unavailable)
    }

    async fn ask_gh(&self) -> std::result::Result<String, String> {
        for program in &self.gh_programs {
            let Ok(child) = tokio::process::Command::new(program)
                .args(["auth", "token", "--hostname", "github.com"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true)
                .spawn()
            else {
                continue;
            };
            // past the deadline the wait is dropped, and the child with it,
            // which kills it.
            let Ok(Ok(out)) =
                tokio::time::timeout(self.gh_deadline, child.wait_with_output()).await
            else {
                return Err(format!(
                    "the GitHub CLI did not answer within {} seconds",
                    self.gh_deadline.as_secs_f32()
                ));
            };
            let token = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if out.status.success() && !token.is_empty() && !token.chars().any(char::is_control) {
                return Ok(token);
            }
        }
        Err(format!(
            "this server has no GitHub login; run `gh auth login` on its machine, \
             or add a token to {SETTINGS_FILE} in its configuration directory"
        ))
    }

    /// The scope of a request on `owner/name`: the repository must be one
    /// the operator listed, and the credential must answer as an account.
    pub(crate) async fn access(&self, owner: &str, name: &str) -> Result<Access> {
        if !valid_segment(owner) || !valid_segment(name) {
            return Err(SessionError::invalid("a repository is owner/name"));
        }
        self.access_configured(owner, name, self.settings()?).await
    }

    pub(super) async fn access_configured(
        &self,
        owner: &str,
        name: &str,
        settings: Settings,
    ) -> Result<Access> {
        self.access_with_refresh(owner, name, settings, false, None)
            .await
    }

    pub(super) async fn access_with_refresh(
        &self,
        owner: &str,
        name: &str,
        mut settings: Settings,
        fresh: bool,
        watch: Option<Arc<Mutex<WatchCache>>>,
    ) -> Result<Access> {
        if !valid_segment(owner) || !valid_segment(name) {
            return Err(SessionError::invalid("a repository is owner/name"));
        }
        settings.check_allowed(&format!("{owner}/{name}"))?;
        // the repository is authorized before any credential is looked for.
        if settings.token.is_empty() {
            settings.token = self.gh_token(fresh).await?;
        }
        let credential = credential(&settings);
        if let Some(watch) = &watch {
            crate::lock(watch)
                .answers
                .retain(|(scope, _, _), _| scope == &credential);
        }
        let login = self.login(&settings, &credential, watch.as_deref()).await?;
        Ok(Access {
            settings,
            watch,
            login,
            credential,
            owner: owner.into(),
            name: name.into(),
        })
    }

    pub(super) async fn login(
        &self,
        settings: &Settings,
        credential: &str,
        watch: Option<&Mutex<WatchCache>>,
    ) -> Result<String> {
        if let Some((login, at)) = crate::lock(&self.logins).get(credential)
            && at.elapsed() < LOGIN_TTL
        {
            return Ok(login.clone());
        }
        let _gate = read_gate(&self.login_gates, credential.to_owned()).await;
        if let Some((login, at)) = crate::lock(&self.logins).get(credential)
            && at.elapsed() < LOGIN_TTL
        {
            return Ok(login.clone());
        }
        let answer = self
            .read_json(settings, credential, "/user", &[], watch)
            .await?;
        let answer = check(answer, "the account")?;
        let login = answer.body["login"]
            .as_str()
            .filter(|login| !login.is_empty())
            .ok_or_else(|| {
                SessionError::unavailable("GitHub did not say whose credential this is")
            })?
            .to_owned();
        crate::lock(&self.logins).insert(credential.into(), (login.clone(), Instant::now()));
        Ok(login)
    }
}

/// The scope a credential acts in: the API address it is sent to and a
/// digest of the token. The same token at another address may answer as
/// another account, or for another copy of the repository.
pub(super) fn credential(settings: &Settings) -> String {
    let mut digest = Sha256::new();
    digest.update(settings.api_url.trim_end_matches('/').as_bytes());
    digest.update([0]);
    digest.update(settings.token.trim().as_bytes());
    hex(&digest.finalize()[..8])
}

pub(super) fn secure_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    match parsed.scheme() {
        "https" => parsed.host_str().is_some_and(|host| !host.is_empty()),
        // plain HTTP only to this machine, as a test double or a tunnel.
        "http" => parsed
            .host_str()
            .and_then(|host| {
                host.trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .ok()
            })
            .is_some_and(|ip| ip.is_loopback()),
        _ => false,
    }
}
