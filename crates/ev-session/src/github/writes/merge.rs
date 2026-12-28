//! Merging a pull request.
//!
//! A merge cannot be taken back, so it names the head and the base branch
//! the person was looking at. The server checks both just before sending,
//! but GitHub only pins the head. We read the base again after the merge.
//! One that cannot be sent soon is not sent.
use super::{Access, Outcome, Record, Service, Transport, positive_number, text};
use crate::{Result, SessionError};
use reqwest::Method;
use serde_json::{Value, json};

/// How long a merge may wait to be sent.
const LATE: chrono::TimeDelta = chrono::TimeDelta::minutes(2);

/// Whether a merge asked for at `created` is too old to send by a server
/// that started at `started`: the person has moved on.
pub(super) fn late(
    created: chrono::DateTime<chrono::Utc>,
    started: chrono::DateTime<chrono::Utc>,
) -> bool {
    created < started || chrono::Utc::now() - created > LATE
}

/// GitHub's names for the ways to merge, most common first.
pub(in crate::github) const METHODS: [&str; 3] = ["squash", "merge", "rebase"];

/// The ways this repository merges. GitHub leaves the settings out for an
/// account that cannot push, which then has none.
pub(in crate::github) fn allowed(repository: &Value) -> Vec<&'static str> {
    [
        ("allow_squash_merge", METHODS[0]),
        ("allow_merge_commit", METHODS[1]),
        ("allow_rebase_merge", METHODS[2]),
    ]
    .into_iter()
    .filter(|(setting, _)| repository[*setting] == true)
    .map(|(_, method)| method)
    .collect()
}

fn receipt(record: &Record, sha: &Value) -> Value {
    json!({
        "number": record.request.number,
        "merged": true,
        "sha": sha,
        "merge_method": record.request.merge_method,
        "base": null,
        "warning": "Merge succeeded, but the target branch is unverified",
    })
}

impl Service {
    async fn merge_pull(&self, access: &Access, record: &Record) -> Result<Value> {
        let number = record.request.number.unwrap_or_default();
        let path = format!("/pulls/{number}");
        let pull = self.get(access, &path, &[], "the pull request").await?.body;
        if positive_number(&pull) != Some(number)
            || !text(&pull["base"]["repo"], "full_name").eq_ignore_ascii_case(&record.repository)
        {
            return Err(SessionError::unavailable(
                "could not verify the GitHub pull request; nothing was sent",
            ));
        }
        Ok(pull)
    }

    /// Whether the pull request is still the one the person saw.
    pub(super) async fn prepare_merge(&self, access: &Access, record: &mut Record) -> Result<()> {
        let pull = self.merge_pull(access, record).await?;
        let head = text(&pull["head"], "sha");
        let base = text(&pull["base"], "ref");
        let why = if pull["merged"] == true {
            "is already merged".to_owned()
        } else if text(&pull, "state") != "open" {
            "is closed".to_owned()
        } else if pull["draft"] == true
            && (!record.turn_bound || record.request.pull_node_id.is_some())
        {
            "is a draft".to_owned()
        } else if Some(head) != record.request.commit_id.as_deref() {
            format!(
                "has new commits: head_sha was {}; current head is {head}",
                record.request.commit_id.as_deref().unwrap_or_default()
            )
        } else if Some(base) != record.request.base.as_deref() {
            // GitHub moves it to another branch when its base is deleted
            format!("now merges into {base}")
        } else if pull["mergeable"] == false {
            "has conflicts with its base branch".to_owned()
        } else {
            if pull["draft"] == true {
                let target = self.ready_target(access, &mut record.request).await?;
                if target["state"] != "OPEN"
                    || (target["isDraft"] == true && target["viewerCanUpdate"] != true)
                {
                    return Err(SessionError::conflict(
                        "cannot mark the pull request ready; nothing was sent",
                    ));
                }
                if target["isDraft"] == false {
                    record.request.pull_node_id = None;
                }
            }
            return Ok(());
        };
        record.current = json!({"head_sha": head, "base": base});
        Err(SessionError::conflict(format!(
            "the pull request {why}; nothing was sent"
        )))
    }

    pub(super) async fn check_merge_checks(&self, access: &Access, record: &Record) -> Result<()> {
        if record.request.checks.as_deref() != Some("passed") {
            return Ok(());
        }
        let head = record.request.commit_id.as_deref().unwrap_or_default();
        let number = record.request.number.unwrap_or_default();
        let checks = self
            .checks_for_head(access, number, head, false, false)
            .await?;
        let summary = text(&checks, "summary");
        if summary == "passed" {
            return Ok(());
        }
        let mut issues = ["check_runs", "statuses"]
            .into_iter()
            .flat_map(|key| checks[key].as_array().into_iter().flatten())
            .filter(|row| !matches!(text(row, "outcome"), "passed" | "neutral" | "skipped"))
            .take(5)
            .map(|row| {
                format!(
                    "{}: {}",
                    ev_tools::cap_at(text(row, "name"), 80),
                    text(row, "outcome")
                )
            })
            .collect::<Vec<_>>();
        issues.extend(
            checks["missing"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|row| {
                    format!(
                        "{} could not be read: {}",
                        text(row, "source"),
                        ev_tools::cap_at(text(row, "error"), 512)
                    )
                }),
        );
        let problem = if summary == "empty" {
            "there are no checks".into()
        } else if issues.is_empty() {
            format!("got {summary}")
        } else {
            format!("got {summary} ({})", issues.join("; "))
        };
        Err(SessionError::conflict(format!(
            "checks=passed requires complete passing checks for commit_id={head}; {problem}. Nothing was sent. Read get_checks with repository={:?}, number={number}. When passed, use a new operation_id",
            record.repository
        )))
    }

    pub(super) async fn dispatch_merge(&self, access: &Access, record: &Record) -> Outcome {
        let request = &record.request;
        let made_ready = request.pull_node_id.is_some();
        if made_ready {
            match self.dispatch_ready(access, request).await {
                Outcome::Applied(_) => self.fence_ready_pull_list(&record.repository),
                other => return other,
            }
            match self.merge_pull(access, record).await {
                Ok(pull)
                    if pull["draft"] == false
                        && pull["state"] == "open"
                        && pull["head"]["sha"].as_str() == request.commit_id.as_deref()
                        && pull["base"]["ref"].as_str() == request.base.as_deref() => {}
                _ => {
                    return Outcome::Rejected(SessionError::conflict(
                        "The PR was marked ready, but its merge target could not be reverified; no merge was sent",
                    ));
                }
            }
        }
        let path = format!("/pulls/{}/merge", request.number.unwrap_or_default());
        let body = json!({"sha": request.commit_id, "merge_method": request.merge_method});
        let answer = self
            .request(
                &access.settings,
                Method::PUT,
                &access.repo_path(&path),
                &[],
                Some(&body),
            )
            .await;
        match answer {
            Err(Transport::NotSent) if made_ready => Outcome::Rejected(SessionError::unavailable(
                "The PR was marked ready, but no merge was sent",
            )),
            Err(Transport::NotSent) => Outcome::not_sent(),
            Err(Transport::Lost(message)) => Outcome::Unknown(format!(
                "the reply from GitHub was lost ({message}); the merge may have happened"
            )),
            Ok(answer) if answer.status.as_u16() == 200 && answer.body["merged"] == true => {
                let mut result = receipt(record, &answer.body["sha"]);
                if record.turn_bound {
                    result["state"] = json!("closed");
                    result["draft"] = json!(false);
                    result["head_sha"] = json!(request.commit_id);
                }
                Outcome::Applied(result)
            }
            Ok(answer)
                if super::definitive(&answer)
                    || matches!(answer.status.as_u16(), 405 | 409 | 422) =>
            {
                let error = super::refusal(&answer, "the merge");
                Outcome::Rejected(SessionError::new(
                    error.code,
                    format!(
                        "{} {}GitHub rejected the request; no merge was applied. Read get_pull_request with repository={:?}, number={}; check head_sha, item.base.ref, and merge_methods before making a new request",
                        error.message,
                        if made_ready {
                            "The PR was marked ready. "
                        } else {
                            ""
                        },
                        record.repository,
                        request.number.unwrap_or_default()
                    ),
                ))
            }
            Ok(answer) => Outcome::Unknown(format!(
                "GitHub answered {}; the merge may have happened",
                answer.status.as_u16()
            )),
        }
    }

    /// Enrich the saved receipt without making a confirmed merge fail.
    pub(super) async fn verify_merged_base(&self, access: &Access, record: &mut Record) {
        let Ok(pull) = self.merge_pull(access, record).await else {
            return;
        };
        let base = text(&pull["base"], "ref");
        if pull["merged"] != true || base.is_empty() {
            return;
        }
        let mut verified = record.clone();
        verified.receipt["base"] = json!(base);
        let requested = record.request.base.as_deref().unwrap_or_default();
        if base == requested {
            if let Some(receipt) = verified.receipt.as_object_mut() {
                receipt.remove("warning");
            }
        } else {
            verified.receipt["warning"] = json!(format!(
                "Merged into {base}, not the requested branch {requested}"
            ));
        }
        if self.save(&verified).await.is_ok() {
            *record = verified;
        }
    }

    /// Evidence of a merge whose reply was lost: the same head and base,
    /// merged by the account that asked. GitHub does not report the method
    /// here, so describe it as requested rather than observed.
    pub(super) async fn find_merge(&self, access: &Access, record: &Record) -> Option<Value> {
        let pull = self.merge_pull(access, record).await.ok()?;
        (pull["merged"] == true
            && Some(text(&pull["head"], "sha")) == record.request.commit_id.as_deref()
            && Some(text(&pull["base"], "ref")) == record.request.base.as_deref()
            && text(&pull["merged_by"], "login").eq_ignore_ascii_case(&record.login))
        .then(|| {
            json!({"number":record.request.number,"merged":true,
            "sha":pull["merge_commit_sha"],"base":pull["base"]["ref"],"requested_merge_method":record.request.merge_method})
        })
    }
}
