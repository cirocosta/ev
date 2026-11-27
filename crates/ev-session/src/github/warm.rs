//! The bounded, server-local first page of open pull requests.
use super::{
    Access, Answer, Kind, Service, Settings, list_query, read_bounded, refusal, summary, text,
};
use crate::{ErrorCode, Result, SessionError};
use reqwest::header::{HeaderMap, LINK};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

pub const CAPABILITY: &str = "github-warm-pulls-v1";
const REPOSITORIES: usize = 64;
const FRESH: Duration = Duration::from_mins(6);
const LAST_GOOD: Duration = Duration::from_mins(30);
const RETRY: Duration = Duration::from_mins(1);
const HOUR: Duration = Duration::from_hours(1);
const WAIT: Duration = Duration::from_secs(5);

type Scope = ([u8; 32], [u8; 32]);

#[derive(Default)]
pub(super) struct Warm {
    slots: HashMap<String, Slot>,
    scope: Option<Scope>,
    rates: VecDeque<(RateKey, Rate)>,
}

type RateKey = (String, [u8; 32]);

#[derive(Default)]
struct Rate {
    attempts: VecDeque<Instant>,
    blocked: Option<Instant>,
}

#[derive(Default)]
struct Slot {
    last_attempt: Option<Instant>,
    snapshot: Option<Snapshot>,
    failed: Option<(Instant, SessionError)>,
    flight: Option<watch::Receiver<()>>,
    invalidated: bool,
    // a denial on a tail read also fences a page-1 request in flight.
    denial: u64,
}

#[derive(Clone)]
struct Snapshot {
    page: Arc<Value>,
    digest: [u8; 32],
    etag: Option<reqwest::header::HeaderValue>,
    revision: String,
    paging: String,
    fetched_at: chrono::DateTime<chrono::Utc>,
    checked_at: Instant,
}

impl Slot {
    fn stale(&self, snapshot: &Snapshot) -> bool {
        self.invalidated || self.failed.is_some() || snapshot.checked_at.elapsed() >= FRESH
    }

    fn servable(&self) -> Option<&Snapshot> {
        self.snapshot
            .as_ref()
            .filter(|s| s.checked_at.elapsed() < LAST_GOOD)
    }

    fn fail(&mut self, error: SessionError) {
        if is_denial(&error) {
            self.snapshot = None;
            self.denial += 1;
        }
        self.failed = Some((Instant::now(), error));
    }
}

impl Warm {
    fn enter(&mut self, scope: &Scope) {
        if self.scope.as_ref() != Some(scope) {
            self.slots.clear();
            self.scope = Some(*scope);
        }
    }

    fn rate(&mut self, key: &RateKey) -> &mut Rate {
        let entry = self
            .rates
            .iter()
            .position(|(saved, _)| saved == key)
            .and_then(|index| self.rates.remove(index));
        if self.rates.len() == 8 {
            self.rates.pop_front();
        }
        self.rates
            .push_back(entry.unwrap_or_else(|| (key.clone(), Rate::default())));
        &mut self.rates.back_mut().expect("rate just inserted").1
    }
}

impl Rate {
    fn prune_attempts(&mut self) {
        while self.attempts.front().is_some_and(|at| at.elapsed() >= HOUR) {
            self.attempts.pop_front();
        }
    }

    fn admit(&mut self, limit: usize) -> Result<()> {
        self.prune_attempts();
        let now = Instant::now();
        if self.blocked.is_some_and(|at| now < at) || self.attempts.len() >= limit {
            return Err(SessionError::unavailable(
                "GitHub pull request refresh is rate limited; try again later",
            ));
        }
        self.attempts.push_back(now);
        Ok(())
    }

    fn feedback(answer: &Answer) -> (bool, Option<Instant>) {
        let seconds = |name: &str| answer.headers.get(name)?.to_str().ok()?.parse::<u64>().ok();
        let retry = seconds("retry-after");
        let spent = seconds("x-ratelimit-remaining") == Some(0);
        let limited = rate_limited(answer);
        if spent || limited || retry.is_some() {
            let reset = if spent {
                seconds("x-ratelimit-reset")
                    .and_then(|at| at.checked_sub(chrono::Utc::now().timestamp().cast_unsigned()))
            } else {
                None
            };
            let delay = reset
                .into_iter()
                .chain(retry)
                .max()
                .map_or(RETRY, |s| Duration::from_secs(s.max(1)));
            let now = Instant::now();
            // an unrepresentable deadline is still a backoff, not a panic.
            let until = now.checked_add(delay).unwrap_or(now + HOUR);
            return (limited, Some(until));
        }
        (limited, None)
    }
}

impl Service {
    pub(super) fn fence_ready_pull_list(&self, repository: &str) {
        // Dropping the slot also detaches old work. A later refresh must
        // neither seed from its snapshot nor join its flight.
        crate::lock(&self.warm)
            .slots
            .remove(&repository.to_ascii_lowercase());
    }

    pub(super) fn invalidate_pull_list(&self, repository: &str) {
        let mut warm = crate::lock(&self.warm);
        if let Some(slot) = warm.slots.get_mut(&repository.to_ascii_lowercase()) {
            slot.invalidated = true;
            // a read that started before the write cannot publish afterwards.
            slot.flight = None;
            if let Some(snapshot) = &mut slot.snapshot {
                snapshot.etag = None;
            }
        }
    }

    pub(super) fn note_pull_list_denial(&self, access: &Access, answer: &Answer) {
        if !matches!(answer.status.as_u16(), 401 | 403 | 404 | 410) || rate_limited(answer) {
            return;
        }
        let mut warm = crate::lock(&self.warm);
        if warm.scope == Some(scope(&access.settings))
            && let Some(slot) = warm
                .slots
                .get_mut(&access.repository().to_ascii_lowercase())
        {
            slot.fail(SessionError::new(
                if matches!(answer.status.as_u16(), 401 | 403) {
                    ErrorCode::Forbidden
                } else {
                    ErrorCode::NotFound
                },
                "GitHub no longer grants access to the pull request list",
            ));
        }
    }

    /// Serve or revalidate the first open PR page, or continue a live paging run.
    pub async fn warm_pulls(
        self: &Arc<Self>,
        owner: &str,
        name: &str,
        page: u32,
        refresh: bool,
        paging: Option<&str>,
    ) -> Result<Value> {
        let repo = format!("{owner}/{name}").to_ascii_lowercase();
        let (settings, scope) = self.warm_settings(&repo).await?;
        if page > 1 {
            return self
                .warm_tail(settings, &scope, &repo, page, paging.unwrap_or_default())
                .await;
        }
        let (wait, flight) = {
            let mut warm = crate::lock(&self.warm);
            warm.enter(&scope);
            let slot = warm.slots.entry(repo.clone()).or_default();
            let wait = refresh || slot.servable().is_none();
            (
                wait,
                self.start_page(&mut warm, settings, &scope, &repo, refresh),
            )
        };
        let mut live = false;
        let admission_error = match flight {
            Ok(Some(mut flight)) if wait => {
                let completed = tokio::time::timeout(WAIT, flight.changed()).await.is_ok();
                self.confirm_scope(&repo, &scope).await?;
                live = refresh && completed;
                None
            }
            other => other.err(),
        };
        let (snapshot, checking) = {
            let warm = crate::lock(&self.warm);
            let slot = warm
                .slots
                .get(&repo)
                .filter(|_| warm.scope.as_ref() == Some(&scope))
                .ok_or_else(scope_changed)?;
            let checking = slot.flight.is_some();
            let snapshot = slot.servable().map(|s| (s.clone(), slot.stale(s)));
            if snapshot.is_none() && !checking {
                return Err(slot
                    .failed
                    .as_ref()
                    .map(|(_, error)| error.clone())
                    .or(admission_error)
                    .unwrap_or_else(|| {
                        SessionError::unavailable("the open pull request page is not ready")
                    }));
            }
            (snapshot, checking)
        };
        Ok(render_first(&repo, snapshot, checking, live))
    }

    async fn warm_settings(&self, repo: &str) -> Result<(Settings, Scope)> {
        let settings = self.settings()?;
        if settings.warm_pull_requests_per_hour == 0 {
            return Err(SessionError {
                reason: Some("github_warm_pulls_disabled"),
                ..SessionError::unavailable("warm GitHub pull requests are disabled")
            });
        }
        if !settings
            .repositories
            .iter()
            .take(REPOSITORIES)
            .any(|listed| listed.eq_ignore_ascii_case(repo))
        {
            return Err(SessionError::new(
                ErrorCode::Forbidden,
                "the repository is not configured for warm GitHub pull requests",
            ));
        }
        let settings = self.credentialed(settings).await?;
        let scope = scope(&settings);
        Ok((settings, scope))
    }

    async fn confirm_scope(&self, repo: &str, scope: &Scope) -> Result<()> {
        if &self.warm_settings(repo).await?.1 != scope {
            return Err(scope_changed());
        }
        Ok(())
    }

    fn start_page(
        self: &Arc<Self>,
        warm: &mut Warm,
        settings: Settings,
        scope: &Scope,
        repo: &str,
        force: bool,
    ) -> Result<Option<watch::Receiver<()>>> {
        let slot = warm.slots.entry(repo.into()).or_default();
        if let Some(flight) = &slot.flight {
            return Ok(Some(flight.clone()));
        }
        if slot
            .failed
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed() < RETRY)
            || (!force && slot.snapshot.as_ref().is_some_and(|s| !slot.stale(s)))
        {
            return Ok(None);
        }
        let permit = Arc::clone(&self.warm_reads)
            .try_acquire_owned()
            .map_err(|_| busy())?;
        let rate_key = rate_key(&settings, scope);
        warm.rate(&rate_key)
            .admit(settings.warm_pull_requests_per_hour)?;
        let slot = warm.slots.get_mut(repo).expect("slot just inserted");
        slot.last_attempt = Some(Instant::now());
        let previous = slot.snapshot.clone();
        let etag = previous.as_ref().and_then(|s| s.etag.clone());
        let denial = slot.denial;
        let (done, flight) = watch::channel(());
        slot.flight = Some(flight.clone());
        let (service, scope, repo) = (Arc::clone(self), *scope, repo.to_owned());
        let started = flight.clone();
        tokio::spawn(async move {
            let update = service
                .pull_page(&settings, &rate_key, &repo, 1, etag)
                .await
                .and_then(|answer| prepare(&settings.api_url, &repo, &answer, previous.as_ref()));
            let current = service.confirm_scope(&repo, &scope).await;
            drop(permit);
            let mut warm = crate::lock(&service.warm);
            if warm.scope.as_ref() == Some(&scope)
                && let Some(slot) = warm.slots.get_mut(&repo)
                && slot
                    .flight
                    .as_ref()
                    .is_some_and(|f| f.same_channel(&started))
            {
                slot.flight = None;
                if current.is_err() {
                    warm.slots.remove(&repo);
                } else if slot.denial == denial {
                    let mut update = update;
                    match &mut update {
                        Ok(Checked::Update(page, etag)) => publish(slot, page, etag.take()),
                        Ok(Checked::UnusableLink) => {
                            // let the usual retry fetch a full page within budget.
                            if let Some(snapshot) = &mut slot.snapshot {
                                snapshot.etag = None;
                            }
                            slot.fail(SessionError::unavailable(
                                "GitHub returned unreadable pull request pagination",
                            ));
                        }
                        Err(error) => slot.fail(error.clone()),
                    }
                    drop(warm);
                    drop(update);
                }
            }
            drop(done);
        });
        Ok(Some(flight))
    }

    async fn warm_tail(
        &self,
        settings: Settings,
        scope: &Scope,
        repo: &str,
        page: u32,
        paging: &str,
    ) -> Result<Value> {
        let permit = self.warm_reads.try_acquire().map_err(|_| busy())?;
        let rate_key = rate_key(&settings, scope);
        {
            let mut warm = crate::lock(&self.warm);
            live_prefix(&warm, scope, repo, paging)?;
            warm.rate(&rate_key)
                .admit(settings.warm_pull_requests_per_hour)?;
        }
        let reply = self
            .pull_page(&settings, &rate_key, repo, page, None)
            .await
            .and_then(|answer| pull_reply(repo, page, &answer));
        let current = self.confirm_scope(repo, scope).await;
        drop(permit);
        let mut warm = crate::lock(&self.warm);
        current?;
        if warm.scope.as_ref() != Some(scope) {
            return Err(scope_changed());
        }
        let mut reply = match reply {
            Ok(reply) => reply,
            Err(error) => {
                if is_denial(&error) {
                    warm.slots
                        .get_mut(repo)
                        .ok_or_else(scope_changed)?
                        .fail(error.clone());
                } else {
                    live_prefix(&warm, scope, repo, paging)?;
                }
                return Err(error);
            }
        };
        let revision = live_prefix(&warm, scope, repo, paging)?.revision.clone();
        drop(warm);
        reply["revision"] = json!(revision);
        reply["paging"] = json!(paging);
        Ok(reply)
    }

    async fn pull_page(
        &self,
        settings: &Settings,
        rate_key: &RateKey,
        repo: &str,
        page: u32,
        etag: Option<reqwest::header::HeaderValue>,
    ) -> Result<Answer> {
        let mut request = self.github_request(
            settings,
            Method::GET,
            &format!("/repos/{repo}/pulls"),
            &list_query("open", page),
        );
        if let Some(etag) = etag {
            request = request.header(reqwest::header::IF_NONE_MATCH, etag);
        }
        let response = request
            .send()
            .await
            .map_err(|_| SessionError::unavailable("the connection to GitHub failed"))?;
        let status = response.status();
        let headers = response.headers().clone();
        // retain status and rate headers even if the body is unreadable.
        let body = read_bounded(response, 4 << 20)
            .await
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(Value::Null);
        let mut answer = Answer {
            status,
            headers,
            body,
        };
        let (limited, until) = Rate::feedback(&answer);
        if let Some(until) = until {
            let mut warm = crate::lock(&self.warm);
            let blocked = &mut warm.rate(rate_key).blocked;
            *blocked = Some(blocked.map_or(until, |old| old.max(until)));
        }
        if limited {
            return Err(SessionError::unavailable(
                "GitHub is rate limiting pull request reads; try again later",
            ));
        }
        // a spent budget must not hide a definitive access denial.
        answer.headers.remove("x-ratelimit-remaining");
        if status.is_success() || (page == 1 && status == StatusCode::NOT_MODIFIED) {
            Ok(answer)
        } else {
            Err(refusal(&answer, "pull requests"))
        }
    }

    /// One slow pass over configured repositories, even when no client is browsing.
    pub async fn warm_pull_pass(self: &Arc<Self>) {
        let Ok(settings) = self.settings() else {
            return;
        };
        if settings.warm_pull_requests_per_hour <= 1 {
            return;
        }
        let Ok(settings) = self.credentialed(settings).await else {
            return;
        };
        let scope = scope(&settings);
        let rate_key = rate_key(&settings, &scope);
        let mut repos: Vec<_> = settings
            .repositories
            .iter()
            .take(REPOSITORIES)
            .map(|repo| repo.to_ascii_lowercase())
            .collect();
        {
            let mut warm = crate::lock(&self.warm);
            warm.enter(&scope);
            // never-tried first, then oldest attempt, including failed checks.
            repos.sort_by_key(|repo| warm.slots.get(repo).and_then(|slot| slot.last_attempt));
        }
        for repo in repos {
            if self.confirm_scope(&repo, &scope).await.is_err() {
                break;
            }
            let flight = {
                let mut warm = crate::lock(&self.warm);
                warm.enter(&scope);
                let due = warm
                    .slots
                    .get(&repo)
                    .and_then(|slot| slot.snapshot.as_ref())
                    .is_none_or(|snapshot| snapshot.checked_at.elapsed() >= Duration::from_mins(5));
                // leave the final eighth of the local budget for interactive reads.
                let rate = warm.rate(&rate_key);
                rate.prune_attempts();
                if due && rate.attempts.len() < settings.warm_pull_requests_per_hour * 7 / 8 {
                    self.start_page(&mut warm, settings.clone(), &scope, &repo, true)
                        .ok()
                        .flatten()
                } else {
                    None
                }
            };
            if let Some(mut flight) = flight {
                let _ = flight.changed().await;
            }
        }
    }
}

fn busy() -> SessionError {
    SessionError::unavailable("GitHub pull request reads are busy; try again later")
}

fn scope(settings: &Settings) -> Scope {
    (
        settings.generation,
        Sha256::digest(settings.token.as_bytes()).into(),
    )
}

fn rate_key(settings: &Settings, scope: &Scope) -> RateKey {
    let origin = reqwest::Url::parse(&settings.api_url).map_or_else(
        |_| settings.api_url.clone(),
        |url| url.origin().ascii_serialization(),
    );
    (origin, scope.1)
}

fn rate_limited(answer: &Answer) -> bool {
    answer.status == StatusCode::TOO_MANY_REQUESTS
        || (answer.status == StatusCode::FORBIDDEN
            && (answer
                .headers
                .get("x-ratelimit-remaining")
                .is_some_and(|value| value == "0")
                || answer.headers.contains_key("retry-after")
                || text(&answer.body, "message")
                    .to_ascii_lowercase()
                    .contains("rate limit")))
}

fn is_denial(error: &SessionError) -> bool {
    matches!(error.code, ErrorCode::Forbidden | ErrorCode::NotFound)
}

fn scope_changed() -> SessionError {
    SessionError::conflict("GitHub configuration changed; reload open pull requests")
}

fn live_prefix<'a>(
    warm: &'a Warm,
    scope: &Scope,
    repo: &str,
    paging: &str,
) -> Result<&'a Snapshot> {
    if warm.scope.as_ref() == Some(scope)
        && let Some(slot) = warm.slots.get(repo)
    {
        if let Some(snapshot) = &slot.snapshot
            && snapshot.paging == paging
            && !slot.stale(snapshot)
        {
            return Ok(snapshot);
        }
        if let Some((_, error)) = &slot.failed {
            return Err(error.clone());
        }
    }
    Err(SessionError::conflict(
        "revalidate open pull request page 1 before paging",
    ))
}

fn pull_reply(repo: &str, page: u32, answer: &Answer) -> Result<Value> {
    #[cfg(test)]
    tests::hold_projection(repo);
    let rows = answer
        .body
        .as_array()
        .filter(|rows| rows.len() <= 30)
        .ok_or_else(|| {
            SessionError::unavailable("GitHub returned an unreadable pull request page")
        })?;
    let items: Vec<_> = rows.iter().map(|row| summary(row, Kind::Pull)).collect();
    Ok(
        json!({"repository": repo, "kind": "pull", "state": "open", "page": page,
        "items": items, "next": answer.next_page().filter(|p| *p > page), "source": "live"}),
    )
}

fn render_first(
    repo: &str,
    snapshot: Option<(Snapshot, bool)>,
    checking: bool,
    live: bool,
) -> Value {
    let Some((snapshot, stale)) = snapshot else {
        return json!({"repository": repo, "kind": "pull", "state": "open", "page": 1,
            "items": [], "next": null, "has_more": null, "source": "loading", "checking": true});
    };
    let live = live && !stale && !checking;
    let mut page = (*snapshot.page).clone();
    page["source"] = json!(if live { "live" } else { "warm" });
    page["stale"] = json!(stale);
    page["checking"] = json!(checking);
    page["revision"] = json!(snapshot.revision);
    page["fetched_at"] = json!(snapshot.fetched_at);
    if live && !page["next"].is_null() {
        page["paging"] = json!(snapshot.paging);
    } else if !live {
        page["has_more"] = json!(!page["next"].is_null());
        page["next"] = Value::Null;
    }
    page
}

type Etag = reqwest::header::HeaderValue;

enum Checked {
    Update(Option<Snapshot>, Option<Etag>),
    UnusableLink,
}

fn prepare(
    api_url: &str,
    repo: &str,
    answer: &Answer,
    previous: Option<&Snapshot>,
) -> Result<Checked> {
    let etag = answer
        .headers
        .get("etag")
        .filter(|tag| tag.len() <= 1024)
        .cloned();
    let (page, etag) = if answer.status == StatusCode::NOT_MODIFIED {
        let Some(previous) =
            previous.filter(|s| s.etag.is_some() && answer.headers.contains_key(LINK))
        else {
            return Ok(Checked::Update(None, etag));
        };
        let endpoint = format!("{}/repos/{repo}/pulls", api_url.trim_end_matches('/'));
        let Ok(next) = conditional_next(&answer.headers, &endpoint) else {
            return Ok(Checked::UnusableLink);
        };
        if next.map(u64::from) == previous.page["next"].as_u64() {
            return Ok(Checked::Update(None, etag));
        }
        let mut page = (*previous.page).clone();
        page["next"] = json!(next);
        (page, etag.or_else(|| previous.etag.clone()))
    } else {
        (pull_reply(repo, 1, answer)?, etag)
    };
    let bytes = page.to_string();
    if bytes.len() > 128 << 10 {
        return Err(SessionError::unavailable(
            "GitHub's projected pull request page exceeds its size limit",
        ));
    }
    Ok(Checked::Update(
        Some(Snapshot {
            page: Arc::new(page),
            digest: Sha256::digest(bytes.as_bytes()).into(),
            etag: None,
            revision: crate::new_id(),
            paging: crate::new_id(),
            fetched_at: chrono::Utc::now(),
            checked_at: Instant::now(),
        }),
        etag,
    ))
}

fn conditional_next(headers: &HeaderMap, endpoint: &str) -> std::result::Result<Option<u32>, ()> {
    // only accept the documented GitHub pagination form here. unlike a full
    // reply, an ambiguous conditional Link cannot establish a continuation.
    let endpoint = reqwest::Url::parse(endpoint).map_err(|_| ())?;
    let mut next = None;
    for header in headers.get_all(LINK) {
        for link in header.to_str().map_err(|_| ())?.split(',') {
            let (target, relation) = link
                .trim()
                .strip_prefix('<')
                .ok_or(())?
                .split_once('>')
                .ok_or(())?;
            let (scheme, after_scheme) = target.split_once("://").ok_or(())?;
            if !matches!(scheme, "http" | "https")
                || after_scheme.starts_with(['/', '?', '#'])
                || target.contains(['<', '"', '\\'])
                || target.bytes().any(|b| b.is_ascii_whitespace())
            {
                return Err(());
            }
            let url = reqwest::Url::parse(target).map_err(|_| ())?;
            // we send numeric tails to this endpoint, never to the Link target.
            if url.origin() != endpoint.origin()
                || url.path() != endpoint.path()
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return Err(());
            }
            match relation.trim() {
                "; rel=\"first\"" | "; rel=\"prev\"" | "; rel=\"last\"" => {}
                "; rel=\"next\"" => {
                    let expected = list_query("open", 1);
                    let mut page = None;
                    for (key, value) in url.query_pairs() {
                        if key == "page" && page.is_none() {
                            page = Some(value.parse::<u32>().map_err(|_| ())?);
                        } else if key == "page"
                            || !expected.iter().any(|(k, v)| *k == key && *v == value)
                        {
                            // the tail request can reproduce only the same list query.
                            return Err(());
                        }
                    }
                    let page = page.filter(|page| *page > 1).ok_or(())?;
                    if next.replace(page).is_some() {
                        return Err(());
                    }
                }
                _ => return Err(()),
            }
        }
    }
    Ok(next)
}

fn publish(slot: &mut Slot, page: &mut Option<Snapshot>, etag: Option<Etag>) {
    let unchanged = page.as_ref().is_none_or(|page| {
        slot.snapshot
            .as_ref()
            .is_some_and(|old| old.digest == page.digest)
    });
    if !unchanged {
        // drop the displaced page after releasing the shared cache lock.
        std::mem::swap(&mut slot.snapshot, page);
    } else if page.is_none() && slot.snapshot.as_ref().is_none_or(|s| s.etag.is_none()) {
        slot.fail(SessionError::unavailable(
            "GitHub returned 304 without a saved pull request page",
        ));
        return;
    }
    let snapshot = slot
        .snapshot
        .as_mut()
        .expect("checked or installed snapshot");
    if !unchanged || page.is_some() || etag.is_some() {
        snapshot.etag = etag;
    }
    snapshot.fetched_at = chrono::Utc::now();
    snapshot.checked_at = Instant::now();
    slot.failed = None;
    slot.invalidated = false;
}

#[cfg(test)]
#[path = "tests/warm_review.rs"]
mod tests;
