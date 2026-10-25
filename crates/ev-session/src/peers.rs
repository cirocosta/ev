//! Passive peer projections and non-waking mail receipt and delivery.
//!
//! Reads fold committed records without loading, recovering, or claiming a
//! session. Receipt appends one `mail` event and never schedules a turn; an
//! already running turn delivers mail at its next steering boundary.
use crate::journal::{AppendClass, Journal};
use crate::{
    ErrorCode, Inner, Manager, Result, Session, SessionError, Value, json, lock, now, summarize,
    text, validate_id,
};
use ev_protocol::authority::AuthoritativeState;
use ev_protocol::peer::{
    MAX_PAGE, MAX_PAGE_BYTES, MAX_RECORD_TEXT, Mail, MailReceipt, PeerAddress, PeerEdge, PeerList,
    PeerPage, PeerRecord, PeerSummary,
};
use std::fmt::Write as _;
use std::sync::{Arc, atomic::Ordering};

mod policy;
#[cfg(test)]
mod tests;
mod tools;

/// Delegation edges a single-session page carries; older ones fail closed.
pub(crate) const MAX_EDGES: usize = 128;
/// Mail one steering boundary delivers.
const DELIVERY_COUNT: usize = 20;
const DELIVERY_BYTES: usize = 64 << 10;
/// Mail delivered into one turn. Each delivery can extend a running turn, so
/// two sessions answering each other would otherwise never stop; later mail
/// waits, visible to `session_attention`, for the next turn.
const TURN_MAIL: usize = 20;

/// The name other machines use for this server; empty without discovery.
pub(crate) fn machine_name(config: &crate::Config) -> String {
    config
        .machine
        .as_ref()
        .map(|machine| machine())
        .unwrap_or_default()
}

/// Whether two normalized addresses name the same session through the
/// same route. Route names compare without case, as discovery does.
pub(crate) fn same_address(a: &PeerAddress, b: &PeerAddress) -> bool {
    a.session == b.session && a.machine.eq_ignore_ascii_case(&b.machine)
}

/// The sessions of a task tree. Children cannot start children, so a tree is
/// one root and its delegations, with routes relative to this server.
#[derive(Clone)]
pub(crate) struct Tree {
    pub root: PeerAddress,
    pub members: Vec<PeerAddress>,
    pub verified: bool,
    pub note: String,
}
impl Tree {
    pub fn contains(&self, address: &PeerAddress) -> bool {
        self.members
            .iter()
            .any(|member| same_address(member, address))
    }
}

impl Manager {
    /// Reads committed state without loading or recovering an unloaded session.
    fn passive<T>(
        &self,
        id: &str,
        read: impl FnOnce(&AuthoritativeState, &[Arc<Value>]) -> T,
    ) -> Result<T> {
        validate_id(id)?;
        if let Some(session) = lock(&self.sessions).get(id).cloned() {
            let owner = lock(&session.inner);
            if owner.state.delete.is_some() {
                return Err(SessionError::not_found());
            }
            // journal records exclude a write whose durability is uncertain.
            return Ok(read(&owner.state, &owner.journal.records));
        }
        if !self.path(id).is_file() {
            return Err(SessionError::not_found());
        }
        let mut records = Vec::new();
        let mut state = AuthoritativeState::default();
        Journal::fold(&self.path(id), |event| {
            let event = Arc::new(event);
            state
                .apply_shared(&event)
                .map_err(|e| SessionError::invalid(e.to_string()))?;
            records.push(event);
            Ok(())
        })?;
        // companions keep their journals outside the session directory.
        if text(&state.session, "id") != id || state.delete.is_some() {
            return Err(SessionError::not_found());
        }
        Ok(read(&state, &records))
    }

    /// One session's summary, delegation edges, and public records after
    /// `after`. `limit` 0 returns the summary only.
    pub fn peer_page(&self, id: &str, after: u64, limit: usize) -> Result<PeerPage> {
        if limit > MAX_PAGE {
            return Err(SessionError::invalid(format!(
                "limit must be 0 to {MAX_PAGE}"
            )));
        }
        let machine = machine_name(&self.config);
        self.passive(id, |state, records| {
            let (records, next_after, has_more) = project(records, after, limit);
            PeerPage {
                machine,
                session: summary(state, true),
                records,
                next_after,
                has_more,
            }
        })
    }

    /// Summaries in stable ID order from listing offset `after`.
    pub fn peer_list(&self, after: u64, limit: usize) -> Result<PeerList> {
        if !(1..=MAX_PAGE).contains(&limit) {
            return Err(SessionError::invalid(format!(
                "limit must be 1 to {MAX_PAGE}"
            )));
        }
        let mut infos = self.list()?;
        infos.sort_by(|a, b| text(a, "id").cmp(text(b, "id")));
        let start = usize::try_from(after)
            .unwrap_or(usize::MAX)
            .min(infos.len());
        let mut sessions = Vec::new();
        let mut bytes = 0;
        for info in &infos[start..] {
            let peer = info_summary(info);
            let size = serde_json::to_vec(&peer)?.len();
            if sessions.len() == limit || (!sessions.is_empty() && bytes + size > MAX_PAGE_BYTES) {
                break;
            }
            bytes += size;
            sessions.push(peer);
        }
        let next = start + sessions.len();
        Ok(PeerList {
            machine: machine_name(&self.config),
            sessions,
            next_after: next as u64,
            has_more: next < infos.len(),
        })
    }

    /// Durably accepts one recipient's mail without loading, recovering,
    /// claiming, or waking it. A retry of the same envelope is a duplicate.
    pub fn receive_mail(&self, mail: &Mail) -> Result<MailReceipt> {
        mail.check().map_err(SessionError::invalid)?;
        let id = mail.to.session.as_str();
        validate_id(id)?;
        let loaded = lock(&self.sessions).get(id).cloned();
        if let Some(session) = loaded {
            return session.receive_mail(mail);
        }
        let operation = lock(&self.operations);
        if self.stopped.load(Ordering::Acquire) {
            return Err(SessionError::closed());
        }
        let loaded = lock(&self.sessions).get(id).cloned();
        if let Some(session) = loaded {
            drop(operation);
            return session.receive_mail(mail);
        }
        if !self.path(id).is_file() {
            return Err(SessionError::not_found());
        }
        // the operation fence keeps loading and lifecycle work out while the
        // journal's writer lock is held; recovery stays with the next load.
        // another writer holds the journal; nothing was written, so a retry is safe.
        let mut journal = Journal::open(&self.path(id)).map_err(|error| {
            if error.code == ErrorCode::Conflict {
                SessionError::unavailable(format!(
                    "the recipient journal is busy; retry with the same key: {error}"
                ))
            } else {
                error
            }
        })?;
        let mut state = AuthoritativeState::default();
        for event in &journal.records {
            state
                .apply_shared(event)
                .map_err(|e| SessionError::invalid(e.to_string()))?;
        }
        if text(&state.session, "id") != id {
            return Err(SessionError::not_found());
        }
        if let Some(receipt) = duplicate(&state, mail)? {
            return Ok(receipt);
        }
        admissible(&state)?;
        let event = json!({"seq":state.last_seq+1,"time":now(),"type":"mail","mail":mail});
        state
            .validate_event(&event)
            .map_err(|e| SessionError::invalid(e.to_string()))?;
        if let Err(error) = journal.append(event, AppendClass::Normal) {
            return Err(if error.code == ErrorCode::Conflict {
                error
            } else {
                SessionError::unavailable(format!(
                    "the mail write is uncertain; retry with the same key: {error}"
                ))
            });
        }
        journal.close()?;
        drop(journal);
        drop(operation);
        if let Some(callback) = &self.config.changed {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| callback(id, "mail")));
        }
        Ok(MailReceipt {
            id: mail.id.clone(),
            duplicate: false,
        })
    }
}

impl Session {
    pub(crate) fn receive_mail(&self, mail: &Mail) -> Result<MailReceipt> {
        let mut owner = lock(&self.inner);
        if let Some(receipt) = duplicate(&owner.state, mail)? {
            return Ok(receipt);
        }
        if owner.broken.is_some() {
            return Err(SessionError::unavailable(
                "the recipient journal awaits recovery from an uncertain write; retry with the same key",
            ));
        }
        if owner.stopping {
            return Err(SessionError::closed());
        }
        admissible(&owner.state)?;
        // no turn starts here: mail waits for a boundary of independent work.
        self.append(&mut owner, "mail", "mail", json!(mail), AppendClass::Normal)?;
        Ok(MailReceipt {
            id: mail.id.clone(),
            duplicate: false,
        })
    }

    /// Delivers one bounded batch at a steering boundary of a running turn.
    pub(crate) fn deliver_mail(&self, owner: &mut Inner) -> Result<bool> {
        // counting this turn's deliveries scans its messages; skip it at
        // the usual boundary, where nothing waits.
        if owner.state.pending_mail().next().is_none() {
            return Ok(false);
        }
        let mut bytes = 0;
        let mut batch = Vec::new();
        let room = TURN_MAIL.saturating_sub(owner.state.turn_mail_deliveries());
        for mail in owner.state.pending_mail() {
            let context = mail.context();
            if batch.len() == DELIVERY_COUNT.min(room)
                || (!batch.is_empty() && bytes + context.len() > DELIVERY_BYTES)
            {
                break;
            }
            bytes += context.len();
            batch.push((mail.id.clone(), context));
        }
        for (id, context) in &batch {
            self.append(
                owner,
                "message",
                "message",
                json!({"role":"user","mail":id,"text":context}),
                AppendClass::Normal,
            )?;
        }
        Ok(!batch.is_empty())
    }
}

fn duplicate(state: &AuthoritativeState, mail: &Mail) -> Result<Option<MailReceipt>> {
    match state
        .inbox
        .iter()
        .find(|inbound| inbound.mail.id == mail.id)
    {
        None => Ok(None),
        Some(inbound) if inbound.mail.same_content(mail) => Ok(Some(MailReceipt {
            id: mail.id.clone(),
            duplicate: true,
        })),
        Some(_) => Err(SessionError::conflict(
            "this mail key was already accepted with different content; use a new key",
        )),
    }
}

fn admissible(state: &AuthoritativeState) -> Result<()> {
    if state.closed || state.archive.is_some() || state.delete.is_some() {
        return Err(SessionError::closed());
    }
    if state.session["aside"].is_object() {
        return Err(SessionError::invalid(
            "side conversations do not accept mail",
        ));
    }
    if state.inbox.len() >= ev_protocol::peer::MAX_RECEIPTS {
        return Err(SessionError::conflict(
            "the recipient reached its mail receipt limit",
        ));
    }
    Ok(())
}

pub(crate) fn summary(state: &AuthoritativeState, edges: bool) -> PeerSummary {
    let mut peer = info_summary(&summarize(state, "", 0, "", false));
    if edges {
        let delegations = &state.view.delegations;
        peer.children = delegations[delegations.len().saturating_sub(MAX_EDGES)..]
            .iter()
            .map(|d| PeerEdge {
                session: d.child.clone(),
                call: d.call.clone(),
                machine: d.machine.clone(),
            })
            .collect();
    }
    peer
}

fn info_summary(info: &Value) -> PeerSummary {
    let edited = text(&info["meta"]["title"], "text");
    PeerSummary {
        machine: String::new(),
        session: text(info, "id").into(),
        title: ev_tools::cap_at(
            if edited.is_empty() {
                text(info, "title")
            } else {
                edited
            },
            512,
        ),
        cwd: ev_tools::cap_at(text(info, "cwd"), 2048),
        status: text(info, "status").into(),
        parent: serde_json::from_value(info["parent"].clone())
            .ok()
            .flatten(),
        updated: text(info, "updated").into(),
        last_seq: info["last_seq"].as_u64().unwrap_or_default(),
        approval: info["approval"].is_object(),
        question: info["question"].is_object(),
        children: Vec::new(),
    }
}

/// Public records after `after`, bounded by count and encoded bytes. The
/// cursor also passes events that have no public projection.
fn project(records: &[Arc<Value>], after: u64, limit: usize) -> (Vec<PeerRecord>, u64, bool) {
    let start = usize::try_from(after)
        .unwrap_or(usize::MAX)
        .min(records.len());
    let mut page = Vec::new();
    let mut next = after;
    let mut bytes = 0;
    if limit == 0 {
        return (page, next, start < records.len());
    }
    for (index, event) in records.iter().enumerate().skip(start) {
        let seq = event["seq"].as_u64().unwrap_or_default();
        if seq <= after {
            continue;
        }
        if let Some(record) = public_record(records, index) {
            let size = serde_json::to_vec(&record).map_or(usize::MAX, |b| b.len());
            if page.len() == limit || (!page.is_empty() && bytes + size > MAX_PAGE_BYTES) {
                return (page, next, true);
            }
            bytes += size;
            page.push(record);
        }
        next = seq;
    }
    (page, next, false)
}

/// The public projection of one message event, without replay, arguments,
/// facts, or attachment bytes.
pub(crate) fn public_record(records: &[Arc<Value>], index: usize) -> Option<PeerRecord> {
    let event = &records[index];
    if text(event, "type") != "message" {
        return None;
    }
    let m = &event["message"];
    let role = text(m, "role");
    let mut body = text(m, "text").to_owned();
    let mut tool = String::new();
    match role {
        "user" | "assistant" => {}
        "tool" => tool = tool_name(records, index, text(m, "tool_call_id")),
        _ => return None,
    }
    if role == "assistant" && body.is_empty() {
        let names: Vec<_> = m["tool_calls"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|call| text(call, "name"))
            .collect();
        body = format!("tool calls: {}", names.join(", "));
    }
    let attachments = m["attachments"].as_array().map_or(0, Vec::len);
    if attachments > 0 {
        let _ = write!(body, "\n[{attachments} attachments not shared]");
    }
    let mut record = PeerRecord {
        seq: event["seq"].as_u64().unwrap_or_default(),
        time: text(event, "time").into(),
        role: role.into(),
        origin: origin(m).into(),
        tool: ev_tools::cap_at(&tool, 128),
        truncated: body.len() > MAX_RECORD_TEXT,
        text: ev_tools::cap_at(&body, MAX_RECORD_TEXT),
        failed: m["failed"].as_bool().unwrap_or_default(),
        digest: String::new(),
    };
    record.digest = record.compute_digest();
    Some(record)
}

/// Where a recorded message came from, so a reader can tell people apart
/// from generated context and peer data.
pub(crate) fn origin(m: &Value) -> &'static str {
    match text(m, "role") {
        "assistant" => "assistant",
        "tool" => "tool",
        _ if !text(m, "mail").is_empty() => "peer",
        _ if !text(m, "delegation").is_empty() => "child_result",
        _ if m["memory"].is_object() || text(m, "text").starts_with(ev_protocol::MEMORY_HEADER) => {
            "memory"
        }
        _ if !text(m, "skill").is_empty() => "skill",
        _ if m["planning"] == true => "planning",
        _ if m["voice"] == true => "voice",
        _ if !text(m, "input").is_empty() => "human",
        _ => "generated",
    }
}

fn tool_name(records: &[Arc<Value>], index: usize, call: &str) -> String {
    // a result follows its call within the same turn.
    for event in records[..index].iter().rev() {
        if text(event, "type") == "turn.start" {
            break;
        }
        if let Some(found) = event["message"]["tool_calls"]
            .as_array()
            .and_then(|calls| calls.iter().find(|c| text(c, "id") == call))
        {
            return text(found, "name").into();
        }
    }
    String::new()
}
