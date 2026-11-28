use super::{
    AppendClass, Arc, Goal, GoalLimit, Inner, MAX_GOAL_BUDGET, Result, Session, SessionError,
    UNSUPPORTED, continuation, goal_revision, json, lock, text, validate_id,
};
use ev_protocol::GoalExtendReason::{
    GoalExtendBusy, GoalExtendMaxBudget, GoalExtendNoGoal, GoalExtendNotTurnLimited,
    GoalExtendOperationReused, GoalExtendPlanMode, GoalExtendStale, GoalExtendTokenCeiling,
    GoalExtendTurnsOutOfRange, GoalExtendUnsupportedProvider,
};
use ev_protocol::command::GoalExtend;
use ev_protocol::{
    GOAL_BUDGET_LIMITED, GOAL_CLEARED, GoalExtendReason, GoalExtension, GoalExtensionEligibility,
    GoalExtensionPreview, GoalExtensionReceipt, GoalExtensionTarget, INPUT_FROM_GOAL,
};
use serde::Deserialize as _;
use serde_json::Value;

impl Session {
    pub fn goal_extension_preview(&self) -> Result<GoalExtensionPreview> {
        let owner = lock(&self.inner);
        crate::check_loaded(&owner)?;
        let Some(goal) = owner
            .state
            .view
            .goal
            .as_ref()
            .filter(|g| g.status != GOAL_CLEARED)
        else {
            return Ok(GoalExtensionPreview {
                target: None,
                eligibility: GoalExtensionEligibility::Refused {
                    reason: GoalExtendNoGoal,
                },
            });
        };
        Ok(GoalExtensionPreview {
            target: Some(GoalExtensionTarget {
                goal_id: goal.id.clone(),
                revision: goal_revision(&owner),
                objective: goal.objective.clone(),
                turn_limit: goal.budget,
                turns_used: goal.used,
            }),
            eligibility: match self.goal_extension_range(&owner, goal) {
                Ok((min_additional_turns, max_additional_turns)) => {
                    GoalExtensionEligibility::Eligible {
                        min_additional_turns,
                        max_additional_turns,
                    }
                }
                Err(reason) => GoalExtensionEligibility::Refused { reason },
            },
        })
    }

    pub fn extend_goal(
        self: &Arc<Self>,
        client: &str,
        request: &GoalExtend,
    ) -> Result<(u64, GoalExtensionReceipt)> {
        validate_id(&request.operation_id)?;
        if request.goal_id.is_empty() || request.revision == 0 || request.additional_turns == 0 {
            return Err(SessionError::invalid(
                "goal.extend needs a goal id, revision and positive additional turns",
            ));
        }
        let mut owner = lock(&self.inner);
        if let Some(receipt) = recorded(&owner, request)? {
            return Ok(receipt);
        }
        if let Some(event) = owner
            .journal
            .pending_first()
            .filter(|event| names_input(event, &request.operation_id))
        {
            matching_extension(&event, request)?;
            self.repair_storage_pending(&mut owner)?;
            return recorded(&owner, request)?.ok_or_else(|| {
                SessionError::unavailable("goal extension receipt is unavailable after repair")
            });
        }
        crate::check_loaded(&owner)?;
        let goal = owner
            .state
            .view
            .goal
            .as_ref()
            .filter(|g| {
                g.id == request.goal_id
                    && g.status != GOAL_CLEARED
                    && goal_revision(&owner) == request.revision
            })
            .ok_or_else(|| refusal(GoalExtendStale))?;
        let range = self.goal_extension_range(&owner, goal);
        if range == Err(GoalExtendTokenCeiling) {
            return Err(refusal(GoalExtendTokenCeiling));
        }
        self.action(&owner, client)?;
        let (min, max) = range.map_err(refusal)?;
        let turn_limit = goal
            .budget
            .checked_add(request.additional_turns)
            .filter(|_| (min..=max).contains(&request.additional_turns))
            .ok_or_else(|| refusal(GoalExtendTurnsOutOfRange))?;
        let mut extended = goal.clone();
        extended.extend(turn_limit);
        let extension = GoalExtension {
            goal_id: request.goal_id.clone(),
            revision: request.revision,
            additional_turns: request.additional_turns,
            turn_limit,
        };
        self.append(
            &mut owner,
            "input",
            "input",
            json!({
                "id":request.operation_id,"mode":"queue","from":INPUT_FROM_GOAL,
                "text":continuation(&extended),"goal_extension":extension
            }),
            AppendClass::Normal,
        )?;
        let seq = owner.state.last_seq;
        self.start_turn_locked(&mut owner);
        Ok((seq, receipt(request, turn_limit)))
    }

    fn goal_extension_range(
        &self,
        owner: &Inner,
        goal: &Goal,
    ) -> std::result::Result<(u32, u32), GoalExtendReason> {
        if goal.status != GOAL_BUDGET_LIMITED {
            return Err(GoalExtendNotTurnLimited);
        }
        if goal.tokens_exhausted() || goal.limit == Some(GoalLimit::Tokens) {
            return Err(GoalExtendTokenCeiling);
        }
        if owner.state.turn.is_some()
            || owner.cancel.is_some()
            || owner.ending()
            || owner.cascading
            || owner.saving
            || !owner.state.queue().is_empty()
            || owner
                .state
                .view
                .delegations()
                .iter()
                .any(|d| !d.paused && (!d.terminal() || !d.delivered))
        {
            return Err(GoalExtendBusy);
        }
        if goal.used < goal.budget {
            return Err(GoalExtendNotTurnLimited);
        }
        if owner
            .state
            .view
            .planning
            .as_ref()
            .is_some_and(|p| p.enabled)
        {
            return Err(GoalExtendPlanMode);
        }
        if !self.supports_goals(owner) {
            return Err(GoalExtendUnsupportedProvider);
        }
        let min = (goal.used - goal.budget).saturating_add(1);
        let max = MAX_GOAL_BUDGET.saturating_sub(goal.budget);
        if min > max {
            return Err(GoalExtendMaxBudget);
        }
        Ok((min, max))
    }
}

fn names_input(event: &Value, id: &str) -> bool {
    text(event, "type") == "input" && text(&event["input"], "id") == id
}

fn matching_extension(event: &Value, request: &GoalExtend) -> Result<GoalExtension> {
    if names_input(event, &request.operation_id)
        && text(&event["input"], "from") == INPUT_FROM_GOAL
        && let Ok(extension) = GoalExtension::deserialize(&event["input"]["goal_extension"])
        && extension.goal_id == request.goal_id
        && extension.revision == request.revision
        && extension.additional_turns == request.additional_turns
    {
        return Ok(extension);
    }
    Err(refusal(GoalExtendOperationReused))
}

fn recorded(owner: &Inner, request: &GoalExtend) -> Result<Option<(u64, GoalExtensionReceipt)>> {
    let Some(seq) = owner.state.view.input_source(&request.operation_id) else {
        return Ok(None);
    };
    let event = usize::try_from(seq - 1)
        .ok()
        .and_then(|index| owner.journal.lines().get(index))
        .map(|line| crate::journal::decode(line))
        .ok_or_else(|| refusal(GoalExtendOperationReused))?;
    let extension = matching_extension(&event, request)?;
    Ok(Some((seq, receipt(request, extension.turn_limit))))
}

fn receipt(request: &GoalExtend, turn_limit: u32) -> GoalExtensionReceipt {
    GoalExtensionReceipt {
        operation_id: request.operation_id.clone(),
        goal_id: request.goal_id.clone(),
        turn_limit,
    }
}

fn refusal(reason: GoalExtendReason) -> SessionError {
    let message = match reason {
        GoalExtendStale => "the goal changed; review the current goal before extending it",
        GoalExtendTokenCeiling => {
            "the goal reached its token ceiling; adding turns cannot continue it"
        }
        GoalExtendMaxBudget => "no larger turn limit is available for this goal",
        GoalExtendBusy => "wait for the session's current work to settle before extending the goal",
        GoalExtendNotTurnLimited => "the goal is not stopped for lack of turns",
        GoalExtendPlanMode => "leave planning mode before starting a goal",
        GoalExtendUnsupportedProvider => UNSUPPORTED,
        GoalExtendOperationReused => {
            "the operation id already names a different input or extension"
        }
        GoalExtendTurnsOutOfRange => {
            "additional turns must leave turns available without exceeding the maximum limit"
        }
        GoalExtendNoGoal => "the session has no goal to extend",
    };
    SessionError {
        reason: Some(reason.as_str()),
        ..SessionError::conflict(message)
    }
}

#[cfg(test)]
mod tests;
