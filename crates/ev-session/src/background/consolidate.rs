//! Bounded memory housekeeping. Sessions receive proposals, never silent edits.
use super::{
    AtomicBool, Background, ChronoDuration, Result, Session, SessionError, Value, json, lock,
    store_unavailable,
};
use ev_protocol::{Fact, model};
use ev_store::memory::{self, Proposal, Store};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{collections::BTreeMap, sync::Arc};

const INSTRUCTIONS: &str = include_str!("consolidate.txt");
const MIN_FACTS: usize = 4;
const WAIT_HOURS: i64 = 6;
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Plan {
    merge: Vec<Merge>,
    rewrite: Vec<Rewrite>,
    forget: Vec<Forget>,
    promote: Vec<Promote>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Merge {
    ids: Vec<String>,
    text: String,
    reason: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rewrite {
    id: String,
    text: String,
    reason: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Forget {
    id: String,
    reason: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Promote {
    id: String,
    level: String,
    reason: String,
}
#[derive(Default, Serialize)]
struct Summary {
    merged: usize,
    rewritten: usize,
    proposed: usize,
    skipped: usize,
    /// What the run's model call spent.
    usage: model::Usage,
}
struct Scope {
    target: String,
    marker: String,
    facts: Vec<Fact>,
    context: Vec<Fact>,
    session: Option<Arc<Session>>,
    project: String,
}
impl Scope {
    fn new(
        target: String,
        facts: Vec<Fact>,
        context: Vec<Fact>,
        session: Option<Arc<Session>>,
        project: String,
    ) -> Result<Self> {
        let mut digest = Sha256::new();
        digest.update(serde_json::to_vec(&facts)?);
        digest.update(serde_json::to_vec(&context)?);
        Ok(Self {
            target,
            marker: format!("{:x}", digest.finalize()),
            facts,
            context,
            session,
            project,
        })
    }
    fn prompt(&self) -> Result<String> {
        let value = json!({"facts":self.facts,"context_for_reference_only":self.context,"session_scope":self.session.is_some()});
        let encoded = serde_json::to_string(&value)?;
        if encoded.len() > 1 << 20 {
            return Err(SessionError::conflict(
                "memory scope exceeds the consolidation input limit",
            ));
        }
        Ok(encoded)
    }
    fn current(&self, store: &Store, fact: &Fact) -> Result<bool> {
        if let Some(session) = &self.session {
            return Ok(session
                .memory_facts(false)
                .iter()
                .any(|current| current == fact));
        }
        Ok(store.get(&fact.id).map_err(store_unavailable)?.as_ref() == Some(fact))
    }
}
impl Background {
    pub(super) fn tick_consolidation(&self, cancel: &AtomicBool) -> Result<()> {
        let Some(store) = &self.manager.config.memory else {
            return Ok(());
        };
        if !self.policy("background")?.0 {
            return Ok(());
        }
        for scope in self.consolidation_scopes(store)? {
            self.check_cancel(cancel)?;
            if !self.policy("background")?.0 {
                break;
            }
            let previous = self
                .results
                .get("consolidate", &scope.target)
                .map_err(store_unavailable)?;
            if previous.as_ref().is_some_and(|previous| {
                if previous.marker == scope.marker && previous.error.is_empty() {
                    return true;
                }
                let wait = if previous.error.is_empty() {
                    ChronoDuration::hours(WAIT_HOURS)
                } else {
                    ChronoDuration::from_std(self.config.retry).unwrap_or(ChronoDuration::MAX)
                };
                self.now().signed_duration_since(previous.time) < wait
            }) {
                continue;
            }
            let result = self.consolidate_scope(store, &scope, cancel);
            if self.cancelled(cancel) {
                return self.check_cancel(cancel);
            }
            let enabled = self.policy("background")?.0;
            if !enabled && result.is_err() {
                break;
            }
            // a run that ended after the role went off applied nothing, but
            // its call was made. keep what it spent, under no marker, so
            // that the same facts are examined again.
            let marker = if enabled { scope.marker.as_str() } else { "" };
            self.save_result(
                "consolidate",
                &scope.target,
                marker,
                previous.as_ref(),
                result,
            )?;
            if !enabled {
                break;
            }
        }
        Ok(())
    }
    fn consolidation_scopes(&self, store: &Store) -> Result<Vec<Scope>> {
        let mut scopes = Vec::new();
        let machine = store
            .facts("machine", "", false)
            .map_err(store_unavailable)?;
        if machine.len() >= MIN_FACTS {
            scopes.push(Scope::new(
                "machine".into(),
                machine.clone(),
                Vec::new(),
                None,
                String::new(),
            )?);
        }
        for key in store.digests().map_err(store_unavailable)?.keys() {
            if store.steward(key).map_err(store_unavailable)? != store.machine() {
                continue;
            }
            let facts = store
                .facts("project", key, false)
                .map_err(store_unavailable)?;
            if facts.len() >= MIN_FACTS {
                let target = format!("project-{:x}", Sha256::digest(key.as_bytes()));
                scopes.push(Scope::new(target, facts, Vec::new(), None, key.clone())?);
            }
        }
        let sessions = lock(&self.manager.sessions)
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for session in sessions {
            let facts = session.memory_facts(false);
            if facts.is_empty() {
                continue;
            }
            let project = session.project();
            let mut context = machine.clone();
            if !project.is_empty() {
                context.extend(
                    store
                        .facts("project", &project, false)
                        .map_err(store_unavailable)?,
                );
            }
            let id = session.id();
            scopes.push(Scope::new(
                format!("session-{id}"),
                facts,
                context,
                Some(session),
                project,
            )?);
        }
        Ok(scopes)
    }
    fn consolidate_scope(
        &self,
        store: &Store,
        scope: &Scope,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        store.check_writable().map_err(store_unavailable)?;
        let request = ev_provider::Request {
            session: format!("consolidate/{}", scope.target),
            instructions: ev_tools::codemode::prompt_text(
                self.manager.config.prompt_lab.as_deref(),
                "consolidate.txt",
                INSTRUCTIONS,
            )
            .into_owned(),
            messages: vec![Arc::new(model::Message {
                role: "user".into(),
                text: scope.prompt()?,
                ..Default::default()
            })],
            single_attempt: true,
            ..Default::default()
        };
        let provider = self.background_provider(cancel)?;
        self.spend()?;
        let response = self.complete_bounded(provider.as_ref(), &request, cancel)?;
        let message = response.message;
        if message.role != "assistant"
            || !message.tool_calls.is_empty()
            || !message.tool_call_id.is_empty()
            || !message.attachments.is_empty()
            || message.text.len() > 64 << 10
        {
            return Err(SessionError::invalid(
                "consolidation must return bounded tool-free JSON",
            ));
        }
        let plan = parse_plan(&message.text)?;
        self.check_cancel(cancel)?;
        let mut summary = if self.policy("background")?.0 {
            apply_plan(store, scope, plan)?
        } else {
            Summary::default()
        };
        // the call is paid for whether or not its plan applies.
        summary.usage = response.usage;
        Ok(json!(summary))
    }
}
fn parse_plan(text: &str) -> Result<Plan> {
    let start = text
        .find('{')
        .ok_or_else(|| SessionError::invalid("no consolidation object in the model reply"))?;
    let end = text
        .rfind('}')
        .ok_or_else(|| SessionError::invalid("no consolidation object in the model reply"))?;
    let plan: Plan = serde_json::from_str(&text[start..=end])
        .map_err(|error| SessionError::invalid(format!("invalid consolidation JSON: {error}")))?;
    if plan.merge.len() + plan.rewrite.len() + plan.forget.len() + plan.promote.len() > 64 {
        return Err(SessionError::invalid(
            "consolidation permits at most64 operations",
        ));
    }
    Ok(plan)
}
fn apply_plan(store: &Store, scope: &Scope, plan: Plan) -> Result<Summary> {
    let facts = scope
        .facts
        .iter()
        .map(|fact| (&fact.id, fact))
        .collect::<BTreeMap<_, _>>();
    let mut summary = Summary::default();
    if scope.session.is_none() {
        apply_store_changes(store, &facts, plan.merge, plan.rewrite, &mut summary)?;
    }
    for forget in plan.forget {
        let Some(fact) = facts.get(&forget.id) else {
            summary.skipped += 1;
            continue;
        };
        if fact.pinned || !scope.current(store, fact)? {
            summary.skipped += 1;
            continue;
        }
        let proposal = Proposal {
            kind: "forget".into(),
            fact: fact.id.clone(),
            session: scope
                .session
                .as_ref()
                .map_or_else(String::new, |session| session.id()),
            level: fact.level.clone(),
            scope: fact.scope.clone(),
            text: fact.text.clone(),
            reason: forget.reason,
            ..Proposal::default()
        };
        record_proposal(store, proposal, &mut summary)?;
    }
    for promote in plan.promote {
        let Some(fact) = facts.get(&promote.id) else {
            summary.skipped += 1;
            continue;
        };
        let Some(session) = &scope.session else {
            summary.skipped += 1;
            continue;
        };
        if !scope.current(store, fact)?
            || !matches!(promote.level.as_str(), "machine" | "project")
            || promote.level == "project" && scope.project.is_empty()
        {
            summary.skipped += 1;
            continue;
        }
        let target = if promote.level == "project" {
            scope.project.clone()
        } else {
            String::new()
        };
        if scope.context.iter().any(|known| {
            known.level == promote.level
                && known.scope == target
                && memory::similar(&known.text, &fact.text)
        }) {
            summary.skipped += 1;
            continue;
        }
        let proposal = Proposal {
            kind: "promote".into(),
            fact: fact.id.clone(),
            session: session.id(),
            level: promote.level,
            scope: target,
            text: fact.text.clone(),
            reason: promote.reason,
            ..Proposal::default()
        };
        record_proposal(store, proposal, &mut summary)?;
    }
    Ok(summary)
}
fn apply_store_changes(
    store: &Store,
    facts: &BTreeMap<&String, &Fact>,
    merges: Vec<Merge>,
    rewrites: Vec<Rewrite>,
    summary: &mut Summary,
) -> Result<()> {
    for merge in merges {
        let expected = merge
            .ids
            .iter()
            .filter_map(|id| facts.get(id).copied().cloned())
            .collect::<Vec<_>>();
        if expected.len() != merge.ids.len() {
            summary.skipped += 1;
            continue;
        }
        match store.merge_if_current(&expected, &merge.text, &merge.reason) {
            Ok(true) => summary.merged += 1,
            Ok(false) | Err(ev_store::Error::Invalid(_) | ev_store::Error::Conflict(_)) => {
                summary.skipped += 1;
            }
            Err(error) => return Err(store_unavailable(error)),
        }
    }
    for rewrite in rewrites {
        let Some(fact) = facts.get(&rewrite.id) else {
            summary.skipped += 1;
            continue;
        };
        match store.rewrite_if_current(fact, &rewrite.text, &rewrite.reason) {
            Ok(true) => summary.rewritten += 1,
            Ok(false) | Err(ev_store::Error::Invalid(_) | ev_store::Error::Conflict(_)) => {
                summary.skipped += 1;
            }
            Err(error) => return Err(store_unavailable(error)),
        }
    }
    Ok(())
}
fn record_proposal(store: &Store, proposal: Proposal, summary: &mut Summary) -> Result<()> {
    match store.propose(proposal) {
        Ok((_, true)) => summary.proposed += 1,
        Ok((_, false)) | Err(ev_store::Error::Invalid(_) | ev_store::Error::Conflict(_)) => {
            summary.skipped += 1;
        }
        Err(error) => return Err(store_unavailable(error)),
    }
    Ok(())
}

#[cfg(test)]
mod tests;
