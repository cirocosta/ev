use crate::journal::AppendClass;
use crate::{
    Arc, AtomicBool, Inner, Result, Session, SessionError, Value, json, lock, new_id, text,
    validate_id,
};
use ev_protocol::{Goal, Verdict};
use serde::Deserialize;

pub trait GoalAuditor: Send + Sync {
    fn audit(&self, events: &[Value], goal: &Goal, cancel: &AtomicBool) -> Result<Verdict>;
}
impl Session {
    pub fn goals_available(&self) -> bool {
        self.config.auditor.is_some() || ev_provider::audit::availability(&self.config.provider)
    }
    pub fn goal(self: &Arc<Self>, client: &str, mut change: Value) -> Result<()> {
        let action = text(&change, "action").to_owned();
        if !["set", "edit", "pause", "resume", "clear"].contains(&action.as_str()) {
            return Err(SessionError::invalid(
                "goal action must be set, edit, pause, resume, or clear",
            ));
        }
        if action == "set" && !crate::valid_id(text(&change, "id")) {
            return Err(SessionError::invalid(
                "a goal set needs the 32 lowercase hex id the client chose, so a repeat starts no second goal",
            ));
        }
        if matches!(action.as_str(), "set" | "resume") && !self.goals_available() {
            return Err(SessionError::unavailable(
                "goals need a completion auditor; enable the Decisions role in Settings > Defaults or over the HTTP API; see docs/decide.md",
            ));
        }
        if matches!(action.as_str(), "set" | "edit") {
            let objective = text(&change, "objective").trim().to_owned();
            if objective.len() > 16 << 10 || (action == "set" && objective.is_empty()) {
                return Err(SessionError::invalid(
                    "a goal needs an objective of 1 to 16384 UTF-8 bytes",
                ));
            }
            change["objective"] = json!(objective);
        }
        if change["budget"].as_u64().is_some_and(|n| n > 100) {
            return Err(SessionError::invalid(
                "a goal budget cannot exceed 100 turns",
            ));
        }
        let input = prompt_input(&mut change, &action)?;
        let mut owner = lock(&self.inner);
        self.action(&owner, client)?;
        if repeats(&owner, &action, &change)?
            || input.as_deref().is_some_and(|id| owner.state.view.seen(id))
        {
            return Ok(());
        }
        if matches!(action.as_str(), "set" | "resume")
            && owner
                .state
                .view
                .planning
                .as_ref()
                .is_some_and(|p| p.enabled)
        {
            return Err(SessionError::conflict(
                "leave planning mode before starting a goal",
            ));
        }
        if action != "set" {
            change["id"] = json!(
                owner
                    .state
                    .view
                    .goal
                    .as_ref()
                    .ok_or_else(|| SessionError::conflict(
                        "the session has no goal to change; set one first"
                    ))?
                    .id
            );
        }
        if let Some(object) = change.as_object_mut() {
            object.remove("verdict");
            object.remove("reason");
        }
        if action == "pause" {
            change["reason"] = json!("You paused it");
        }
        self.append(
            &mut owner,
            "goal",
            "goal",
            change.clone(),
            AppendClass::Normal,
        )?;
        let prompt = match action.as_str() {
            // a set queues the person's objective as it was typed.
            "set" => Some((text(&change, "objective").to_owned(), "")),
            "resume" if owner.state.turn.is_none() && !owner.auditing => Some((
                format!(
                    "Resume working toward the goal: {}\n\nInspect the current state first; earlier turns may have done part of it. Verify completion before your final response.",
                    owner
                        .state
                        .view
                        .goal
                        .as_ref()
                        .expect("goal applied")
                        .objective
                ),
                ev_protocol::INPUT_FROM_GOAL,
            )),
            _ => None,
        };
        if let Some((prompt, from)) = prompt {
            self.queue_goal(&mut owner, prompt, &input.unwrap_or_else(new_id), from)?;
        }
        drop(owner);
        self.start_turn();
        Ok(())
    }
    /// Queue a goal's prompt; `from` names who wrote it, as on an input.
    fn queue_goal(&self, owner: &mut Inner, text: String, id: &str, from: &str) -> Result<()> {
        let mut input = json!({"id":id,"text":Value::String(text),"mode":"queue"});
        if !from.is_empty() {
            input["from"] = from.into();
        }
        self.append(owner, "input", "input", input, AppendClass::Normal)
    }
    fn pause_goal(&self, owner: &mut Inner, reason: &str) -> Result<()> {
        let Some(goal) = owner.state.view.goal.as_ref() else {
            return Ok(());
        };
        if goal.status != "working" {
            return Ok(());
        }
        self.append(
            owner,
            "goal",
            "goal",
            json!({"id":goal.id,"action":"pause","reason":reason}),
            AppendClass::Normal,
        )
    }
    pub(crate) fn pause_goal_after_panic(&self, owner: &mut Inner) -> Result<()> {
        self.pause_goal(
            owner,
            "The completion auditor failed internally; resume after checking its configuration",
        )
    }
    pub(crate) fn pause_goal_after_restart(&self, owner: &mut Inner) -> Result<()> {
        self.pause_goal(
            owner,
            "The server restarted; inspect the current state before resuming",
        )
    }
    #[expect(
        clippy::too_many_lines,
        reason = "the audit snapshot and stale-response guard are kept in one operation"
    )]
    pub(crate) fn after_turn(&self, cancel: &AtomicBool) {
        let (goal, events, turn, revision) = {
            let mut owner = lock(&self.inner);
            if owner.state.turn.is_some()
                || !owner.state.queue().is_empty()
                || owner
                    .state
                    .view
                    .delegations
                    .iter()
                    .any(|d| !d.paused && (!d.terminal() || !d.delivered))
                || owner.stopping
                || owner.broken.is_some()
            {
                return;
            }
            let Some(goal) = owner
                .state
                .view
                .goal
                .as_ref()
                .filter(|g| g.status == "working")
                .cloned()
            else {
                return;
            };
            let Some(end) = owner.state.ended.clone() else {
                return;
            };
            match text(&end, "status") {
                "interrupted" => {
                    let _ = self.pause_goal(&mut owner, "The turn was stopped");
                    return;
                }
                "error" => {
                    let _ = self.pause_goal(
                        &mut owner,
                        &format!("The turn failed: {}", text(&end, "error")),
                    );
                    return;
                }
                _ => {}
            }
            owner.auditing = true;
            self.summary_changed();
            (
                goal,
                owner.journal.lines().to_vec(),
                text(&end, "id").to_owned(),
                goal_revision(&owner),
            )
        };
        let _slot = match self.config.audit_budget.acquire(cancel) {
            Ok(slot) => slot,
            Err(error) => {
                let mut owner = lock(&self.inner);
                owner.auditing = false;
                self.summary_changed();
                let _ = self.pause_goal(&mut owner, &error.to_string());
                return;
            }
        };
        if self.config.auditor.is_none() {
            let policy = self.config.provider.store().resolve("decisions");
            let available = policy
                .is_ok_and(|(_, assignment)| self.config.audit_budget.claim(assignment.budget));
            if !available {
                let mut owner = lock(&self.inner);
                owner.auditing = false;
                self.summary_changed();
                let _ = self.pause_goal(
                    &mut owner,
                    "The completion auditor is disabled or its hourly budget is exhausted",
                );
                return;
            }
        }
        let events: Vec<Value> = events
            .iter()
            .map(|line| crate::journal::decode(line))
            .filter(|event| !crate::background::human_shell_event(event))
            .collect();
        let model = crate::timing::enter(crate::timing::Regime::Model);
        let result = if let Some(auditor) = &self.config.auditor {
            auditor.audit(&events, &goal, cancel)
        } else {
            ev_provider::audit::audit(&self.config.provider, &events, &goal, cancel)
                .map_err(|e| SessionError::unavailable(e.to_string()))
        };
        drop(model);
        let mut owner = lock(&self.inner);
        owner.auditing = false;
        self.summary_changed();
        self.changed.notify_all();
        if owner.stopping
            || owner.broken.is_some()
            || owner.state.turn.is_some()
            || !owner.state.queue().is_empty()
            || owner
                .state
                .view
                .goal
                .as_ref()
                .is_none_or(|g| g.id != goal.id || g.status != "working")
            || owner
                .state
                .ended
                .as_ref()
                .is_none_or(|e| text(e, "id") != turn)
        {
            return;
        }
        if goal_revision(&owner) != revision {
            let objective = owner
                .state
                .view
                .goal
                .as_ref()
                .map(|goal| goal.objective.clone())
                .unwrap_or_default();
            let _=self.queue_goal(&mut owner,format!("The goal changed while its earlier work was being reviewed. Work toward the current goal: {objective}. Inspect current state first and verify completion."),&new_id(),ev_protocol::INPUT_FROM_GOAL);
            return;
        }
        let mut verdict = match result {
            Ok(verdict) => verdict,
            Err(error) => {
                let _ = self.pause_goal(
                    &mut owner,
                    &format!("The completion auditor could not judge the turn: {error}"),
                );
                return;
            }
        };
        verdict.turn = turn;
        if let Err(error) = self.append(
            &mut owner,
            "goal",
            "goal",
            json!({"id":goal.id,"action":"audit","verdict":verdict}),
            AppendClass::Normal,
        ) {
            let _ = self.pause_goal(
                &mut owner,
                &format!("Could not record completion audit: {error}"),
            );
            return;
        }
        if owner
            .state
            .view
            .goal
            .as_ref()
            .is_some_and(|g| g.status == "working")
        {
            let objective = owner
                .state
                .view
                .goal
                .as_ref()
                .expect("working goal")
                .objective
                .clone();
            let prompt = format!(
                "An independent completion auditor reviewed your last turn: {}. Keep working toward the goal: {objective}\n\nInspect the current state and complete the remaining work the goal asks for. Keep its scope and permission rules. Do not repeat tool effects without checking their outcome. If you are blocked, report the concrete blocker. Verify completion before your final response.",
                verdict.reason
            );
            let _ = self.queue_goal(&mut owner, prompt, &new_id(), ev_protocol::INPUT_FROM_GOAL);
        }
    }
}

fn goal_revision(owner: &Inner) -> u64 {
    owner
        .journal
        .mentioning("\"goal\"")
        .rev()
        .find(|e| text(e, "type") == "goal" && text(&e["goal"], "action") != "audit")
        .and_then(|e| e["seq"].as_u64())
        .unwrap_or(0)
        .max(owner.state.view.goal.as_ref().map_or(0, |goal| goal.since))
}

/// The input a resume names for its prompt, so a repeat finds it queued.
fn prompt_input(change: &mut Value, action: &str) -> Result<Option<String>> {
    let input = change
        .as_object_mut()
        .and_then(|object| object.remove("input"))
        .and_then(|input| input.as_str().map(str::to_owned))
        .filter(|_| action == "resume");
    if let Some(input) = &input {
        validate_id(input)?;
    }
    Ok(input)
}
/// Whether `change` repeats what the session already did, as a retry after
/// a lost response does; it then succeeds without a second effect.
fn repeats(owner: &Inner, action: &str, change: &Value) -> Result<bool> {
    let goal = owner.state.view.goal.as_ref();
    match action {
        "set" => {
            let id = text(change, "id");
            let original = owner.journal.mentioning(id).find(|e| {
                text(e, "type") == "goal"
                    && text(&e["goal"], "id") == id
                    && text(&e["goal"], "action") == "set"
            });
            if let Some(original) = original {
                // compare the command, since edits and audits change the live goal.
                let original = Goal::set(&Deserialize::deserialize(&original["goal"])?, 0);
                let requested = Goal::set(&Deserialize::deserialize(change)?, 0);
                if original.objective == requested.objective && original.budget == requested.budget
                {
                    return Ok(true);
                }
                return Err(SessionError::conflict(
                    "this goal id was already used; set a new goal with a new id",
                ));
            }
            Ok(false)
        }
        // a goal that is already being worked on needs no second prompt;
        // one that stalled with nothing running still resumes.
        "resume" => Ok(goal
            .is_some_and(|goal| matches!(goal.status.as_str(), "working" | "auditing"))
            && (owner.state.turn.is_some() || owner.auditing || !owner.state.queue().is_empty())),
        "pause" => Ok(goal.is_some_and(|goal| goal.status == "paused")),
        "clear" => Ok(goal.is_none_or(|goal| goal.status == "cleared")),
        _ => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_input_starts_goal_revision_and_edits_advance_it() {
        let root = std::env::temp_dir().join(format!("ev-plan-goal-revision-{}", new_id()));
        let manager = crate::Manager::open(crate::Config::new(root.clone())).unwrap();
        let session = manager
            .create_raw(json!({"id":new_id(),"cwd":"/tmp","settings":{"provider":"codex","permissions":"ask"}}), Vec::new())
            .unwrap();
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "planning",
                "planning",
                json!({"enabled":true}),
                AppendClass::Normal,
            )
            .unwrap();
        session
            .append(
                &mut owner,
                "input",
                "input",
                json!({
                    "id":new_id(), "mode":"steer", "text":ev_protocol::IMPLEMENT_PLAN_TEXT,
                    "implementation":{"version":"v1","content":"# Accepted","goal":true}
                }),
                AppendClass::Normal,
            )
            .unwrap();
        let accepted = owner.state.last_seq;
        assert_eq!(goal_revision(&owner), accepted);
        let id = owner.state.view.goal.as_ref().unwrap().id.clone();
        session
            .append(
                &mut owner,
                "goal",
                "goal",
                json!({"id":id,"action":"audit","verdict":{"verdict":"not_done"}}),
                AppendClass::Normal,
            )
            .unwrap();
        assert_eq!(
            goal_revision(&owner),
            accepted,
            "an audit does not change the objective"
        );
        session
            .append(
                &mut owner,
                "goal",
                "goal",
                json!({"id":id,"action":"edit","objective":"new scope"}),
                AppendClass::Normal,
            )
            .unwrap();
        assert_eq!(goal_revision(&owner), owner.state.last_seq);
        assert!(goal_revision(&owner) > accepted);
        drop(owner);
        manager.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}
