//! Checks of a pull request's head: check runs and commit statuses, each
//! with its source and how much of it was read, and the Actions jobs
//! behind check runs, with their attempts.
use super::{Access, Service, text};
use crate::{ErrorCode, Result, SessionError};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Instant;

/// Pages read from each source of checks.
const CHECK_PAGES: u32 = 10;
const CHECK_PAGE_LIMIT: &str = "check_page_limit";
/// Pages of one workflow run's jobs, across its attempts.
const JOB_PAGES: u32 = 5;

impl Service {
    /// The checks of a pull request's head commit. A source that could not
    /// be read whole is `partial` and named in `missing`; the summary is
    /// `passed` only when both sources were read whole.
    pub async fn checks(&self, owner: &str, name: &str, number: u64) -> Result<Value> {
        let access = self.access(owner, name).await?;
        let pull = self
            .get(
                &access,
                &format!("/pulls/{number}"),
                &[],
                "the pull request",
            )
            .await?;
        let head = text(&pull.body["head"], "sha").to_owned();
        if !ev_protocol::is_lower_hex(&head, 40) {
            return Err(SessionError::unavailable(
                "GitHub returned a pull request without a head commit",
            ));
        }
        self.checks_for_head(&access, number, &head, true, None)
            .await
    }

    pub(super) async fn checks_for_head(
        &self,
        access: &Access,
        number: u64,
        head: &str,
        include_attempts: bool,
        retry_until: Option<Instant>,
    ) -> Result<Value> {
        let (runs, statuses) =
            tokio::join!(self.check_runs(access, head), self.statuses(access, head));
        // a wait that can still poll retries an outage; one that is over reports it.
        if retry_until.is_some_and(|until| Instant::now() < until) {
            for (_, error) in [runs.as_ref().err(), statuses.as_ref().err()]
                .into_iter()
                .flatten()
            {
                if error.code == ErrorCode::Unavailable && error.reason != Some(CHECK_PAGE_LIMIT) {
                    return Err(error.clone());
                }
            }
        }
        let mut missing = Vec::new();
        let (mut runs, runs_complete) = runs.unwrap_or_else(|(rows, error)| {
            missing.push(json!({"source": "check_runs", "error": error.message}));
            (rows, false)
        });
        let (statuses, statuses_complete) = statuses.unwrap_or_else(|(rows, error)| {
            missing.push(json!({"source": "statuses", "error": error.message}));
            (rows, false)
        });
        if include_attempts {
            self.attach_attempts(access, &mut runs).await;
        }
        let summary = summarize(&runs, &statuses, runs_complete && statuses_complete);
        Ok(json!({
            "repository": access.repository(),
            "number": number,
            "head_sha": head,
            // check runs of pull request workflows are reported on the head,
            // though they ran on GitHub's test merge of it.
            "evaluated_sha": head,
            "source": "head",
            "coverage": {
                "check_runs": if runs_complete { "complete" } else { "partial" },
                "statuses": if statuses_complete { "complete" } else { "partial" },
            },
            "missing": missing,
            "summary": summary,
            "check_runs": runs,
            "statuses": statuses,
        }))
    }

    async fn check_runs(
        &self,
        access: &Access,
        sha: &str,
    ) -> std::result::Result<(Vec<Value>, bool), (Vec<Value>, SessionError)> {
        let mut rows = Vec::new();
        let mut page = 1;
        for _ in 0..CHECK_PAGES {
            let query = [
                ("per_page", "100".to_owned()),
                ("page", page.to_string()),
                ("filter", "latest".into()),
            ];
            let answer = match self
                .get(
                    access,
                    &format!("/commits/{sha}/check-runs"),
                    &query,
                    "check runs",
                )
                .await
            {
                Ok(answer) => answer,
                Err(error) => return Err((rows, error)),
            };
            let Some(list) = answer.body["check_runs"].as_array() else {
                return Err((
                    rows,
                    SessionError::unavailable("GitHub returned unreadable check runs"),
                ));
            };
            rows.extend(list.iter().map(check_run));
            match answer.next_page() {
                Some(next) if next > page => page = next,
                _ => return Ok((rows, true)),
            }
        }
        Err((
            rows,
            SessionError {
                reason: Some(CHECK_PAGE_LIMIT),
                ..SessionError::unavailable("too many check runs to read")
            },
        ))
    }

    async fn statuses(
        &self,
        access: &Access,
        sha: &str,
    ) -> std::result::Result<(Vec<Value>, bool), (Vec<Value>, SessionError)> {
        let mut rows = Vec::new();
        let mut page = 1;
        for _ in 0..CHECK_PAGES {
            let query = [("per_page", "100".to_owned()), ("page", page.to_string())];
            let answer = match self
                .get(
                    access,
                    &format!("/commits/{sha}/status"),
                    &query,
                    "commit statuses",
                )
                .await
            {
                Ok(answer) => answer,
                Err(error) => return Err((rows, error)),
            };
            let Some(list) = answer.body["statuses"].as_array() else {
                return Err((
                    rows,
                    SessionError::unavailable("GitHub returned unreadable statuses"),
                ));
            };
            rows.extend(list.iter().map(|status| {
                json!({
                    "kind": "status",
                    "id": status["id"],
                    "name": text(status, "context"),
                    "provider": "status",
                    "state": text(status, "state"),
                    "outcome": match text(status, "state") {
                        "success" => "passed",
                        "failure" | "error" => "failed",
                        "pending" => "pending",
                        _ => "unknown",
                    },
                    "description": status["description"],
                    "details_url": status["target_url"],
                    "created_at": status["created_at"],
                    "updated_at": status["updated_at"],
                })
            }));
            match answer.next_page() {
                Some(next) if next > page => page = next,
                _ => return Ok((rows, true)),
            }
        }
        Err((
            rows,
            SessionError {
                reason: Some(CHECK_PAGE_LIMIT),
                ..SessionError::unavailable("too many statuses to read")
            },
        ))
    }

    /// Each Actions check run's run, attempt and the attempts of its job.
    /// One read per workflow run; a run that cannot be read keeps its rows
    /// without attempts.
    async fn attach_attempts(&self, access: &Access, runs: &mut [Value]) {
        let ids: std::collections::BTreeSet<u64> = runs
            .iter()
            .filter_map(|run| run["actions"]["run_id"].as_u64())
            .collect();
        for run_id in ids {
            // every attempt's jobs: a rerun matrix can pass a page.
            let mut jobs = Vec::new();
            for page in 1..=JOB_PAGES {
                let Ok(answer) = self
                    .get(
                        access,
                        &format!("/actions/runs/{run_id}/jobs"),
                        &[
                            ("filter", "all".into()),
                            ("per_page", "100".into()),
                            ("page", page.to_string()),
                        ],
                        "workflow jobs",
                    )
                    .await
                else {
                    break;
                };
                jobs.extend(answer.body["jobs"].as_array().cloned().unwrap_or_default());
                if answer.next_page().is_none_or(|next| next <= page) {
                    break;
                }
            }
            // the attempts of a job are the jobs of the same name in the run.
            let mut by_name: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
            for job in &jobs {
                by_name.entry(text(job, "name")).or_default().push(job);
            }
            for run in runs.iter_mut() {
                if run["actions"]["run_id"].as_u64() != Some(run_id) {
                    continue;
                }
                let job_id = run["actions"]["job_id"].as_u64();
                let Some(job) = jobs.iter().find(|job| job["id"].as_u64() == job_id) else {
                    continue;
                };
                run["actions"]["attempt"] = job["run_attempt"].clone();
                let mut attempts: Vec<Value> = by_name
                    .get(text(job, "name"))
                    .into_iter()
                    .flatten()
                    .map(|other| {
                        json!({
                            "attempt": other["run_attempt"],
                            "job_id": other["id"],
                            "status": other["status"],
                            "conclusion": other["conclusion"],
                        })
                    })
                    .collect();
                attempts.sort_by_key(|attempt| attempt["attempt"].as_u64().unwrap_or(0));
                run["actions"]["attempts"] = json!(attempts);
            }
        }
    }

    /// An Actions job: its run, attempt, steps, the failing step, and the
    /// annotations of its check run.
    pub async fn job(&self, owner: &str, name: &str, job_id: u64) -> Result<Value> {
        let access = self.access(owner, name).await?;
        let job = self
            .get(&access, &format!("/actions/jobs/{job_id}"), &[], "the job")
            .await?;
        // an Actions job is the check run of the same id; check before
        // reading that run's annotations as the job's.
        let check_run_url = text(&job.body, "check_run_url");
        let annotations = if check_run_url.ends_with(&format!("/check-runs/{job_id}")) {
            match self
                .get(
                    &access,
                    &format!("/check-runs/{job_id}/annotations"),
                    &[("per_page", "50".into())],
                    "annotations",
                )
                .await
            {
                Ok(answer) => answer
                    .body
                    .as_array()
                    .map(|list| list.iter().map(annotation).collect::<Vec<_>>())
                    .unwrap_or_default(),
                Err(_) => Vec::new(),
            }
        } else {
            Vec::new()
        };
        Ok(json!({
            "repository": access.repository(),
            "job": job_summary(&job.body),
            "annotations": annotations,
        }))
    }

    /// The jobs of one attempt of a workflow run.
    pub async fn attempt_jobs(
        &self,
        owner: &str,
        name: &str,
        run_id: u64,
        attempt: u64,
    ) -> Result<Value> {
        let access = self.access(owner, name).await?;
        let answer = self
            .get(
                &access,
                &format!("/actions/runs/{run_id}/attempts/{attempt}/jobs"),
                &[("per_page", "100".into())],
                "the attempt's jobs",
            )
            .await?;
        let jobs = answer.body["jobs"]
            .as_array()
            .map(|jobs| jobs.iter().map(job_summary).collect::<Vec<_>>())
            .unwrap_or_default();
        Ok(json!({
            "repository": access.repository(),
            "run_id": run_id,
            "attempt": attempt,
            "jobs": jobs,
        }))
    }
}

fn check_run(run: &Value) -> Value {
    let provider = text(&run["app"], "slug");
    let details = text(run, "details_url");
    let actions = (provider == "github-actions")
        .then(|| actions_ids(details, run["id"].as_u64()))
        .flatten();
    json!({
        "kind": "check_run",
        "id": run["id"],
        "name": text(run, "name"),
        "provider": if provider.is_empty() { "unknown" } else { provider },
        "status": text(run, "status"),
        "conclusion": run["conclusion"],
        "outcome": outcome(text(run, "status"), text(run, "conclusion")),
        "details_url": run["details_url"],
        "html_url": run["html_url"],
        "started_at": run["started_at"],
        "completed_at": run["completed_at"],
        "head_sha": run["head_sha"],
        "actions": actions,
    })
}

/// A check run's outcome for display: the conclusions stay distinct.
pub(super) fn outcome(status: &str, conclusion: &str) -> &'static str {
    if status != "completed" {
        return "pending";
    }
    match conclusion {
        "success" => "passed",
        "failure" | "startup_failure" => "failed",
        "timed_out" => "timed_out",
        "cancelled" => "cancelled",
        "action_required" => "action_required",
        "skipped" => "skipped",
        "neutral" => "neutral",
        "stale" => "stale",
        _ => "unknown",
    }
}

/// The workflow run and job of an Actions check run, from its details
/// address: `…/actions/runs/RUN/job/JOB`.
fn actions_ids(details: &str, check_run: Option<u64>) -> Option<Value> {
    let rest = details.split("/actions/runs/").nth(1)?;
    let mut parts = rest.split('/');
    let run_id: u64 = parts.next()?.parse().ok()?;
    let job_id = match (parts.next(), parts.next()) {
        (Some("job"), Some(job)) => job.split(['?', '#']).next()?.parse().ok()?,
        _ => check_run?,
    };
    Some(json!({"run_id": run_id, "job_id": job_id, "attempt": null, "attempts": []}))
}

pub(super) fn failing(outcome: &str) -> bool {
    matches!(
        outcome,
        "failed" | "timed_out" | "cancelled" | "action_required"
    )
}

fn summarize(runs: &[Value], statuses: &[Value], complete: bool) -> &'static str {
    let outcomes: Vec<&str> = runs
        .iter()
        .chain(statuses)
        .map(|row| text(row, "outcome"))
        .collect();
    if outcomes.iter().any(|o| failing(o)) {
        // a failure read on any page is a failure, however much is unread.
        return "failed";
    }
    if !complete {
        return "partial";
    }
    if outcomes.contains(&"pending") {
        "pending"
    } else if outcomes.iter().any(|o| *o == "unknown" || *o == "stale") {
        "unknown"
    } else if outcomes.is_empty() {
        "empty"
    } else {
        "passed"
    }
}

pub(super) fn job_summary(job: &Value) -> Value {
    let steps: Vec<Value> = job["steps"]
        .as_array()
        .map(|steps| {
            steps
                .iter()
                .map(|step| {
                    json!({
                        "number": step["number"],
                        "name": text(step, "name"),
                        "status": text(step, "status"),
                        "conclusion": step["conclusion"],
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let failing = steps
        .iter()
        .find(|step| step["conclusion"] == "failure")
        .map(|step| step["number"].clone());
    json!({
        "id": job["id"],
        "run_id": job["run_id"],
        "attempt": job["run_attempt"],
        "name": text(job, "name"),
        "status": text(job, "status"),
        "conclusion": job["conclusion"],
        "outcome": outcome(text(job, "status"), text(job, "conclusion")),
        "head_sha": job["head_sha"],
        "html_url": job["html_url"],
        "started_at": job["started_at"],
        "completed_at": job["completed_at"],
        "steps": steps,
        "failing_step": failing,
    })
}

fn annotation(value: &Value) -> Value {
    json!({
        "path": value["path"],
        "start_line": value["start_line"],
        "end_line": value["end_line"],
        "level": value["annotation_level"],
        "title": value["title"],
        "message": value["message"],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_ids_come_from_details() {
        let ids = actions_ids(
            "https://github.com/o/r/actions/runs/11/job/22?pr=3",
            Some(22),
        )
        .unwrap();
        assert_eq!(
            (ids["run_id"].as_u64(), ids["job_id"].as_u64()),
            (Some(11), Some(22))
        );
        assert!(actions_ids("https://ci.example/build/1", Some(1)).is_none());
    }

    #[test]
    fn green_needs_both_sources_whole() {
        let passed = json!({"outcome": "passed"});
        let failed = json!({"outcome": "failed"});
        assert_eq!(
            summarize(std::slice::from_ref(&passed), &[], false),
            "partial"
        );
        assert_eq!(
            summarize(std::slice::from_ref(&passed), &[], true),
            "passed"
        );
        assert_eq!(
            summarize(std::slice::from_ref(&passed), &[failed], false),
            "failed"
        );
        assert_eq!(summarize(&[], &[], true), "empty");
    }
}
