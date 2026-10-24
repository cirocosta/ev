//! Retention-only workspace and configured Git attachment contracts.
use serde::{Deserialize, Serialize};

pub const OWNED_WORKSPACES: &str = "owned-blank-workspaces-v1";
pub const GIT_ATTACHMENTS: &str = "configured-git-attachments-v1";
pub const MAX_ATTACHMENTS: usize = 1;
pub const MAX_PROVISIONING: usize = 4;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentCapabilities {
    pub maximum_attachments: usize,
    pub retention_only: bool,
    pub endpoint_schemes: Vec<String>,
    pub submodules: bool,
    pub lfs: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitSourceRecord {
    pub source: GitSource,
    pub removed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentSubmission {
    pub operation: AttachmentOperation,
    pub scheduling_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceInspection {
    pub workspace: OwnedWorkspace,
    pub retained: bool,
    pub operation: Option<AttachmentOperation>,
    /// Retained storage journal evidence, not a readiness assertion.
    pub allocation: Option<serde_json::Value>,
}

/// Logical identity is independent of the root's host path. Device/inode evidence
/// fences a replaced directory; it is not a claim of OS isolation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnedWorkspace {
    pub id: String,
    pub owner: String,
    pub root: String,
    pub device: u64,
    pub inode: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitSource {
    pub id: String,
    pub revision: u64,
    pub alias: String,
    /// Sanitized network endpoint, never a credential or local path.
    pub endpoint: String,
    pub default_branch: String,
}

impl GitSource {
    pub fn validate(&self) -> Result<(), String> {
        let endpoint = self
            .endpoint
            .strip_prefix("https://")
            .or_else(|| self.endpoint.strip_prefix("ssh://"))
            .ok_or("source requires an https:// or ssh:// network endpoint")?;
        let host = endpoint.split('/').next().unwrap_or_default();
        if self.id.is_empty()
            || self.revision == 0
            || self.alias.is_empty()
            || !valid_branch(&self.default_branch)
            || host.is_empty()
            || endpoint.contains(['@', '?', '#', '\\'])
            || endpoint.chars().any(char::is_whitespace)
        {
            return Err("source requires a revision and sanitized network endpoint".into());
        }
        Ok(())
    }
}

/// Catalog mutations require server-account configuration authority. An update
/// or removal must compare `expected_revision` before persisting a new revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceMutation {
    Create {
        source: GitSource,
    },
    Update {
        expected_revision: u64,
        source: GitSource,
    },
    Remove {
        id: String,
        expected_revision: u64,
    },
}

impl SourceMutation {
    /// Validate against the retained source snapshot. The catalog owner must
    /// separately fence removed identities, preserve tombstones, and journal
    /// before publication.
    pub fn validate(&self, current: Option<&GitSource>, administrator: bool) -> Result<(), String> {
        if !administrator {
            return Err("source configuration requires server-account authority".into());
        }
        match self {
            Self::Create { source } => {
                source.validate()?;
                if current.is_some() || source.revision != 1 {
                    return Err("source identity exists or initial revision is not one".into());
                }
            }
            Self::Update {
                expected_revision,
                source,
            } => {
                source.validate()?;
                let previous = current.ok_or("source not found")?;
                if previous.id != source.id
                    || previous.revision != *expected_revision
                    || expected_revision.checked_add(1) != Some(source.revision)
                {
                    return Err("stale source revision".into());
                }
            }
            Self::Remove {
                id,
                expected_revision,
            } => {
                let previous = current.ok_or("source not found")?;
                if previous.id != *id || previous.revision != *expected_revision {
                    return Err("stale source revision".into());
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttachRequest {
    pub operation: String,
    pub source: GitSource,
    pub server: String,
    pub branch: String,
    pub destination: String,
}

impl AttachRequest {
    /// Catalog revision, removal, approval, and filesystem reservation must also
    /// be checked by the owner before journaling acceptance, without effects.
    pub fn validate(&self) -> Result<(), String> {
        self.source.validate()?;
        if self.operation.is_empty()
            || self.server.is_empty()
            || !valid_branch(&self.branch)
            || self.destination.is_empty()
            || self.destination.contains('/')
            || self.destination.contains('\\')
            || self.destination.chars().any(char::is_control)
            || self
                .destination
                .split('/')
                .any(|part| matches!(part, "" | "." | "..") || part.eq_ignore_ascii_case(".git"))
        {
            return Err("invalid attachment identity, branch, or root-level destination".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentPhase {
    Accepted,
    Provisioning,
    Failed,
    CancelRequested,
    Canceled,
    Ready,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentBinding {
    pub gate: String,
    pub device: u64,
    pub inode: u64,
    pub target: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentOperation {
    pub request: AttachRequest,
    #[serde(default)]
    pub binding: Option<AttachmentBinding>,
    pub phase: AttachmentPhase,
    pub commit: Option<String>,
    pub instance: Option<String>,
    pub error: Option<String>,
    pub retryable: bool,
    pub reconciliation_required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum AttachmentChange {
    Accept {
        request: AttachRequest,
    },
    ReserveDestination {
        operation: String,
        binding: AttachmentBinding,
    },
    Bind {
        operation: String,
        target: String,
    },
    Start {
        operation: String,
    },
    Pin {
        operation: String,
        commit: String,
    },
    Ready {
        operation: String,
        instance: String,
        commit: String,
    },
    Fail {
        operation: String,
        error: String,
        retryable: bool,
        reconciliation_required: bool,
    },
    Reconciled {
        operation: String,
    },
    Cancel {
        operation: String,
    },
    Canceled {
        operation: String,
    },
    Retry {
        operation: String,
    },
}

/// Pure authoritative transition. Observation has deliberately no transition.
/// Ready requires storage verification by the owner before this journal event.
#[expect(
    clippy::too_many_lines,
    reason = "keep cancellation ordering and terminal outcomes in one transition table"
)]
pub fn attachment_transition(
    current: Option<&AttachmentOperation>,
    change: &AttachmentChange,
    live: bool,
) -> Result<AttachmentOperation, String> {
    use AttachmentChange as C;
    use AttachmentPhase as P;
    if let C::Accept { request } = change {
        request.validate()?;
        if let Some(current) = current {
            return if current.request == *request {
                Ok(current.clone())
            } else {
                Err(if current.request.operation == request.operation {
                    "operation payload changed"
                } else {
                    "attachment slot occupied"
                }
                .into())
            };
        }
        if !live {
            return Err("archived owner cannot admit attachments".into());
        }
        return Ok(AttachmentOperation {
            request: request.clone(),
            binding: None,
            phase: P::Accepted,
            commit: None,
            instance: None,
            error: None,
            retryable: false,
            reconciliation_required: false,
        });
    }
    let mut next = current.cloned().ok_or("no attachment operation")?;
    let operation = match change {
        C::ReserveDestination { operation, .. }
        | C::Bind { operation, .. }
        | C::Start { operation }
        | C::Pin { operation, .. }
        | C::Ready { operation, .. }
        | C::Fail { operation, .. }
        | C::Reconciled { operation }
        | C::Cancel { operation }
        | C::Canceled { operation }
        | C::Retry { operation } => operation,
        C::Accept { .. } => unreachable!(),
    };
    if *operation != next.request.operation {
        return Err("unknown attachment operation".into());
    }
    match change {
        C::ReserveDestination { binding, .. }
            if next.phase == P::Accepted
                && next.binding.is_none()
                && binding.gate.starts_with('/')
                && binding.target.is_none() =>
        {
            next.binding = Some(binding.clone());
        }
        C::Bind { target, .. }
            if next.phase == P::Provisioning
                && target.starts_with('/')
                && next
                    .binding
                    .as_ref()
                    .is_some_and(|b| b.target.as_ref().is_none_or(|old| old == target)) =>
        {
            next.binding.as_mut().expect("checked binding").target = Some(target.clone());
        }
        C::Cancel { .. } | C::Retry { .. }
            if next.phase == P::Ready || next.phase == P::Canceled => {}
        C::Cancel { .. } => {
            next.phase = P::CancelRequested;
            next.reconciliation_required = true;
        }
        C::Canceled { .. } if next.phase == P::CancelRequested => {
            next.phase = P::Canceled;
            next.reconciliation_required = false;
        }
        C::Reconciled { .. } if next.phase == P::Failed && next.reconciliation_required => {
            next.reconciliation_required = false;
        }
        C::Start { .. } if live && next.phase == P::Accepted => next.phase = P::Provisioning,
        C::Retry { .. }
            if live
                && next.phase == P::Failed
                && next.retryable
                && !next.reconciliation_required =>
        {
            next.phase = P::Accepted;
            next.error = None;
        }
        C::Pin { commit, .. }
            if next.phase == P::Provisioning
                && valid_commit(commit)
                && next.commit.as_ref().is_none_or(|old| old == commit) =>
        {
            next.commit = Some(commit.clone());
        }
        C::Ready {
            instance, commit, ..
        } if next.phase == P::Provisioning
            && !instance.is_empty()
            && next.commit.as_ref() == Some(commit) =>
        {
            next.phase = P::Ready;
            next.instance = Some(instance.clone());
        }
        C::Fail {
            error,
            retryable,
            reconciliation_required,
            ..
        } if matches!(next.phase, P::Accepted | P::Provisioning)
            && !error.is_empty()
            && error.len() <= 1024 =>
        {
            next.phase = P::Failed;
            next.error = Some(error.clone());
            next.retryable = *retryable;
            next.reconciliation_required = *reconciliation_required;
        }
        _ => return Err("invalid attachment transition; reconcile retained effects".into()),
    }
    Ok(next)
}
fn valid_branch(branch: &str) -> bool {
    !branch.is_empty()
        && !branch.starts_with('-')
        && !branch.ends_with('.')
        && !branch.contains(['\0', ' ', '~', '^', ':', '?', '*', '[', '\\', ';'])
        && !branch.chars().any(char::is_control)
        && !branch.contains("..")
        && !branch.contains("@{")
        && branch.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && !part.to_ascii_lowercase().ends_with(".lock")
        })
}

fn valid_commit(commit: &str) -> bool {
    commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Concrete admission checks performed again after permission approval. This
/// checks catalog identity, not just a user-visible alias. Filesystem reservation
/// and server-account authority remain the execution owner's responsibility.
pub fn check_attachment_source(
    request: &AttachRequest,
    current: Option<&GitSource>,
) -> Result<(), String> {
    request.validate()?;
    match current {
        Some(source) if source == &request.source => Ok(()),
        Some(_) => {
            Err("stale source revision; refresh and approve the concrete source again".into())
        }
        None => Err("source removed; acquisition is forbidden".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AuthoritativeState;
    use serde_json::json;

    fn request() -> AttachRequest {
        AttachRequest {
            operation: "operation-1".into(),
            server: "server-1".into(),
            branch: "main".into(),
            destination: "api".into(),
            source: GitSource {
                id: "source-1".into(),
                revision: 1,
                alias: "api".into(),
                endpoint: "https://example.com/api.git".into(),
                default_branch: "main".into(),
            },
        }
    }
    fn owner() -> AuthoritativeState {
        let mut state = AuthoritativeState::default();
        state.apply(&json!({"seq":1,"time":"2026-10-24T00:00:00Z","type":"session","session":{"id":"a".repeat(32),"cwd":"/workspace","owned_workspace":{"id":"b".repeat(32),"owner":"a".repeat(32),"root":"/workspace","device":1,"inode":2}}})).unwrap();
        state
    }
    fn change(
        state: &mut AuthoritativeState,
        change: AttachmentChange,
    ) -> Result<(), crate::AuthorityError> {
        let change = serde_json::to_value(change).unwrap();
        state.apply(&json!({"seq":state.last_seq+1,"time":"2026-10-24T00:00:00Z","type":"attachment","attachment":change}))
    }
    #[test]
    fn admission_is_single_slot_idempotent_and_pure_until_commit() {
        let mut state = owner();
        let event = json!({"seq":2,"time":"2026-10-24T00:00:00Z","type":"attachment","attachment":AttachmentChange::Accept{request:request()}});
        state.validate_event(&event).unwrap();
        assert!(state.attachment.is_none());
        state.apply(&event).unwrap();
        change(&mut state, AttachmentChange::Accept { request: request() }).unwrap();
        for different_id in [false, true] {
            let mut changed = request();
            if different_id {
                changed.operation = "another".into();
            } else {
                changed.destination = "other".into();
            }
            assert!(change(&mut state, AttachmentChange::Accept { request: changed }).is_err());
        }
    }
    #[test]
    fn cancel_fences_ready_and_terminal_retry_never_starts_work() {
        let mut state = owner();
        let operation = request().operation;
        change(&mut state, AttachmentChange::Accept { request: request() }).unwrap();
        assert!(
            state
                .apply(
                    &json!({"seq":state.last_seq+1,"time":"2026-10-24T00:00:00Z","type":"close"})
                )
                .is_err()
        );
        change(
            &mut state,
            AttachmentChange::Start {
                operation: operation.clone(),
            },
        )
        .unwrap();
        change(
            &mut state,
            AttachmentChange::Pin {
                operation: operation.clone(),
                commit: "a".repeat(40),
            },
        )
        .unwrap();
        change(
            &mut state,
            AttachmentChange::Cancel {
                operation: operation.clone(),
            },
        )
        .unwrap();
        assert!(
            change(
                &mut state,
                AttachmentChange::Ready {
                    operation: operation.clone(),
                    instance: "instance".into(),
                    commit: "a".repeat(40)
                }
            )
            .is_err()
        );
        change(
            &mut state,
            AttachmentChange::Canceled {
                operation: operation.clone(),
            },
        )
        .unwrap();
        change(&mut state, AttachmentChange::Retry { operation }).unwrap();
        assert_eq!(state.attachment.unwrap().phase, AttachmentPhase::Canceled);
    }
    #[test]
    fn ready_requires_pinning_and_stays_terminal() {
        let mut state = owner();
        let operation = request().operation;
        change(&mut state, AttachmentChange::Accept { request: request() }).unwrap();
        change(
            &mut state,
            AttachmentChange::Start {
                operation: operation.clone(),
            },
        )
        .unwrap();
        let ready = AttachmentChange::Ready {
            operation: operation.clone(),
            instance: "instance".into(),
            commit: "a".repeat(40),
        };
        assert!(change(&mut state, ready.clone()).is_err());
        change(
            &mut state,
            AttachmentChange::Pin {
                operation: operation.clone(),
                commit: "a".repeat(40),
            },
        )
        .unwrap();
        assert!(
            change(
                &mut state,
                AttachmentChange::Pin {
                    operation: operation.clone(),
                    commit: "b".repeat(40)
                }
            )
            .is_err()
        );
        change(&mut state, ready).unwrap();
        change(
            &mut state,
            AttachmentChange::Cancel {
                operation: operation.clone(),
            },
        )
        .unwrap();
        change(&mut state, AttachmentChange::Retry { operation }).unwrap();
        assert_eq!(state.attachment.unwrap().phase, AttachmentPhase::Ready);
    }
    #[test]
    fn failed_retry_preserves_pin_and_archived_never_acquires() {
        let accepted =
            attachment_transition(None, &AttachmentChange::Accept { request: request() }, true)
                .unwrap();
        let operation = request().operation;
        let started = attachment_transition(
            Some(&accepted),
            &AttachmentChange::Start {
                operation: operation.clone(),
            },
            true,
        )
        .unwrap();
        let pinned = attachment_transition(
            Some(&started),
            &AttachmentChange::Pin {
                operation: operation.clone(),
                commit: "a".repeat(40),
            },
            true,
        )
        .unwrap();
        let failed = attachment_transition(
            Some(&pinned),
            &AttachmentChange::Fail {
                operation: operation.clone(),
                error: "safe failure".into(),
                retryable: true,
                reconciliation_required: false,
            },
            true,
        )
        .unwrap();
        assert!(
            attachment_transition(
                Some(&failed),
                &AttachmentChange::Retry {
                    operation: operation.clone()
                },
                false
            )
            .is_err()
        );
        let mut uncertain = failed.clone();
        uncertain.reconciliation_required = true;
        assert!(
            attachment_transition(
                Some(&uncertain),
                &AttachmentChange::Retry {
                    operation: operation.clone()
                },
                true
            )
            .is_err()
        );
        let reconciled = attachment_transition(
            Some(&uncertain),
            &AttachmentChange::Reconciled {
                operation: operation.clone(),
            },
            false,
        )
        .unwrap();
        assert!(!reconciled.reconciliation_required);
        let mut permanent = failed.clone();
        permanent.retryable = false;
        assert!(
            attachment_transition(
                Some(&permanent),
                &AttachmentChange::Retry {
                    operation: operation.clone()
                },
                true
            )
            .is_err()
        );
        let retried =
            attachment_transition(Some(&failed), &AttachmentChange::Retry { operation }, true)
                .unwrap();
        assert_eq!(retried.commit, pinned.commit);
        assert!(
            attachment_transition(
                Some(&retried),
                &AttachmentChange::Start {
                    operation: request().operation
                },
                false
            )
            .is_err()
        );
    }
    #[test]
    fn source_revisions_removal_credentials_and_paths_are_checked() {
        let req = request();
        check_attachment_source(&req, Some(&req.source)).unwrap();
        let mut edited = req.source.clone();
        edited.revision += 1;
        assert!(check_attachment_source(&req, Some(&edited)).is_err());
        assert!(check_attachment_source(&req, None).is_err());
        for endpoint in [
            "/tmp/repo",
            "file:///tmp/repo",
            "https://secret@example.com/repo",
            "https://example.com/repo?token=secret",
            "git@example.com:repo",
        ] {
            let mut source = req.source.clone();
            source.endpoint = endpoint.into();
            assert!(source.validate().is_err(), "{endpoint}");
        }
        for destination in [
            "services/api",
            "api/",
            "",
            "/api",
            "../api",
            "a/../b",
            "a//b",
            "a/./b",
            ".git",
            "a\\b",
        ] {
            let mut invalid = req.clone();
            invalid.destination = destination.into();
            assert!(invalid.validate().is_err(), "{destination}");
        }
    }
    #[test]
    fn source_crud_requires_authority_and_expected_revision() {
        let source = request().source;
        let create = SourceMutation::Create {
            source: source.clone(),
        };
        assert!(create.validate(None, false).is_err());
        create.validate(None, true).unwrap();
        assert!(create.validate(Some(&source), true).is_err());
        let mut renamed = source.clone();
        renamed.alias = "renamed".into();
        renamed.revision = 2;
        let update = SourceMutation::Update {
            expected_revision: 1,
            source: renamed.clone(),
        };
        update.validate(Some(&source), true).unwrap();
        assert!(update.validate(Some(&renamed), true).is_err());
        let remove = SourceMutation::Remove {
            id: source.id.clone(),
            expected_revision: 2,
        };
        assert!(remove.validate(Some(&source), true).is_err());
        assert!(remove.validate(Some(&renamed), false).is_err());
        remove.validate(Some(&renamed), true).unwrap();
    }

    #[test]
    fn inherited_workspace_is_inspect_only_and_owner_cannot_delete() {
        let mut state = owner();
        state.session["id"] = json!("c".repeat(32));
        assert!(
            change(&mut state, AttachmentChange::Accept { request: request() })
                .unwrap_err()
                .message
                .contains("owner-only")
        );
        let mut state = owner();
        state
            .apply(&json!({"seq":2,"time":"2026-10-24T00:00:00Z","type":"close"}))
            .unwrap();
        assert!(change(&mut state, AttachmentChange::Accept { request: request() }).is_err());
        assert!(
            state
                .apply(&json!({"seq":3,"time":"2026-10-24T00:00:00Z","type":"delete","delete":{}}))
                .unwrap_err()
                .message
                .contains("retained")
        );
    }
}
