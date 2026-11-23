use super::{Inner, Ordering, Store, new_id, valid_id};
use crate::{Error, Result, fs, invalid};
use chrono::Utc;
use ev_protocol::Time;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Proposal {
    pub id: String,
    pub kind: String,
    pub fact: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub session: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub level: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub scope: String,
    pub text: String,
    pub reason: String,
    pub created: Option<Time>,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decided: Option<Time>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub by: String,
}
impl Inner {
    /// Whether a proposal still quotes its fact's text. An edit closes an
    /// open proposal: nobody proposed anything about the new text. A
    /// session keeps its own facts, so whoever lists proposals compares
    /// those with the session.
    fn quotes_fact(&self, proposal: &Proposal) -> bool {
        !proposal.session.is_empty()
            || self
                .latest
                .get(&proposal.fact)
                .is_none_or(|index| self.versions()[*index].fact.text == proposal.text)
    }
}
impl Store {
    pub fn propose(&self, mut proposal: Proposal) -> Result<(Proposal, bool)> {
        if !["promote", "forget"].contains(&proposal.kind.as_str()) || !valid_id(&proposal.fact) {
            return Err(invalid(
                "proposal requires a fact and promote or forget kind",
            ));
        }
        super::check_text(&proposal.text)?;
        if proposal.reason.chars().count() > 300 || super::secret(&proposal.reason).is_some() {
            return Err(invalid("proposal reason is too long or contains a secret"));
        }
        let mut inner = self.lock()?;
        if let Some(old) = inner.proposals.iter().find(|old| {
            old.fact == proposal.fact
                && old.kind == proposal.kind
                && old.level == proposal.level
                && old.status != "accepted"
                // an open proposal about an older text is closed.
                && (old.status != "open" || old.text == proposal.text)
        }) {
            return Ok((old.clone(), false));
        }
        proposal.id = new_id()?;
        proposal.created = Some(Utc::now().fixed_offset());
        proposal.status = "open".into();
        self.append_proposal(&proposal)?;
        inner.proposals.push(proposal.clone());
        inner.proposed += 1;
        Ok((proposal, true))
    }
    /// Moves whenever the open proposals may have changed.
    pub fn proposals_version(&self) -> Result<u64> {
        Ok(self.lock()?.proposed + self.session_writes.load(Ordering::Acquire))
    }
    /// A session wrote one of its facts, which may close a proposal that
    /// quotes the text it replaced. Takes no lock: the session calls this
    /// while it holds its own.
    pub fn session_fact_written(&self) {
        self.session_writes.fetch_add(1, Ordering::AcqRel);
    }
    pub fn proposals(&self) -> Result<Vec<Proposal>> {
        let inner = self.lock()?;
        Ok(inner
            .proposals
            .iter()
            .filter(|proposal| proposal.status == "open" && inner.quotes_fact(proposal))
            .cloned()
            .collect())
    }
    pub fn proposal(&self, id: &str) -> Result<Option<Proposal>> {
        Ok(self
            .lock()?
            .proposals
            .iter()
            .find(|proposal| proposal.id == id)
            .cloned())
    }
    /// Apply an accepted change to its owner first. Deciding only records the
    /// user's resolution and cannot substitute for the durable fact mutation.
    pub fn decide(&self, id: &str, accept: bool, by: &str) -> Result<Proposal> {
        let mut inner = self.lock()?;
        let index = inner
            .proposals
            .iter()
            .position(|proposal| proposal.id == id && proposal.status == "open")
            .ok_or_else(|| Error::NotFound("no open proposal".into()))?;
        let mut proposal = inner.proposals[index].clone();
        proposal.status = if accept { "accepted" } else { "rejected" }.into();
        proposal.decided = Some(Utc::now().fixed_offset());
        proposal.by = by.into();
        self.append_proposal(&proposal)?;
        inner.proposals[index] = proposal.clone();
        inner.proposed += 1;
        Ok(proposal)
    }
    fn append_proposal(&self, proposal: &Proposal) -> Result<()> {
        let mut bytes = serde_json::to_vec(proposal)?;
        bytes.push(b'\n');
        fs::append(&self.directory.join("proposals.jsonl"), &bytes)
    }
}
