//! Admit and record local and delegated approval decisions.

use crate::{
    AppendClass, Decision, RemoteHandle, Result, Session, SessionError, Value, lock,
    remote_children, text,
};

impl Session {
    pub fn decide(&self, client: &str, decision: Decision) -> Result<()> {
        self.decide_with_control(client, decision, false)
    }
    pub fn decide_with_control(
        &self,
        client: &str,
        decision: Decision,
        take_control: bool,
    ) -> Result<()> {
        self.decide_with_review(client, decision, take_control, None)
    }
    /// Exact-review approvals require the controller to confirm the full effect.
    /// Old clients can still deny without approving anything unseen.
    pub fn decide_with_review(
        &self,
        client: &str,
        decision: Decision,
        take_control: bool,
        reviewed_effect: Option<&str>,
    ) -> Result<()> {
        let mut owner = lock(&self.inner);
        let transfer = self.admit_with_control(&owner, client, take_control)?;
        let is_pending = |approval: &&Value| text(approval, "id") == decision.approval;
        if !take_control && owner.broken.is_some() {
            // an unreviewed request must not settle an uncertain decision.
            if let Some(approval) = owner.state.approval.as_ref().filter(is_pending) {
                Self::check_decision_review(approval, decision.approved, false, reviewed_effect)?;
            }
            self.repair_storage(&mut owner)?;
        }
        let matches = |e: &Value| {
            text(e, "type") == "decision"
                && text(&e["decision"], "approval") == decision.approval
                && e["decision"]["approved"].as_bool() == Some(decision.approved)
        };
        let Some(approval) = owner.state.approval.as_ref().filter(is_pending) else {
            if owner
                .journal
                .mentioning("\"decision\"")
                .any(|e| matches(&e))
            {
                return Ok(());
            }
            return Err(SessionError::conflict(
                "decision for an approval that does not wait",
            ));
        };
        Self::check_decision_review(approval, decision.approved, take_control, reviewed_effect)?;
        if take_control && owner.broken.is_some() {
            let other_pending = owner.state.question.is_some();
            return self.repair_blocking_reply(&mut owner, other_pending, matches);
        }
        let delegated = text(approval, "delegation").to_owned();
        if transfer && !delegated.is_empty() {
            return Err(SessionError::conflict(
                "take control explicitly before deciding a delegated approval",
            ));
        }
        let machine = owner
            .state
            .view
            .delegations()
            .iter()
            .find(|d| d.child == delegated)
            .map(|d| d.machine.clone())
            .unwrap_or_default();
        if !delegated.is_empty() {
            owner.forwarding = true;
            drop(owner);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if machine.is_empty() {
                    self.manager()?
                        .get(&delegated)?
                        .decide("parent", decision.clone())
                } else {
                    let remote =
                        self.config.remote_children.as_ref().ok_or_else(|| {
                            SessionError::unavailable("remote transport unavailable")
                        })?;
                    let handle = RemoteHandle {
                        machine,
                        session: delegated.clone(),
                        client: remote_children::parent_client(&delegated),
                    };
                    remote.decide(&handle, decision.clone(), self.observer_cancel.flag())
                }
            }))
            .map_err(|_| SessionError::unavailable("delegated decision failed internally"))
            .and_then(|result| result);
            owner = lock(&self.inner);
            owner.forwarding = false;
            self.changed.notify_all();
            result?;
            if owner
                .state
                .approval
                .as_ref()
                .is_none_or(|approval| text(approval, "id") != decision.approval)
            {
                return Ok(());
            }
        }
        let approved = decision.approved;
        self.append(
            &mut owner,
            "decision",
            "decision",
            serde_json::to_value(decision)?,
            AppendClass::Normal,
        )?;
        if delegated.is_empty() {
            owner.decision = Some(approved);
        }
        if transfer {
            self.claim_locked(&mut owner, client);
        }
        self.changed.notify_all();
        Ok(())
    }
    fn check_decision_review(
        approval: &Value,
        approved: bool,
        take_control: bool,
        reviewed_effect: Option<&str>,
    ) -> Result<()> {
        if matches!(
            text(approval, "tool"),
            ev_protocol::REQUEST_GOAL_TOOL | ev_protocol::REQUEST_PLAN_MODE_TOOL
        ) {
            if take_control {
                return Err(SessionError::conflict("this approval cannot take control"));
            }
            let effect = text(approval, "effect");
            if approved && (effect.is_empty() || reviewed_effect != Some(effect)) {
                return Err(SessionError::conflict(
                    "confirm the full proposal before approving",
                ));
            }
        }
        Ok(())
    }
}
