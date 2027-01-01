//! Label changes, which GitHub takes one at a time: each step records its
//! own outcome.
use super::{
    super::{Access, Service, Transport, refusal, text},
    OperationRequest, Phase, Record, definitive, definitive_error, failure, positive_number,
    retryable, write_cancelled,
};
use crate::{ErrorCode, Result, SessionError, now};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum LabelAction {
    Add,
    Remove,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum LabelPhase {
    Queued,
    Claimed,
    Applied,
    Rejected,
    Unknown,
    Skipped,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct LabelStep {
    pub(super) action: LabelAction,
    pub(super) names: Vec<String>,
    pub(super) phase: LabelPhase,
    pub(super) error: Value,
}

impl OperationRequest {
    pub(super) fn explicit_labels(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "issue.labels.update" | "pull.labels.add"
        )
    }

    pub(super) fn labeled_create(&self) -> bool {
        self.labels.as_ref().is_some_and(|names| !names.is_empty())
    }

    pub(super) fn label_steps(&self) -> Vec<LabelStep> {
        let step = |action, names| LabelStep {
            action,
            names,
            phase: LabelPhase::Queued,
            error: Value::Null,
        };
        self.labels
            .as_ref()
            .or(self.add.as_ref())
            .filter(|names| !names.is_empty())
            .map(|names| step(LabelAction::Add, names.clone()))
            .into_iter()
            .chain(
                self.remove
                    .iter()
                    .flatten()
                    .map(|name| step(LabelAction::Remove, vec![name.clone()])),
            )
            .collect()
    }
}

impl Record {
    pub(super) fn pending_label_step(&self) -> Option<usize> {
        self.label_steps
            .iter()
            .position(|step| matches!(step.phase, LabelPhase::Queued | LabelPhase::Claimed))
    }

    /// Record how a label step ended. A step that did not apply ends the
    /// ones after it, and the last one ends the write.
    pub(super) fn finish_label_step(&mut self, index: usize, phase: LabelPhase, error: Value) {
        self.label_steps[index].phase = phase;
        self.label_steps[index].error = error.clone();
        if phase != LabelPhase::Applied {
            for step in &mut self.label_steps[index + 1..] {
                step.phase = LabelPhase::Skipped;
            }
        }
        if self.pending_label_step().is_none() {
            self.finished = now();
            if self.request.explicit_labels() {
                self.phase = match phase {
                    LabelPhase::Applied => Phase::Applied,
                    LabelPhase::Rejected => Phase::Rejected,
                    _ => Phase::Unknown,
                };
                self.error = error;
            }
        } else if self.request.explicit_labels() {
            self.phase = Phase::Queued;
        }
    }
}

impl Service {
    pub(super) fn prepare_created_labels(record: &mut Record) {
        if record.request.labeled_create() {
            record.label_steps = record.request.label_steps();
        } else {
            record.finished = now();
        }
    }

    pub(super) async fn label_permission(&self, access: &Access) -> Result<()> {
        let viewer = self.viewer(access).await?;
        if matches!(
            text(&viewer, "permission"),
            "triage" | "write" | "maintain" | "admin"
        ) {
            Ok(())
        } else {
            Err(SessionError::new(
                ErrorCode::Forbidden,
                "repository permission does not allow editing labels",
            ))
        }
    }

    pub(super) async fn label_target(
        &self,
        access: &Access,
        record: &Record,
        number: u64,
    ) -> Result<()> {
        self.label_permission(access).await?;
        let issue = record.request.kind.starts_with("issue.");
        let path = if issue { "issues" } else { "pulls" };
        let answer = self
            .get(
                access,
                &format!("/{path}/{number}"),
                &[],
                "the label target",
            )
            .await?;
        if issue && !record.turn_bound && answer.body.get("pull_request").is_some() {
            return Err(SessionError::new(
                ErrorCode::NotFound,
                format!("#{number} is a pull request"),
            ));
        }
        if positive_number(&answer.body) != Some(number) {
            return Err(SessionError::unavailable(
                "GitHub returned an unreadable label target",
            ));
        }
        Ok(())
    }

    pub(super) async fn drive_labels(
        &self,
        mut record: Record,
        stale: bool,
        cancel: Option<&std::sync::atomic::AtomicBool>,
        possibly_sent: &mut bool,
    ) -> Result<Record> {
        let number = positive_number(&record.receipt)
            .ok_or_else(|| SessionError::unavailable("the saved label target is unreadable"))?;
        while let Some(index) = record.pending_label_step() {
            let (phase, error) = if record.label_steps[index].phase == LabelPhase::Claimed {
                (
                    LabelPhase::Unknown,
                    json!({"code":"unknown","message":"the server stopped while sending this label change"}),
                )
            } else if stale {
                (
                    LabelPhase::Rejected,
                    failure(&SessionError::unavailable(
                        "the server restarted long after this label change was submitted; this step was not sent",
                    )),
                )
            } else {
                match self.label_access(&record, number).await {
                    Err(error) if definitive_error(&error) => {
                        (LabelPhase::Rejected, failure(&error))
                    }
                    Err(_) if record.request.labeled_create() => return Ok(record),
                    Err(error) => return Err(retryable(error)),
                    Ok(access) => {
                        let first = record.request.explicit_labels() && record.claimed.is_empty();
                        if first && write_cancelled(cancel) {
                            return self.reject_cancelled(record).await;
                        }
                        record.label_steps[index].phase = LabelPhase::Claimed;
                        if record.request.explicit_labels() {
                            record.phase = Phase::Claimed;
                            if first {
                                record.claimed = now();
                            }
                        }
                        self.save(&record).await?;
                        if first && write_cancelled(cancel) {
                            return self.reject_cancelled(record).await;
                        }
                        *possibly_sent = true;
                        self.dispatch_label(&access, number, &record.label_steps[index])
                            .await
                    }
                }
            };
            record.finish_label_step(index, phase, error);
            self.save(&record).await?;
            if record.turn_bound || record.request.kind != "issue.labels.update" {
                self.invalidate_pull_list(&record.repository);
            }
        }
        Ok(record)
    }

    pub(super) async fn label_access(&self, record: &Record, number: u64) -> Result<Access> {
        let (owner, name) = record.repository.split_once('/').unwrap_or_default();
        let access = self.access(owner, name).await?;
        if access.credential != record.credential {
            return Err(SessionError::new(
                ErrorCode::Forbidden,
                "the server's GitHub credential or API address changed; this label step was not sent",
            ));
        }
        self.label_target(&access, record, number).await?;
        Ok(access)
    }

    pub(super) async fn dispatch_label(
        &self,
        access: &Access,
        number: u64,
        step: &LabelStep,
    ) -> (LabelPhase, Value) {
        use std::fmt::Write as _;
        let mut path = format!("/issues/{number}/labels");
        let (method, body) = match step.action {
            LabelAction::Add => (Method::POST, Some(json!({"labels":step.names}))),
            LabelAction::Remove => {
                let name = &step.names[0];
                // The URL parser normalizes dot segments even when percent-encoded.
                if matches!(name.as_str(), "." | "..") {
                    return (
                        LabelPhase::Rejected,
                        failure(&SessionError::invalid(
                            "cannot safely address a dot-segment label for removal",
                        )),
                    );
                }
                path.push('/');
                for b in name.bytes() {
                    if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                        path.push(char::from(b));
                    } else {
                        let _ = write!(path, "%{b:02X}");
                    }
                }
                (Method::DELETE, None)
            }
        };
        match self
            .request(
                &access.settings,
                method.clone(),
                &access.repo_path(&path),
                &[],
                body.as_ref(),
            )
            .await
        {
            Ok(answer)
                if (method == Method::DELETE && answer.status.as_u16() == 204)
                    || (answer.status.as_u16() == 200
                        && label_membership_confirmed(step, &answer.body)) =>
            {
                (LabelPhase::Applied, Value::Null)
            }
            Ok(answer) if definitive(&answer, access, &path) => (
                LabelPhase::Rejected,
                failure(&refusal(&answer, "the label change")),
            ),
            Err(Transport::NotSent) => (
                LabelPhase::Rejected,
                failure(&SessionError::unavailable(
                    "GitHub was not reachable; this label step was not sent",
                )),
            ),
            _ => (
                LabelPhase::Unknown,
                json!({"code":"unknown","message":"GitHub did not confirm the label change"}),
            ),
        }
    }
}

/// What a client sees of an operation.
pub(super) fn label_membership_confirmed(step: &LabelStep, body: &Value) -> bool {
    let Some(rows) = body.as_array() else {
        return false;
    };
    let names: Option<std::collections::HashSet<_>> = rows
        .iter()
        .map(|row| row["name"].as_str().map(str::to_lowercase))
        .collect();
    names.is_some_and(|names| {
        step.names.iter().all(|name| {
            let present = names.contains(&name.to_lowercase());
            match step.action {
                LabelAction::Add => present,
                LabelAction::Remove => !present,
            }
        })
    })
}
