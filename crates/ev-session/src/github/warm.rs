//! The bounded, server-local first page of open pull requests.
use super::{
    Access, Answer, Kind, Service, Settings, check, list_query, read_bounded, summary, text,
};
use crate::{ErrorCode, Result, SessionError};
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
    snapshot: Option<Snapshot>,
    failed: Option<(Instant, SessionError)>,
    flight: Option<watch::Receiver<()>>,
    // a denial on a tail read also fences a page-1 request in flight.
    denial: u64,
}

struct Snapshot {
    page: Value,
    etag: Option<reqwest::header::HeaderValue>,
    revision: String,
    paging: String,
    fetched_at: chrono::DateTime<chrono::Utc>,
    checked_at: Instant,
}

impl Slot {
    fn stale(&self, snapshot: &Snapshot) -> bool {
        self.failed.is_some() || snapshot.checked_at.elapsed() >= FRESH
    }

    fn view(&self, repo: &str, live: bool) -> Result<Value> {
        if let Some(snapshot) = &self.snapshot
            && snapshot.checked_at.elapsed() < LAST_GOOD
        {
            let stale = self.stale(snapshot);
            let live = live && !stale && self.flight.is_none();
            let mut page = snapshot.page.clone();
            page["source"] = json!(if live { "live" } else { "warm" });
            page["stale"] = json!(stale);
            page["checking"] = json!(self.flight.is_some());
            page["revision"] = json!(snapshot.revision);
            page["fetched_at"] = json!(snapshot.fetched_at);
            if live && !page["next"].is_null() {
                page["paging"] = json!(snapshot.paging);
            } else {
                page["next"] = Value::Null;
            }
            return Ok(page);
        }
        if self.flight.is_some() {
            return Ok(
                json!({"repository": repo, "kind": "pull", "state": "open", "page": 1,
                "items": [], "next": null, "source": "loading", "checking": true}),
            );
        }
        Err(self.failed.as_ref().map_or_else(
            || SessionError::unavailable("the open pull request page is not ready"),
            |(_, error)| error.clone(),
        ))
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

    fn observe(&mut self, answer: &Answer) -> bool {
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
            self.blocked = Some(self.blocked.map_or(until, |old| old.max(until)));
        }
        limited
    }
}

impl Service {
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
            let wait = refresh
                || slot
                    .snapshot
                    .as_ref()
                    .is_none_or(|s| s.checked_at.elapsed() >= LAST_GOOD);
            (
                wait,
                self.start_page(&mut warm, settings, &scope, &repo, refresh),
            )
        };
        let mut live = false;
        if wait && let Some(mut flight) = flight {
            let completed = tokio::time::timeout(WAIT, flight.changed()).await.is_ok();
            self.confirm_scope(&repo, &scope).await?;
            live = refresh && completed;
        }
        let warm = crate::lock(&self.warm);
        warm.slots
            .get(&repo)
            .filter(|_| warm.scope.as_ref() == Some(&scope))
            .ok_or_else(scope_changed)?
            .view(&repo, live)
    }

    async fn warm_settings(&self, repo: &str) -> Result<(Settings, Scope)> {
        let settings = self.settings()?;
        if settings.warm_pull_requests_per_hour == 0 {
            return Err(SessionError::unavailable(
                "warm GitHub pull requests are disabled",
            ));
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
    ) -> Option<watch::Receiver<()>> {
        let slot = warm.slots.entry(repo.into()).or_default();
        if let Some(flight) = &slot.flight {
            return Some(flight.clone());
        }
        if slot
            .failed
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed() < RETRY)
            || (!force && slot.snapshot.as_ref().is_some_and(|s| !slot.stale(s)))
        {
            return None;
        }
        let Ok(permit) = Arc::clone(&self.warm_reads).try_acquire_owned() else {
            return None;
        };
        let rate_key = rate_key(&settings, scope);
        if let Err(error) = warm
            .rate(&rate_key)
            .admit(settings.warm_pull_requests_per_hour)
        {
            warm.slots.get_mut(repo)?.fail(error);
            return None;
        }
        let slot = warm.slots.get_mut(repo)?;
        let etag = slot.snapshot.as_ref().and_then(|s| s.etag.clone());
        let denial = slot.denial;
        let (done, flight) = watch::channel(());
        slot.flight = Some(flight.clone());
        let (service, scope, repo) = (Arc::clone(self), *scope, repo.to_owned());
        let started = flight.clone();
        tokio::spawn(async move {
            let response = service.pull_page(&settings, &repo, 1, etag).await;
            let current = service.confirm_scope(&repo, &scope).await;
            let mut warm = crate::lock(&service.warm);
            drop(permit);
            let answer = response.and_then(|answer| checked_rate(warm.rate(&rate_key), answer));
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
                } else if slot.denial == denial
                    && let Err(error) = publish(slot, &repo, answer)
                {
                    slot.fail(error);
                }
            }
            drop(done);
        });
        Some(flight)
    }

    async fn warm_tail(
        &self,
        settings: Settings,
        scope: &Scope,
        repo: &str,
        page: u32,
        paging: &str,
    ) -> Result<Value> {
        let permit = self.warm_reads.try_acquire().map_err(|_| {
            SessionError::unavailable("GitHub pull request reads are busy; try again later")
        })?;
        let rate_key = rate_key(&settings, scope);
        {
            let mut warm = crate::lock(&self.warm);
            live_prefix(&warm, scope, repo, paging)?;
            warm.rate(&rate_key)
                .admit(settings.warm_pull_requests_per_hour)?;
        }
        let response = self.pull_page(&settings, repo, page, None).await;
        let current = self.confirm_scope(repo, scope).await;
        let mut warm = crate::lock(&self.warm);
        drop(permit);
        let answer = response
            .and_then(|answer| checked_rate(warm.rate(&rate_key), answer))
            .and_then(|a| check(a, "pull requests"));
        current?;
        if warm.scope.as_ref() != Some(scope) {
            return Err(scope_changed());
        }
        let answer = match answer {
            Ok(answer) => answer,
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
        let prefix = live_prefix(&warm, scope, repo, paging)?;
        let mut reply = pull_reply(repo, page, &answer)?;
        reply["revision"] = json!(prefix.revision);
        reply["paging"] = json!(paging);
        Ok(reply)
    }

    async fn pull_page(
        &self,
        settings: &Settings,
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
        Ok(Answer {
            status,
            headers,
            body,
        })
    }

    /// One slow pass over configured repositories, even when no client is browsing.
    pub async fn warm_pull_pass(self: &Arc<Self>) {
        let Ok(settings) = self.settings() else {
            return;
        };
        if settings.warm_pull_requests_per_hour == 0 {
            return;
        }
        let Ok(settings) = self.credentialed(settings).await else {
            return;
        };
        let scope = scope(&settings);
        let rate_key = rate_key(&settings, &scope);
        for repo in settings.repositories.iter().take(REPOSITORIES) {
            let repo = repo.to_ascii_lowercase();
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

fn checked_rate(rate: &mut Rate, mut answer: Answer) -> Result<Answer> {
    if rate.observe(&answer) {
        Err(SessionError::unavailable(
            "GitHub is rate limiting pull request reads; try again later",
        ))
    } else {
        // do not let a spent budget hide a definitive access denial.
        answer.headers.remove("x-ratelimit-remaining");
        Ok(answer)
    }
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

fn publish(slot: &mut Slot, repo: &str, answer: Result<Answer>) -> Result<()> {
    let answer = answer?;
    let etag = answer
        .headers
        .get("etag")
        .filter(|tag| tag.len() <= 1024)
        .cloned();
    if answer.status == StatusCode::NOT_MODIFIED {
        let snapshot = slot
            .snapshot
            .as_mut()
            .filter(|s| s.etag.is_some())
            .ok_or_else(|| {
                SessionError::unavailable("GitHub returned 304 without a saved pull request page")
            })?;
        snapshot.etag = etag.or_else(|| snapshot.etag.take());
    } else {
        let page = pull_reply(repo, 1, &check(answer, "pull requests")?)?;
        if page.to_string().len() > 128 << 10 {
            return Err(SessionError::unavailable(
                "GitHub's projected pull request page exceeds its size limit",
            ));
        }
        if let Some(snapshot) = &mut slot.snapshot
            && snapshot.page == page
        {
            snapshot.etag = etag;
        } else {
            slot.snapshot = Some(Snapshot {
                page,
                etag,
                revision: crate::new_id(),
                paging: crate::new_id(),
                fetched_at: chrono::Utc::now(),
                checked_at: Instant::now(),
            });
        }
    }
    if let Some(snapshot) = &mut slot.snapshot {
        snapshot.fetched_at = chrono::Utc::now();
        snapshot.checked_at = Instant::now();
    }
    slot.failed = None;
    Ok(())
}
