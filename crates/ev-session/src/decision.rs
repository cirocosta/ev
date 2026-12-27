//! Compatibility for clients retrying historical decisions.

use crate::{Decision, Result, Session, SessionError, Value, lock, text};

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
        let owner = lock(&self.inner);
        self.admit_with_control(&owner, client, take_control)?;
        let Decision {
            approval, approved, ..
        } = decision;
        let matches = |e: &Value| {
            text(e, "type") == "decision"
                && text(&e["decision"], "approval") == approval
                && e["decision"]["approved"].as_bool() == Some(approved)
        };
        if owner
            .journal
            .mentioning("\"decision\"")
            .any(|e| matches(&e))
        {
            return Ok(());
        }
        Err(SessionError::conflict(
            "decision for an approval that does not wait",
        ))
    }
}
