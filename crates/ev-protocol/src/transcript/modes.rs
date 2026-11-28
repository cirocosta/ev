//! Presentation boundaries from authoritative state changes, not composer drafts.

use crate::{
    Event, GOAL_BLOCKED, GOAL_BUDGET_LIMITED, GOAL_CLEARED, GOAL_COMPLETED, GOAL_PAUSED,
    GOAL_VERIFIED, GOAL_WORKING, State,
};

use super::ModeTransition;

pub(super) struct Before {
    planning: bool,
    /// Read for a goal event only, so only one copies the goal's strings.
    goal: Option<(String, u64, String)>,
}

impl Before {
    pub(super) fn capture(
        state: &State,
        event: &Event,
        input: Option<&crate::Input>,
    ) -> Option<Self> {
        matches!(
            event.kind.as_str(),
            crate::TYPE_PLANNING | crate::TYPE_GOAL | crate::TYPE_INPUT
        )
        .then(|| Self {
            planning: state.planning.as_ref().is_some_and(|plan| plan.enabled),
            goal: state
                .goal
                .as_ref()
                .filter(|_| {
                    event.kind == crate::TYPE_GOAL
                        || input.is_some_and(|input| input.goal_extension.is_some())
                })
                .map(|goal| (goal.id.clone(), goal.since, goal.status.clone())),
        })
    }

    pub(super) fn transition(self, state: &State, event: &Event) -> Option<ModeTransition> {
        match event.kind.as_str() {
            crate::TYPE_PLANNING => {
                let enabled = state.planning.as_ref().is_some_and(|plan| plan.enabled);
                (enabled != self.planning).then_some(if enabled {
                    ModeTransition::PlanEntered
                } else {
                    ModeTransition::PlanExited
                })
            }
            crate::TYPE_INPUT
                if self.planning && state.planning.as_ref().is_some_and(|plan| !plan.enabled) =>
            {
                // owned folding has moved the input into the queue already.
                let input = state.queue().last()?;
                input.implementation.as_ref()?;
                Some(ModeTransition::PlanImplemented {
                    goal: state
                        .goal
                        .as_ref()
                        .is_some_and(|goal| goal.id == input.id && goal.since == event.seq),
                })
            }
            crate::TYPE_INPUT
                if self
                    .goal
                    .as_ref()
                    .is_some_and(|(_, _, status)| status == GOAL_BUDGET_LIMITED)
                    && state
                        .goal
                        .as_ref()
                        .is_some_and(|goal| goal.status == GOAL_WORKING) =>
            {
                Some(ModeTransition::GoalResumed)
            }
            crate::TYPE_GOAL => {
                let goal = state.goal.as_ref()?;
                let previous = self.goal.as_ref();
                if previous.is_none_or(|(id, since, _)| *id != goal.id || *since != goal.since) {
                    return Some(
                        if previous.is_some_and(|(_, _, status)| status != GOAL_CLEARED) {
                            ModeTransition::GoalReplaced
                        } else {
                            ModeTransition::GoalStarted
                        },
                    );
                }
                let (_, _, status) = previous?;
                if *status == goal.status {
                    return None;
                }
                match goal.status.as_str() {
                    GOAL_PAUSED => Some(ModeTransition::GoalPaused),
                    GOAL_WORKING => Some(ModeTransition::GoalResumed),
                    GOAL_COMPLETED => Some(ModeTransition::GoalCompleted),
                    GOAL_BLOCKED => Some(ModeTransition::GoalBlocked),
                    GOAL_BUDGET_LIMITED => Some(ModeTransition::GoalBudgetLimited),
                    GOAL_VERIFIED => Some(ModeTransition::GoalVerified),
                    GOAL_CLEARED => Some(ModeTransition::GoalCleared),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}
