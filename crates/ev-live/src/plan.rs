//! The Plan mode draft: what reading `.ev.local/plans/<session-id>.md`
//! came to, as the Plan line needs it.
//!
//! The session's snapshot says whether Plan mode is on, the draft's
//! path, and the version the model presented (`facts.planning`). Whether
//! the file on the server still matches is a read of the file
//! ([`Hub::read_file`](crate::Hub::read_file)); [`PlanDraft::of`] types
//! its answer, and [`PlanDraft::state`] derives what the line says from
//! the three facts, so the rule lives in one place.

use std::sync::Arc;

use ev_protocol::{FileContent, PlanningState};

use crate::file::FileReadError;
use crate::request::RequestError;

/// What the last read of the draft found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanDraft {
    /// Not read yet, or the plan changed since.
    Unchecked,
    /// A read is out.
    Checking,
    /// The file, with the version the server gave it.
    Available(Arc<FileContent>),
    /// There is no file yet.
    Missing,
    /// The read failed or the server does not serve the file as text.
    Failed,
}

/// What the Plan line says first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanState {
    /// The mode is on and no presented plan is ready.
    Mode,
    /// Presented, the file still matches, and the session is idle.
    Ready,
    /// Plan mode is off and the draft from earlier is available.
    Plan,
}

impl PlanDraft {
    /// The draft from the answer of a read of its path.
    pub fn of(read: Result<Arc<FileContent>, FileReadError>) -> Self {
        match read {
            Ok(file) => Self::Available(file),
            Err(FileReadError::Missing(_)) => Self::Missing,
            Err(
                FileReadError::Unsupported { .. }
                | FileReadError::UpdateRequired
                | FileReadError::Failed(_),
            ) => Self::Failed,
        }
    }

    /// Whether the saved file is the revision the model presented: the
    /// same version, and text worth reviewing.
    pub fn matches(&self, plan: &PlanningState) -> bool {
        match (self, &plan.proposal) {
            (Self::Available(file), Some(proposal)) => {
                plan.enabled && file.version == proposal.version && !file.content.trim().is_empty()
            }
            _ => false,
        }
    }

    /// Whether a presented plan exists and the file moved on from it.
    pub fn changed(&self, plan: &PlanningState) -> bool {
        plan.enabled
            && plan.proposal.is_some()
            && matches!(self, Self::Available(_))
            && !self.matches(plan)
    }

    /// The state label of the line. `idle` is whether the session could
    /// switch mode now (`facts.planning_busy` is `None`).
    pub fn state(&self, plan: &PlanningState, idle: bool) -> PlanState {
        match (self.matches(plan) && idle, plan.enabled) {
            (true, _) => PlanState::Ready,
            (false, true) => PlanState::Mode,
            (false, false) => PlanState::Plan,
        }
    }

    /// The draft to hand over, when the plan may be implemented now:
    /// ready by [`PlanDraft::state`]. It is the file the read produced,
    /// shared and not copied (a draft is up to a file's size). The
    /// request fails when the rule does not hold, so a caller does not
    /// repeat it.
    pub fn handoff(
        &self,
        plan: &PlanningState,
        idle: bool,
    ) -> Result<Arc<FileContent>, RequestError> {
        let (Self::Available(file), true) = (self, self.matches(plan) && idle) else {
            return Err(RequestError::new(
                "Review the saved plan and have the model present it again before implementing.",
            ));
        };
        Ok(Arc::clone(file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::PlanProposal;

    fn plan(enabled: bool, version: Option<&str>) -> PlanningState {
        PlanningState {
            enabled,
            path: ".ev.local/plans/s.md".into(),
            proposal: version.map(|v| PlanProposal { version: v.into() }),
        }
    }

    fn file(version: &str, content: &str) -> PlanDraft {
        PlanDraft::Available(Arc::new(FileContent {
            path: ".ev.local/plans/s.md".into(),
            version: version.into(),
            content: content.into(),
            git_head: None,
        }))
    }

    #[test]
    fn ready_needs_the_presented_version_text_and_an_idle_session() {
        let draft = file("v1", "# Plan");
        assert_eq!(draft.state(&plan(true, Some("v1")), true), PlanState::Ready);
        assert_eq!(draft.state(&plan(true, Some("v1")), false), PlanState::Mode);
        assert_eq!(draft.state(&plan(true, None), true), PlanState::Mode);
        assert_eq!(draft.state(&plan(false, Some("v1")), true), PlanState::Plan);
        assert_eq!(
            file("v1", " \n").state(&plan(true, Some("v1")), true),
            PlanState::Mode
        );
    }

    #[test]
    fn a_file_that_moved_on_is_changed_only_after_presenting() {
        let draft = file("v2", "# Plan");
        assert!(draft.changed(&plan(true, Some("v1"))));
        assert!(!draft.changed(&plan(true, None)));
        assert!(!draft.changed(&plan(false, Some("v1"))));
        assert!(!PlanDraft::Missing.changed(&plan(true, Some("v1"))));
    }

    #[test]
    fn a_read_becomes_a_draft_by_its_kind() {
        let missing = FileReadError::Missing("no such file".into());
        assert_eq!(PlanDraft::of(Err(missing)), PlanDraft::Missing);
        let lost = FileReadError::Failed(RequestError::new("down"));
        assert_eq!(PlanDraft::of(Err(lost)), PlanDraft::Failed);
    }

    #[test]
    fn only_a_ready_plan_has_a_handoff() {
        let draft = file("v1", "# Plan");
        let file = draft.handoff(&plan(true, Some("v1")), true).unwrap();
        assert_eq!(
            (file.version.as_str(), file.content.as_str()),
            ("v1", "# Plan")
        );
        let PlanDraft::Available(read) = &draft else {
            unreachable!()
        };
        assert!(Arc::ptr_eq(&file, read), "the read's file, not a copy");
        assert!(draft.handoff(&plan(true, Some("v1")), false).is_err());
        assert!(draft.handoff(&plan(true, Some("v0")), true).is_err());
        assert!(
            PlanDraft::Missing
                .handoff(&plan(true, Some("v1")), true)
                .is_err()
        );
    }
}
