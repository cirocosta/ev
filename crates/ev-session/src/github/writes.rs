//! Writes to GitHub that survive lost replies and restarts without being
//! sent twice.
//!
//! A client chooses the operation id and keeps it with its draft. The
//! server records the operation, its payload's fingerprint and the
//! credential that submitted it before anything is sent:
//!
//! ```text
//! queued --claim--> claimed --GitHub answers--> applied | rejected
//!                      |--reply lost, or crash--> unknown --marker found--> applied
//! ```
//!
//! The claim is recorded before the one request to GitHub, and only the
//! holder of the operation's lock moves it on. A `claimed` record found by
//! the next holder means its dispatcher died, so the outcome is unknown.
//! Nothing leaves `unknown` except positive evidence: the marker that every
//! created comment, issue or pull request carries, by the same account.
//! An absent marker proves nothing (GitHub's lists lag), so an unknown
//! write is never sent again; the person decides, with a new operation.
use super::{Access, Answer, Service, Transport, marker, refusal, text};
use crate::{ErrorCode, Result, SessionError, now, valid_id};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

/// The longest title and body the server sends.
const MAX_TITLE: usize = 256;
const MAX_BODY: usize = 60_000;
/// Pages read when looking for an operation's marker.
const RECONCILE_PAGES: u32 = 10;
/// A queued write older than this at startup is rejected, not sent.
const STALE_QUEUE: chrono::TimeDelta = chrono::TimeDelta::hours(1);

/// A write a client asks for. Fields not used by its kind must be absent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OperationRequest {
    pub id: String,
    /// `issue.create`, `issue.update`, `pull.create`, `pull.update`,
    /// `comment.create`, `comment.update`, `review_comment.create` or
    /// `review_comment.reply`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// `open` or `closed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<bool>,
    /// For an edit, the values it was made from. A remote value that
    /// differs is a conflict. GitHub has no compare-and-swap for these
    /// edits: the check runs just before the request, not with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<Expect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// `LEFT` or `RIGHT` in the diff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<String>,
    /// A source line on that side, not a diff position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Recorded, not sent.
    Queued,
    /// About to be sent, or being sent, by the lock's holder.
    Claimed,
    /// GitHub confirmed it, or its marker was found.
    Applied,
    /// GitHub refused it, or the server did not send it.
    Rejected,
    /// It may have been applied; not sent again.
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Record {
    repository: String,
    request: OperationRequest,
    fingerprint: String,
    /// The account that submitted it, and the digest of the API address
    /// and token it was submitted under: the write is sent, and looked
    /// for, only under the same.
    login: String,
    credential: String,
    client: String,
    phase: Phase,
    created: String,
    #[serde(default)]
    claimed: String,
    #[serde(default)]
    finished: String,
    #[serde(default)]
    receipt: Value,
    #[serde(default)]
    error: Value,
    /// The remote values that conflicted with an edit's expectation.
    #[serde(default)]
    current: Value,
    /// Applied by finding its marker after the reply was lost.
    #[serde(default)]
    reconciled: bool,
}

enum Outcome {
    Applied(Value),
    Rejected(SessionError),
    Unknown(String),
}

impl Service {
    /// Submit a write, or observe one submitted before under the same id.
    /// The answer is the operation's status; an id reused for another
    /// write is a conflict.
    pub async fn submit(
        &self,
        owner: &str,
        name: &str,
        client: &str,
        request: OperationRequest,
    ) -> Result<Value> {
        validate(&request)?;
        let repository = format!("{owner}/{name}");
        let fingerprint = fingerprint(&repository, &request)?;
        let claim = self.claim(&request.id);
        let _held = claim.lock().await;
        let record = if let Some(record) = self.load(&request.id)? {
            let record = self.retained(record).await?;
            if record.fingerprint != fingerprint {
                return Err(SessionError::conflict(
                    "operation id belongs to a different write",
                ));
            }
            record
        } else {
            let access = self.access(owner, name).await?;
            let record = Record {
                repository: access.repository(),
                request,
                fingerprint,
                login: access.login.clone(),
                credential: access.credential.clone(),
                client: client.into(),
                phase: Phase::Queued,
                created: now(),
                claimed: String::new(),
                finished: String::new(),
                receipt: Value::Null,
                error: Value::Null,
                current: Value::Null,
                reconciled: false,
            };
            self.save(&record).await?;
            record
        };
        let record = self.drive(record).await?;
        Ok(status(&record))
    }

    /// The status of an operation. An unknown outcome is looked for again.
    pub async fn operation(&self, id: &str) -> Result<Value> {
        if !valid_id(id) {
            return Err(SessionError::invalid(
                "operation ids are 32 lowercase hex characters",
            ));
        }
        let claim = self.claim(id);
        let _held = claim.lock().await;
        let record = self
            .load(id)?
            .ok_or_else(|| SessionError::new(ErrorCode::NotFound, "no such operation"))?;
        let record = self.retained(record).await?;
        let record = self.drive(record).await?;
        Ok(status(&record))
    }

    /// A record a client asks about, if the configuration still lets it
    /// see the record: its repository listed, under the credential that
    /// submitted it. A receipt or a conflict's `current` holds the
    /// repository's text, and a removed repository is denied at once.
    async fn retained(&self, record: Record) -> Result<Record> {
        let error = match self.authorized(&record).await {
            Ok(()) => return Ok(record),
            Err(error) if error.code == ErrorCode::Forbidden => error,
            Err(error) => return Err(retryable(error)),
        };
        match record.phase {
            // nothing was sent: the refusal is true and stays so.
            Phase::Queued => {
                let error =
                    SessionError::new(error.code, format!("{}; nothing was sent", error.message));
                self.reject(record, &error).await?;
                Err(error)
            }
            Phase::Rejected => Err(error),
            // it may have been applied, so the denial must not read as a
            // refusal, which a client takes for "nothing was sent".
            Phase::Claimed | Phase::Unknown | Phase::Applied => {
                if record.phase == Phase::Claimed {
                    self.interrupted(record).await?;
                }
                Err(SessionError::unavailable(format!(
                    "{}; the write may have been applied, and its status is withheld",
                    error.message
                )))
            }
        }
    }

    /// A claim found by the lock's holder: its dispatcher is gone, and the
    /// write may have been sent.
    async fn interrupted(&self, mut record: Record) -> Result<Record> {
        record.phase = Phase::Unknown;
        record.error =
            json!({"code": "unknown", "message": "the server stopped while sending this write"});
        self.save(&record).await?;
        Ok(record)
    }

    async fn authorized(&self, record: &Record) -> Result<()> {
        let settings = self.settings()?;
        let listed = settings
            .repositories
            .iter()
            .any(|repository| repository.eq_ignore_ascii_case(&record.repository));
        if !listed {
            return Err(SessionError::new(
                ErrorCode::Forbidden,
                format!(
                    "{} is not a repository this server is configured for",
                    record.repository
                ),
            ));
        }
        let settings = self.credentialed(settings).await?;
        if super::credential(&settings) != record.credential {
            return Err(SessionError::new(
                ErrorCode::Forbidden,
                "the server's GitHub credential or API address changed after this write was submitted",
            ));
        }
        Ok(())
    }

    /// Moves every unfinished operation on once: after a restart, queued
    /// writes are sent and interrupted ones are looked for. Returns how
    /// many were unfinished.
    pub async fn recover(&self) -> usize {
        let Ok(entries) = std::fs::read_dir(self.operations()) else {
            return 0;
        };
        let ids: Vec<String> = entries
            .filter_map(|entry| {
                let name = entry.ok()?.file_name();
                name.to_str()?.strip_suffix(".json").map(str::to_owned)
            })
            .filter(|id| valid_id(id))
            .collect();
        let mut unfinished = 0;
        for id in ids {
            let claim = self.claim(&id);
            let _held = claim.lock().await;
            let Ok(Some(record)) = self.load(&id) else {
                continue;
            };
            if matches!(record.phase, Phase::Applied | Phase::Rejected) {
                continue;
            }
            unfinished += 1;
            // a write queued long before this start is not sent unasked.
            let stale = chrono::DateTime::parse_from_rfc3339(&record.created)
                .is_ok_and(|created| chrono::Utc::now() - created.to_utc() > STALE_QUEUE);
            if record.phase == Phase::Queued && stale {
                let error = SessionError::unavailable(
                    "the server restarted long after this write was submitted; nothing was sent",
                );
                let _ = self.reject(record, &error).await;
                continue;
            }
            let _ = self.drive(record).await;
        }
        unfinished
    }

    fn claim(&self, id: &str) -> std::sync::Arc<tokio::sync::Mutex<()>> {
        crate::lock(&self.claims)
            .entry(id.into())
            .or_default()
            .clone()
    }

    /// Moves a record as far as it can go now. The caller holds its lock.
    async fn drive(&self, mut record: Record) -> Result<Record> {
        loop {
            match record.phase {
                Phase::Applied | Phase::Rejected => return Ok(record),
                Phase::Claimed => record = self.interrupted(record).await?,
                Phase::Unknown => {
                    if let Some(receipt) = self.reconcile(&record).await {
                        record.phase = Phase::Applied;
                        record.receipt = receipt;
                        record.reconciled = true;
                        record.error = Value::Null;
                        record.finished = now();
                        self.save(&record).await?;
                        self.invalidate_after_write(&record);
                    }
                    return Ok(record);
                }
                Phase::Queued => {
                    let (owner, name) = record.repository.split_once('/').unwrap_or_default();
                    let access = match self.access(owner, name).await {
                        Ok(access) => access,
                        Err(error) if definitive_error(&error) => {
                            return self.reject(record, &error).await;
                        }
                        Err(error) => return Err(retryable(error)),
                    };
                    if access.credential != record.credential {
                        let error = SessionError::new(
                            ErrorCode::Forbidden,
                            "the server's GitHub credential or API address changed after this write was submitted; nothing was sent",
                        );
                        return self.reject(record, &error).await;
                    }
                    let checked = match self.conflict(&access, &record.request).await {
                        Ok(checked) => checked,
                        // GitHub refused the read: nothing was sent, and the
                        // client hears a refusal, so the record says so too.
                        Err(error) if definitive_error(&error) => {
                            return self.reject(record, &error).await;
                        }
                        // still queued: the answer must not read as a refusal.
                        Err(error) => return Err(retryable(error)),
                    };
                    if let Some(current) = checked {
                        record.current = current;
                        let error = SessionError::conflict(
                            "GitHub's copy changed since this edit began; nothing was sent",
                        );
                        return self.reject(record, &error).await;
                    }
                    record.phase = Phase::Claimed;
                    record.claimed = now();
                    // the claim is durable before anything leaves.
                    self.save(&record).await?;
                    match self.dispatch(&access, &record.request).await {
                        Outcome::Applied(receipt) => {
                            record.phase = Phase::Applied;
                            record.receipt = receipt;
                            record.finished = now();
                        }
                        Outcome::Rejected(error) => {
                            record.phase = Phase::Rejected;
                            record.error = failure(&error);
                            record.finished = now();
                        }
                        Outcome::Unknown(message) => {
                            record.phase = Phase::Unknown;
                            record.error = json!({"code": "unknown", "message": message});
                        }
                    }
                    self.save(&record).await?;
                    if record.phase != Phase::Unknown {
                        if record.phase == Phase::Applied {
                            self.invalidate_after_write(&record);
                        }
                        return Ok(record);
                    }
                    // a lost reply is looked for once at once; GitHub may
                    // not list it yet, and a later read looks again.
                }
            }
        }
    }

    fn invalidate_after_write(&self, record: &Record) {
        if matches!(
            record.request.kind.as_str(),
            "pull.create" | "pull.update" | "comment.create"
        ) {
            self.invalidate_pull_list(&record.repository);
        }
    }

    async fn reject(&self, mut record: Record, error: &SessionError) -> Result<Record> {
        record.phase = Phase::Rejected;
        record.error = failure(error);
        record.finished = now();
        self.save(&record).await?;
        Ok(record)
    }

    /// The remote values that contradict an edit's expectation, if any.
    async fn conflict(&self, access: &Access, request: &OperationRequest) -> Result<Option<Value>> {
        let Some(expect) = &request.expect else {
            return Ok(None);
        };
        let path = match (request.kind.as_str(), request.number, request.comment_id) {
            ("issue.update", Some(number), _) => format!("/issues/{number}"),
            ("pull.update", Some(number), _) => format!("/pulls/{number}"),
            ("comment.update", _, Some(id)) => format!("/issues/comments/{id}"),
            _ => return Ok(None),
        };
        let answer = self.get(access, &path, &[], "the item").await?;
        let title = text(&answer.body, "title");
        let body = super::strip_marker(text(&answer.body, "body"));
        let differs = expect.title.as_deref().is_some_and(|t| t != title)
            || expect
                .body
                .as_deref()
                .is_some_and(|b| b.trim_end() != body.trim_end());
        Ok(differs.then(|| json!({"title": title, "body": body})))
    }

    /// The one request of a write. It is never repeated here: a reply that
    /// does not arrive leaves the outcome unknown.
    async fn dispatch(&self, access: &Access, request: &OperationRequest) -> Outcome {
        let (method, path, body) = upstream(request);
        let answer = self
            .request(
                &access.settings,
                method,
                &access.repo_path(&path),
                &[],
                Some(&body),
            )
            .await;
        match answer {
            Err(Transport::NotSent) => Outcome::Rejected(SessionError::unavailable(
                "GitHub was not reachable; nothing was sent",
            )),
            Err(Transport::Lost(message)) => Outcome::Unknown(format!(
                "the reply from GitHub was lost ({message}); the write may have been applied"
            )),
            Ok(answer) if answer.status.is_success() => Outcome::Applied(receipt(&answer.body)),
            Ok(answer) if definitive(&answer) => Outcome::Rejected(refusal(&answer, "the write")),
            Ok(answer) => Outcome::Unknown(format!(
                "GitHub answered {}; the write may have been applied",
                answer.status.as_u16()
            )),
        }
    }

    /// The object an unknown write created, found by its marker and author.
    async fn reconcile(&self, record: &Record) -> Option<Value> {
        let request = &record.request;
        let (owner, name) = record.repository.split_once('/')?;
        let access = self.access(owner, name).await.ok()?;
        // another address may hold another copy, with its own markers.
        if access.credential != record.credential {
            return None;
        }
        let since = chrono::DateTime::parse_from_rfc3339(&record.claimed)
            .ok()
            .map(|at| (at - chrono::Duration::minutes(5)).to_rfc3339())
            .unwrap_or_default();
        let mut query = vec![("since", since)];
        let path = match request.kind.as_str() {
            "comment.create" => format!("/issues/{}/comments", request.number?),
            "review_comment.create" | "review_comment.reply" => {
                format!("/pulls/{}/comments", request.number?)
            }
            "issue.create" => {
                query.extend([("state", "all".into()), ("creator", record.login.clone())]);
                "/issues".into()
            }
            "pull.create" => {
                let head = request.head.as_deref()?;
                let head = if head.contains(':') {
                    head.to_owned()
                } else {
                    format!("{owner}:{head}")
                };
                query = vec![("state", "all".into()), ("head", head)];
                "/pulls".into()
            }
            // an edit leaves no evidence of its own: the same values could
            // have come from anyone.
            _ => return None,
        };
        let wanted = marker(&request.id);
        let (rows, _) = self
            .all_pages(
                &access,
                &path,
                &query,
                "the write's evidence",
                RECONCILE_PAGES,
            )
            .await
            .ok()?;
        rows.iter()
            .find(|row| {
                text(row, "body").contains(&wanted)
                    && text(&row["user"], "login").eq_ignore_ascii_case(&record.login)
            })
            .map(receipt)
    }

    fn operations(&self) -> PathBuf {
        self.state.join("operations")
    }

    fn load(&self, id: &str) -> Result<Option<Record>> {
        let path = self.operations().join(format!("{id}.json"));
        match ev_store::fs::read(&path, 1 << 20) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            Err(ev_store::Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(None)
            }
            Err(error) => Err(SessionError::unavailable(format!(
                "the GitHub operation record is unreadable: {error}"
            ))),
        }
    }

    async fn save(&self, record: &Record) -> Result<()> {
        let directory = self.operations();
        let path = directory.join(format!("{}.json", record.request.id));
        let bytes = serde_json::to_vec(record)?;
        tokio::task::spawn_blocking(move || {
            ev_store::fs::private_dir(&directory)?;
            ev_store::fs::replace(&path, &bytes)
        })
        .await
        .map_err(|_| SessionError::unavailable("the GitHub operation record was not saved"))?
        .map_err(|error| {
            SessionError::unavailable(format!(
                "the GitHub operation record was not saved: {error}"
            ))
        })
    }
}

/// A refusal that will not change on a retry: the write is rejected.
fn definitive_error(error: &SessionError) -> bool {
    matches!(
        error.code,
        ErrorCode::Forbidden | ErrorCode::NotFound | ErrorCode::Invalid
    )
}

/// An error for a write that stays queued: never a refusal, which a client
/// would take for "nothing was recorded".
fn retryable(error: SessionError) -> SessionError {
    if error.code == ErrorCode::Unavailable {
        error
    } else {
        SessionError::unavailable(error.message)
    }
}

/// What a client sees of an operation.
fn status(record: &Record) -> Value {
    json!({
        "id": record.request.id,
        "kind": record.request.kind,
        "repository": record.repository,
        "phase": record.phase,
        "submitted_by": record.login,
        "created": record.created,
        "claimed": record.claimed,
        "finished": record.finished,
        "receipt": record.receipt,
        "error": record.error,
        "current": record.current,
        "reconciled": record.reconciled,
    })
}

fn failure(error: &SessionError) -> Value {
    json!({"code": error.code.as_str(), "message": error.message})
}

/// A refusal GitHub gives before it does anything.
fn definitive(answer: &Answer) -> bool {
    matches!(answer.status.as_u16(), 400..=499)
}

/// What GitHub accepted, kept even if the item is edited again later.
fn receipt(body: &Value) -> Value {
    json!({
        "id": body["id"],
        "number": body["number"],
        "html_url": body["html_url"],
        "title": body["title"],
        "body": super::strip_marker(text(body, "body")),
        "state": body["state"],
        "updated_at": body["updated_at"],
    })
}

fn upstream(request: &OperationRequest) -> (Method, String, Value) {
    let marked = |body: &Option<String>| {
        let body = body.as_deref().unwrap_or_default().trim_end();
        let separator = if body.is_empty() { "" } else { "\n\n" };
        format!("{body}{separator}{}", marker(&request.id))
    };
    let mut fields = serde_json::Map::new();
    let mut put = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            fields.insert(key.into(), value);
        }
    };
    let number = request.number.unwrap_or_default();
    let comment = request.comment_id.unwrap_or_default();
    let (method, path) = match request.kind.as_str() {
        "comment.create" => {
            put("body", Some(json!(marked(&request.body))));
            (Method::POST, format!("/issues/{number}/comments"))
        }
        "comment.update" => {
            put("body", request.body.clone().map(Value::from));
            (Method::PATCH, format!("/issues/comments/{comment}"))
        }
        "review_comment.create" => {
            put("body", Some(json!(marked(&request.body))));
            put("path", request.path.as_deref().map(Value::from));
            put("side", request.side.as_deref().map(Value::from));
            put("line", request.line.map(Value::from));
            put("commit_id", request.commit_id.as_deref().map(Value::from));
            (Method::POST, format!("/pulls/{number}/comments"))
        }
        "review_comment.reply" => {
            put("body", Some(json!(marked(&request.body))));
            (
                Method::POST,
                format!("/pulls/{number}/comments/{comment}/replies"),
            )
        }
        "issue.create" | "pull.create" => {
            put("title", request.title.clone().map(Value::from));
            put("body", Some(json!(marked(&request.body))));
            put("head", request.head.clone().map(Value::from));
            put("base", request.base.clone().map(Value::from));
            put("draft", request.draft.map(Value::from));
            let path = if request.kind == "issue.create" {
                "/issues"
            } else {
                "/pulls"
            };
            (Method::POST, path.into())
        }
        _ => {
            put("title", request.title.clone().map(Value::from));
            put("body", request.body.clone().map(Value::from));
            put("state", request.state.clone().map(Value::from));
            let path = if request.kind == "issue.update" {
                "issues"
            } else {
                "pulls"
            };
            (Method::PATCH, format!("/{path}/{number}"))
        }
    };
    (method, path, Value::Object(fields))
}

fn validate(request: &OperationRequest) -> Result<()> {
    if !valid_id(&request.id) {
        return Err(SessionError::invalid(
            "operation ids are 32 lowercase hex characters",
        ));
    }
    validate_fields(request)?;
    let r = request;
    let updates = r.kind == "issue.update" || r.kind == "pull.update";
    if updates && r.title.is_none() && r.body.is_none() && r.state.is_none() {
        return Err(SessionError::invalid(
            "an update changes the title, body or state",
        ));
    }
    if r.state
        .as_deref()
        .is_some_and(|s| s != "open" && s != "closed")
    {
        return Err(SessionError::invalid("state is open or closed"));
    }
    if r.title
        .as_deref()
        .is_some_and(|t| t.trim().is_empty() || t.chars().count() > MAX_TITLE)
    {
        return Err(SessionError::invalid(format!(
            "a title has 1 to {MAX_TITLE} characters"
        )));
    }
    if r.body
        .as_deref()
        .is_some_and(|b| b.chars().count() > MAX_BODY)
    {
        return Err(SessionError::invalid(format!(
            "a body has at most {MAX_BODY} characters"
        )));
    }
    let branch_ok = |branch: &Option<String>| {
        branch.as_deref().is_none_or(|b| {
            b.len() <= 255 && !b.chars().any(|c| c.is_control() || c.is_whitespace())
        })
    };
    if !branch_ok(&r.head) || !branch_ok(&r.base) {
        return Err(SessionError::invalid("head and base are branch names"));
    }
    Ok(())
}

fn validate_fields(r: &OperationRequest) -> Result<()> {
    // the fields each kind takes, and those it needs.
    let (takes, needs): (&[&str], &[&str]) = match r.kind.as_str() {
        "issue.create" => (&["title", "body"], &["title"]),
        "pull.create" => (
            &["title", "body", "head", "base", "draft"],
            &["title", "head", "base"],
        ),
        "issue.update" | "pull.update" => {
            (&["number", "title", "body", "state", "expect"], &["number"])
        }
        "comment.create" => (&["number", "body"], &["number", "body"]),
        "comment.update" => (&["comment_id", "body", "expect"], &["comment_id", "body"]),
        "review_comment.create" => {
            let anchor = &["number", "body", "path", "side", "line", "commit_id"];
            (anchor, anchor)
        }
        "review_comment.reply" => (
            &["number", "comment_id", "body"],
            &["number", "comment_id", "body"],
        ),
        _ => return Err(SessionError::invalid("unknown write kind")),
    };
    let filled = |text: &Option<String>| text.as_deref().is_some_and(|t| !t.trim().is_empty());
    let fields = [
        (
            "number",
            r.number.is_some(),
            r.number.is_some_and(|n| n > 0),
        ),
        (
            "comment_id",
            r.comment_id.is_some(),
            r.comment_id.is_some_and(|n| n > 0),
        ),
        ("title", r.title.is_some(), filled(&r.title)),
        ("body", r.body.is_some(), filled(&r.body)),
        ("state", r.state.is_some(), r.state.is_some()),
        ("head", r.head.is_some(), filled(&r.head)),
        ("base", r.base.is_some(), filled(&r.base)),
        ("draft", r.draft.is_some(), r.draft.is_some()),
        ("expect", r.expect.is_some(), r.expect.is_some()),
        (
            "path",
            r.path.is_some(),
            r.path
                .as_deref()
                .is_some_and(|path| !path.is_empty() && path.len() <= 4096 && !path.contains('\0')),
        ),
        (
            "side",
            r.side.is_some(),
            matches!(r.side.as_deref(), Some("LEFT" | "RIGHT")),
        ),
        ("line", r.line.is_some(), r.line.is_some_and(|n| n > 0)),
        (
            "commit_id",
            r.commit_id.is_some(),
            r.commit_id
                .as_deref()
                .is_some_and(|sha| sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit())),
        ),
    ];
    if let Some((field, ..)) = fields
        .iter()
        .find(|(field, present, _)| *present && !takes.contains(field))
    {
        return Err(SessionError::invalid(format!(
            "{} does not take {field}",
            r.kind
        )));
    }
    if let Some((field, ..)) = fields
        .iter()
        .find(|(field, _, valid)| needs.contains(field) && !*valid)
    {
        return Err(SessionError::invalid(format!("{} needs {field}", r.kind)));
    }
    Ok(())
}

/// The digest of what a write asks for, to tell a retry from a reuse.
fn fingerprint(repository: &str, request: &OperationRequest) -> Result<String> {
    let bytes = serde_json::to_vec(&(repository.to_ascii_lowercase(), request))?;
    Ok(super::hex(&Sha256::digest(&bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comment(id: &str) -> OperationRequest {
        OperationRequest {
            id: id.into(),
            kind: "comment.create".into(),
            number: Some(7),
            body: Some("hello".into()),
            ..OperationRequest::default()
        }
    }

    #[test]
    fn kinds_take_only_their_fields() {
        let id = "a".repeat(32);
        assert!(validate(&comment(&id)).is_ok());
        let mut extra = comment(&id);
        extra.head = Some("main".into());
        assert!(validate(&extra).is_err());
        let mut empty = comment(&id);
        empty.body = Some("  ".into());
        assert!(validate(&empty).is_err());
        let update = OperationRequest {
            id: id.clone(),
            kind: "issue.update".into(),
            number: Some(3),
            ..OperationRequest::default()
        };
        assert!(validate(&update).is_err(), "an update changes something");
        let close = OperationRequest {
            state: Some("closed".into()),
            ..update
        };
        assert!(validate(&close).is_ok());
        assert!(validate(&comment("short")).is_err());
    }

    #[test]
    fn a_created_body_carries_its_marker() {
        let id = "b".repeat(32);
        let (method, path, body) = upstream(&comment(&id));
        assert_eq!(
            (method, path.as_str()),
            (Method::POST, "/issues/7/comments")
        );
        let sent = body["body"].as_str().unwrap();
        assert!(sent.starts_with("hello\n\n"));
        assert!(sent.ends_with(&marker(&id)));
        assert_eq!(super::super::strip_marker(sent), "hello");
    }

    #[test]
    fn the_fingerprint_tells_a_retry_from_a_reuse() {
        let id = "c".repeat(32);
        let first = fingerprint("o/r", &comment(&id)).unwrap();
        // new optional fields must not change fingerprints already on disk.
        assert_eq!(
            first,
            "07a8bb702265d5907b73261e82c5f85342b5e449516533adaf4688a3afefb8bc"
        );
        assert_eq!(first, fingerprint("O/R", &comment(&id)).unwrap());
        let mut other = comment(&id);
        other.body = Some("bye".into());
        assert_ne!(first, fingerprint("o/r", &other).unwrap());
    }
}
