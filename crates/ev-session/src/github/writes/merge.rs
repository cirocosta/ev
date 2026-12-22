//! Merging a pull request.
//!
//! A merge cannot be taken back, so it names the head the person was
//! looking at: the server checks it just before sending, and GitHub checks
//! it again with the merge itself. A commit pushed in between stops it.
use super::{Access, Outcome, Record, Service, Transport, positive_number, text};
use crate::{Result, SessionError};
use reqwest::Method;
use serde_json::{Value, json};

/// GitHub's names for the ways to merge, most common first.
pub(super) const METHODS: [&str; 3] = ["squash", "merge", "rebase"];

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
        let why = if pull["merged"] == true {
            "is already merged"
        } else if text(&pull, "state") != "open" {
            "is closed"
        } else if pull["draft"] == true {
            "is a draft"
        } else if Some(head) != record.request.commit_id.as_deref() {
            "has new commits"
        } else if pull["mergeable"] == false {
            "has conflicts with its base branch"
        } else {
            return Ok(());
        };
        record.current = json!({"head_sha": head});
        Err(SessionError::conflict(format!(
            "the pull request {why}; nothing was sent"
        )))
    }

    pub(super) async fn dispatch_merge(&self, access: &Access, record: &Record) -> Outcome {
        let request = &record.request;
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
            Err(Transport::NotSent) => Outcome::Rejected(SessionError::unavailable(
                "GitHub was not reachable; nothing was sent",
            )),
            Err(Transport::Lost(message)) => Outcome::Unknown(format!(
                "the reply from GitHub was lost ({message}); the merge may have happened"
            )),
            Ok(answer) if answer.status.as_u16() == 200 && answer.body["merged"] == true => {
                Outcome::Applied(receipt(record, &answer.body["sha"]))
            }
            // a branch rule answers 405 and a moved head 409, each in words
            // that say what to do about it.
            Ok(answer)
                if matches!(answer.status.as_u16(), 405 | 409 | 422)
                    && !text(&answer.body, "message").is_empty() =>
            {
                Outcome::Rejected(SessionError::invalid(format!(
                    "GitHub refused the merge: {}",
                    text(&answer.body, "message")
                )))
            }
            Ok(answer) if super::definitive(&answer) => {
                Outcome::Rejected(super::refusal(&answer, "the merge"))
            }
            Ok(answer) => Outcome::Unknown(format!(
                "GitHub answered {}; the merge may have happened",
                answer.status.as_u16()
            )),
        }
    }

    /// The evidence of a merge whose reply was lost: the same head, merged
    /// by the account that asked.
    pub(super) async fn find_merge(&self, access: &Access, record: &Record) -> Option<Value> {
        let pull = self.merge_pull(access, record).await.ok()?;
        (pull["merged"] == true
            && Some(text(&pull["head"], "sha")) == record.request.commit_id.as_deref()
            && text(&pull["merged_by"], "login").eq_ignore_ascii_case(&record.login))
        .then(|| receipt(record, &pull["merge_commit_sha"]))
    }
}
