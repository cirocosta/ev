//! Plan mode selection, saved proposals, and their same-session handoff.

use crate::input::{Admission, check_incarnation, recorded};
use crate::journal::AppendClass;
use crate::{
    Arc, AtomicBool, Inner, Input, Ordering, Result, Session, SessionError, check_loaded, json,
    lock, text,
};
use ev_protocol::model::{ToolCall, ToolSpec};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Present {}

pub(crate) fn spec() -> ToolSpec {
    ToolSpec {
        name: "present_plan".into(),
        description: "Present the session's saved Plan draft as ready for the user to review. Call only after resolving material decisions and saving a complete proposal. This does not approve or implement it. Direct-only; no arguments.".into(),
        parameters: json!({"type":"object","properties":{},"additionalProperties":false}).into(),
    }
}

impl Session {
    /// Set Plan mode without starting a turn.
    /// If a turn is active, the change takes effect when it ends.
    pub fn planning(&self, client: &str, enabled: bool) -> Result<()> {
        self.planning_receipt(client, enabled, None).map(drop)
    }

    /// Select Plan mode and return the journal sequence and lineage.
    pub fn planning_receipt(
        &self,
        client: &str,
        enabled: bool,
        expected: Option<&str>,
    ) -> Result<(u64, String)> {
        if let Some(expected) = expected {
            self.check_incarnation(expected)?;
        }
        // the mode only shapes the first turn, which waits for the sources.
        let preparing =
            |owner: &Inner| owner.state.prepares_sources() && owner.state.workspace_pending();
        if !preparing(&lock(&self.inner)) {
            self.verify_workspace()?;
        }
        let mut owner = lock(&self.inner);
        check_incarnation(&owner, expected, "session_incarnation_mismatch")?;
        self.action(&owner, client)?;
        check_loaded(&owner)?;
        if let Some(why) = owner.state.view.planning_selection_blocker() {
            return Err(SessionError::conflict(why));
        }
        // An accepted implementation must open before a mode change can affect it.
        if owner
            .state
            .queue()
            .iter()
            .any(|input| input.implementation.is_some())
        {
            return Err(SessionError::conflict(
                "wait for the accepted implementation to start",
            ));
        }
        if owner.saving && !preparing(&owner) {
            return Err(SessionError::conflict(
                "wait for the file save before changing Plan mode",
            ));
        }
        if owner.state.view.planning_selected() == enabled {
            return Ok((owner.state.last_seq, owner.journal.lineage.clone()));
        }
        self.append(
            &mut owner,
            "planning",
            "planning",
            json!({"enabled":enabled,"client":client}),
            AppendClass::Normal,
        )?;
        Ok((owner.state.last_seq, owner.journal.lineage.clone()))
    }

    pub(crate) fn native_planning(&self, provider: &str) -> bool {
        self.config.runtime.is_some()
            || self
                .connection_adapter(provider)
                .is_some_and(|adapter| adapter != "claude")
    }

    fn presentation_ready(owner: &Inner, turn: &str, cancel: &AtomicBool) -> Result<()> {
        check_loaded(owner)?;
        if owner.ending()
            || cancel.load(Ordering::Acquire)
            || owner.saving
            || owner.state.turn.as_deref() != Some(turn)
            || !owner.state.queue().is_empty()
            || !owner
                .state
                .view
                .planning
                .as_ref()
                .is_some_and(|p| p.enabled)
        {
            return Err(SessionError::conflict(
                "present_plan requires the active native planning turn with no pending steering or save",
            ));
        }
        Ok(())
    }

    /// Unlike ordinary tools, final validation and result publication share one owner lock.
    pub(crate) fn present_plan(&self, call: &ToolCall, cancel: &AtomicBool) -> Result<()> {
        let initial = (|| {
            if !call.arguments.is_object() {
                return Err(SessionError::invalid(
                    "present_plan requires an empty object",
                ));
            }
            let _: Present = serde_json::from_value(call.arguments.clone())?;
            self.verify_workspace()?;
            let provider =
                text(&lock(&self.inner).state.session["settings"], "provider").to_owned();
            if !self.native_planning(&provider) {
                return Err(SessionError::conflict(
                    "present_plan is available only in supported native tool loops",
                ));
            }
            let owner = lock(&self.inner);
            let turn = owner.state.turn.clone().unwrap_or_default();
            Self::presentation_ready(&owner, &turn, cancel)?;
            if !owner
                .state
                .open_calls()
                .iter()
                .any(|c| c.id == call.id && c.name == "present_plan")
            {
                return Err(SessionError::conflict(
                    "no matching pending present_plan call",
                ));
            }
            Ok((
                turn,
                text(&owner.state.session, "cwd").to_owned(),
                owner.state.view.planning.as_ref().unwrap().path.clone(),
            ))
        })();
        let (turn, cwd, path) = match initial {
            Ok(initial) => initial,
            Err(error) => return self.record_presentation_failure(call, error),
        };
        // the target guard outlives both the read and the final append.
        let mut appending = false;
        let outcome = self.with_plan_file(&cwd, &path, |file| {
            #[cfg(test)]
            after_read();
            let mut owner = lock(&self.inner);
            let result = match Self::presentation_ready(&owner, &turn, cancel) {
                Ok(()) => ev_tools::ToolResult {
                    text: "The saved plan was presented for review. Plan mode remains on; the user can choose Implement until complete.".into(),
                    facts: Some(ev_protocol::Facts {
                        proposal: Some(ev_protocol::PlanProposal { version: file.version }),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                Err(error) => ev_tools::ToolResult::failure(error),
            };
            appending = true;
            self.finish_thinking_locked(&mut owner, false)?;
            self.append(&mut owner, "message", "message", crate::runtime::tool_message(call, result), AppendClass::Normal)

        });
        match outcome {
            Ok(()) => Ok(()),
            // append errors must never attempt a second result write.
            Err(error) if appending => Err(error),
            Err(error) => self.record_presentation_failure(call, error),
        }
    }

    fn record_presentation_failure(&self, call: &ToolCall, error: SessionError) -> Result<()> {
        self.record(crate::runtime::tool_message(
            call,
            ev_tools::ToolResult::failure(error),
        ))
    }

    fn implementation_ready(
        &self,
        owner: &Inner,
        client: &str,
        input: &Input,
    ) -> Result<(String, String)> {
        self.action(owner, client)?;
        owner
            .state
            .view
            .planning_switch_ready()
            .map_err(SessionError::conflict)?;
        if owner.saving {
            return Err(SessionError::conflict(
                "wait for file saves; implementation requires native file access",
            ));
        }
        let intent = input
            .implementation
            .as_ref()
            .expect("typed implementation input");
        let planning = owner
            .state
            .view
            .planning
            .as_ref()
            .filter(|p| p.enabled)
            .ok_or_else(|| SessionError::conflict("Plan mode is not enabled"))?;
        if planning
            .proposal
            .as_ref()
            .is_none_or(|p| p.version != intent.version)
        {
            return Err(SessionError::conflict(
                "plan is not ready at that saved revision; review and present it again",
            ));
        }
        if intent.goal
            && owner
                .state
                .view
                .goal
                .as_ref()
                .is_some_and(|g| g.status == ev_protocol::GOAL_PAUSED)
        {
            return Err(SessionError::conflict(
                "clear the paused goal before goal-backed implementation",
            ));
        }
        Ok((
            text(&owner.state.session, "cwd").to_owned(),
            planning.path.clone(),
        ))
    }

    pub(crate) fn implement_plan(
        self: &Arc<Self>,
        client: &str,
        input: &Input,
        expected_incarnation: Option<&str>,
    ) -> Result<Admission> {
        let submission = PlanInput {
            client,
            input,
            expected_incarnation,
            what: "implementation",
            missing: || {
                SessionError::conflict(
                    "saved plan is missing; recreate, review and present it again",
                )
            },
        };
        self.submit_for_plan(
            &submission,
            |owner| self.implementation_ready(owner, client, input),
            |owner, _, file| {
                self.implementation_ready(owner, client, input)?;
                let intent = input.implementation.as_ref().unwrap();
                if intent.goal && !self.supports_goals(owner) {
                    return Err(SessionError::conflict(crate::goals::UNSUPPORTED));
                }
                if file.version != intent.version || file.content != intent.content {
                    return Err(SessionError::conflict(
                        "saved plan changed; reload, review and present it again",
                    ));
                }
                Ok(())
            },
        )
    }

    pub(crate) fn submit_plan_feedback(
        self: &Arc<Self>,
        client: &str,
        input: &Input,
        revision: &str,
        expected_incarnation: Option<&str>,
    ) -> Result<Admission> {
        let submission = PlanInput {
            client,
            input,
            expected_incarnation,
            what: "plan feedback",
            missing: stale_feedback,
        };
        self.submit_for_plan(
            &submission,
            |owner| {
                let path = feedback_path(owner, revision)?;
                Ok((
                    text(&owner.state.session, "cwd").to_owned(),
                    path.to_owned(),
                ))
            },
            |owner, path, file| {
                self.action(owner, client)?;
                if feedback_path(owner, revision)? != path || file.version != revision {
                    return Err(stale_feedback());
                }
                Ok(())
            },
        )
    }

    /// Record an input about the saved plan that `locate` finds, if `accept`
    /// takes the plan as it is on disk then. A retry of an input already
    /// recorded gets its receipt, whatever became of the plan.
    fn submit_for_plan(
        self: &Arc<Self>,
        submission: &PlanInput<'_>,
        locate: impl FnOnce(&Inner) -> Result<(String, String)>,
        accept: impl FnOnce(&Inner, &str, &ev_protocol::FileContent) -> Result<()>,
    ) -> Result<Admission> {
        let input = submission.input;
        let receipt = |owner: &Inner| recorded(owner, input, submission.expected_incarnation, None);
        let outcome: Result<Admission> = (|| {
            let (cwd, path) = {
                let mut owner = lock(&self.inner);
                if let Some(receipt) = receipt(&owner)? {
                    return Ok(receipt);
                }
                self.action(&owner, submission.client)?;
                if owner.broken.is_some() {
                    self.repair_storage(&mut owner)?;
                }
                if let Some(receipt) = receipt(&owner)? {
                    return Ok(receipt);
                }
                locate(&owner)?
            };
            let receipt = self.with_plan_file(&cwd, &path, |file| {
                #[cfg(test)]
                after_read();
                let mut owner = lock(&self.inner);
                if let Some(receipt) = receipt(&owner)? {
                    return Ok(receipt);
                }
                accept(&owner, &path, &file)?;
                self.append(
                    &mut owner,
                    "input",
                    "input",
                    json!(input),
                    AppendClass::Normal,
                )?;
                self.changed.notify_all();
                Ok(Admission::latest(&owner))
            })?;
            self.start_turn();
            Ok(receipt)
        })();
        let Err(error) = outcome else {
            return outcome;
        };
        // include admission, repair and read errors: none resolves an uncertain append.
        let owner = lock(&self.inner);
        if let Some(receipt) = receipt(&owner)? {
            return Ok(receipt);
        }
        if owner.broken.is_some() || owner.journal.pending() {
            return Err(SessionError::unavailable(format!(
                "{} outcome is unresolved; retry the exact input after storage settles: {error}",
                submission.what
            )));
        }
        if error.code == crate::ErrorCode::NotFound {
            return Err((submission.missing)());
        }
        Err(error)
    }
}

/// An input about the saved plan.
struct PlanInput<'a> {
    client: &'a str,
    input: &'a Input,
    expected_incarnation: Option<&'a str>,
    /// What the input is, in an error about its outcome.
    what: &'static str,
    /// The error if the plan's file is gone.
    missing: fn() -> SessionError,
}

fn feedback_path<'a>(owner: &'a Inner, revision: &str) -> Result<&'a str> {
    if owner.saving || owner.state.turn.is_some() || !owner.state.queue().is_empty() {
        return Err(stale_feedback());
    }
    owner
        .state
        .view
        .planning
        .as_ref()
        .filter(|p| {
            p.enabled
                && p.proposal
                    .as_ref()
                    .is_some_and(|saved| saved.version == revision)
        })
        .map(|p| p.path.as_str())
        .ok_or_else(stale_feedback)
}

fn stale_feedback() -> SessionError {
    SessionError::conflict(
        "the reviewed plan changed or is no longer ready; review the current plan before commenting",
    )
}

#[cfg(test)]
thread_local! {
    static AFTER_READ: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}
#[cfg(test)]
fn after_read() {
    AFTER_READ.with(|hook| {
        if let Some(hook) = hook.borrow_mut().take() {
            hook();
        }
    });
}

#[cfg(test)]
mod tests;
