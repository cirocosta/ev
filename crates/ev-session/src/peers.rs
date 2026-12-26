//! Passive peer projections and non-waking mail receipt and delivery.
//!
//! Reads fold committed records without loading, recovering, or claiming a
//! session. Receipt appends one `mail` event and never schedules a turn; an
//! already running turn delivers mail at its next steering boundary.
use crate::catalog::FileKey;
use crate::journal::{AppendClass, Journal, decode};
use crate::{
    ErrorCode, Inner, Manager, Result, Session, SessionError, Value, json, lock, now,
    summarize_durable, text, validate_id,
};
use bytes::Bytes;
use ev_protocol::authority::AuthoritativeState;
use ev_protocol::coordination::CoordinationIdentity;
use ev_protocol::peer::{
    MAX_PAGE, MAX_PAGE_BYTES, MAX_RECORD_TEXT, Mail, MailReceipt, PeerAddress, PeerEdge, PeerList,
    PeerPage, PeerRecord, PeerSummary,
};
use std::fmt::Write as _;
use std::sync::atomic::Ordering;

mod inspect;
mod policy;
pub(crate) use policy::{
    allow_delegated_archive, allow_delegated_metadata, allow_delegated_submit,
};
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

/// Passively verified members of a task tree, with routes relative to this server.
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

/// What passive reads folded from unloaded journals, by session id, with
/// the journal stamp each came from: paging through an unloaded session
/// folds its journal once, not once a page. A changed journal has
/// another stamp and is folded again.
#[derive(Default)]
pub(crate) struct Passive {
    state: std::sync::Mutex<Folds>,
    landed: std::sync::Condvar,
}

enum FoldLookup<'a> {
    Kept(std::sync::Arc<Folded>),
    Read(FoldFlight<'a>),
    Restat,
}

struct FoldFlight<'a> {
    passive: &'a Passive,
    id: &'a str,
}

impl Drop for FoldFlight<'_> {
    fn drop(&mut self) {
        lock(&self.passive.state).flights.remove(self.id);
        self.passive.landed.notify_all();
    }
}
#[derive(Default)]
struct Folds {
    by_id: std::collections::HashMap<String, (FileKey, std::sync::Arc<Folded>)>,
    /// Ids in the order they were folded, oldest first.
    order: std::collections::VecDeque<String>,
    flights: std::collections::HashSet<String>,
    bytes: usize,
    /// Journals folded, for tests.
    count: u64,
}
/// One unloaded journal as a passive read sees it.
pub(crate) struct Folded {
    summary: PeerSummary,
    identity: CoordinationIdentity,
    inspection: Value,
    pub(crate) incarnation: Option<String>,
    pub(crate) lines: Vec<Bytes>,
    bytes: usize,
}
impl Folded {
    fn cache_charge(&self) -> usize {
        let index_bytes = self.lines.capacity().saturating_mul(size_of::<Bytes>());
        // a near-limit journal can still be kept alone for paging.
        self.bytes.saturating_add(index_bytes).min(PASSIVE_BYTES)
    }
}

/// The estimated retention budget for passive reads; older folds go first.
/// A fold whose original byte estimate fits remains eligible even if its
/// line index makes it too large to share the cache.
const PASSIVE_BYTES: usize = 66 << 20;
const _: () =
    assert!(PASSIVE_BYTES as u64 > crate::journal::MAX_LOG_BYTES + crate::journal::ENDING_HEADROOM);
impl Folds {
    fn get(&self, id: &str, stamp: FileKey) -> Option<std::sync::Arc<Folded>> {
        let (kept, folded) = self.by_id.get(id)?;
        (*kept == stamp).then(|| folded.clone())
    }
}

#[cfg(test)]
thread_local! {
    static PASSIVE_WAIT: std::cell::Cell<Option<std::sync::mpsc::Sender<()>>> = const { std::cell::Cell::new(None) };
}

impl Passive {
    fn look<'a>(&'a self, id: &'a str, stamp: FileKey) -> FoldLookup<'a> {
        let mut folds = lock(&self.state);
        if let Some(kept) = folds.get(id, stamp) {
            return FoldLookup::Kept(kept);
        }
        if folds.flights.contains(id) {
            #[cfg(test)]
            if let Some(ready) = PASSIVE_WAIT.take() {
                let _ = ready.send(());
            }
            drop(
                self.landed
                    .wait_while(folds, |folds| folds.flights.contains(id)),
            );
            return FoldLookup::Restat;
        }
        folds.flights.insert(id.to_owned());
        FoldLookup::Read(FoldFlight { passive: self, id })
    }

    #[cfg(test)]
    fn get(&self, id: &str, stamp: FileKey) -> Option<std::sync::Arc<Folded>> {
        lock(&self.state).get(id, stamp)
    }
    fn insert(&self, id: &str, stamp: FileKey, folded: std::sync::Arc<Folded>) {
        let mut folds = lock(&self.state);
        folds.count += 1;
        if folded.bytes > PASSIVE_BYTES {
            return;
        }
        let charge = folded.cache_charge();
        if let Some((_, old)) = folds.by_id.remove(id) {
            folds.bytes -= old.cache_charge();
            folds.order.retain(|kept| kept != id);
        }
        while folds.bytes + charge > PASSIVE_BYTES
            && let Some(oldest) = folds.order.pop_front()
        {
            if let Some((_, old)) = folds.by_id.remove(&oldest) {
                folds.bytes -= old.cache_charge();
            }
        }
        folds.bytes += charge;
        folds.order.push_back(id.to_owned());
        folds.by_id.insert(id.to_owned(), (stamp, folded));
    }
    #[cfg(test)]
    pub(crate) fn folds(&self) -> u64 {
        lock(&self.state).count
    }
    #[cfg(test)]
    pub(crate) fn kept(&self) -> (usize, usize) {
        let folds = lock(&self.state);
        (folds.by_id.len(), folds.bytes)
    }
}

enum PassiveProjection<'a> {
    Loaded(&'a Inner),
    Folded(&'a Folded),
}

impl Manager {
    /// Reads committed state without loading or recovering an unloaded
    /// session: its summary with delegation edges, and its records.
    pub(crate) fn passive<T>(
        &self,
        id: &str,
        read: impl FnOnce(PeerSummary, &[Bytes]) -> T,
    ) -> Result<T> {
        self.passive_with_identity(id, |summary, _, lines| read(summary, lines))
    }

    /// Exact identity from the same validated committed fold as the records.
    /// The public peer summary deliberately omits authority fields and old edges.
    pub(crate) fn passive_with_identity<T>(
        &self,
        id: &str,
        read: impl FnOnce(PeerSummary, &CoordinationIdentity, &[Bytes]) -> T,
    ) -> Result<T> {
        self.passive_project(id, |projection| match projection {
            PassiveProjection::Loaded(owner) => read(
                summary(&owner.state),
                &coordination_identity(&owner.state),
                owner.journal.lines(),
            ),
            PassiveProjection::Folded(folded) => {
                read(folded.summary.clone(), &folded.identity, &folded.lines)
            }
        })
    }

    /// The incarnation and records of a session's committed journal, loaded
    /// or not.
    pub(crate) fn passive_journal<T>(
        &self,
        id: &str,
        read: impl FnOnce(Option<&str>, &[Bytes]) -> T,
    ) -> Result<T> {
        self.passive_project(id, |projection| match projection {
            PassiveProjection::Loaded(owner) => read(
                owner.state.view.session.incarnation.as_deref(),
                owner.journal.lines(),
            ),
            PassiveProjection::Folded(folded) => read(folded.incarnation.as_deref(), &folded.lines),
        })
    }

    fn passive_project<T>(
        &self,
        id: &str,
        read: impl FnOnce(PassiveProjection<'_>) -> T,
    ) -> Result<T> {
        validate_id(id)?;
        if let Some(session) = self.loaded(id) {
            let owner = lock(&session.inner);
            if owner.state.delete.is_some() {
                return Err(SessionError::not_found());
            }
            if !owner.unloaded {
                // Journal records exclude a write whose durability is uncertain.
                return Ok(read(PassiveProjection::Loaded(&owner)));
            }
        }
        let folded = self.folded(id)?;
        Ok(read(PassiveProjection::Folded(&folded)))
    }

    /// The journal of an unloaded session, folded once for each version of
    /// the file. A deleted session is not found.
    pub(crate) fn folded(&self, id: &str) -> Result<std::sync::Arc<Folded>> {
        let path = self.path(id);
        // the flight must not acquire a session reservation: a transcript
        // reader may already hold it while waiting for this fold.
        let (stamp, _flight) = loop {
            let metadata =
                std::fs::symlink_metadata(&path).map_err(|_| SessionError::not_found())?;
            if !metadata.is_file() {
                return Err(SessionError::not_found());
            }
            // sample before the fold, and again after any wait.
            let stamp = FileKey::of(&metadata);
            match self.passive.look(id, stamp) {
                FoldLookup::Kept(folded) => return Ok(folded),
                FoldLookup::Read(flight) => break (stamp, flight),
                FoldLookup::Restat => {}
            }
        };
        let mut lines = Vec::new();
        let mut state = AuthoritativeState::default();
        Journal::fold(&path, |text, line| {
            state.apply_text(text, &line)?;
            lines.push(line);
            Ok(())
        })?;
        // companions keep their journals outside the session directory.
        if text(&state.session, "id") != id || state.delete.is_some() {
            return Err(SessionError::not_found());
        }
        let identity = coordination_identity(&state);
        let identity_bytes = std::mem::size_of::<CoordinationIdentity>()
            + identity.address.session.len()
            + identity.machine.len()
            + identity.parent.as_ref().map_or(0, |parent| {
                parent.session.len() + parent.machine.len() + parent.call.len()
            });
        let inspection = inspect::durable(&state);
        let folded = std::sync::Arc::new(Folded {
            summary: summary(&state),
            identity,
            incarnation: state.session["incarnation"].as_str().map(str::to_owned),
            bytes: lines.iter().map(Bytes::len).sum::<usize>()
                + identity_bytes
                + inspection.to_string().len(),
            inspection,
            lines,
        });
        self.passive.insert(id, stamp, folded.clone());
        Ok(folded)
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
        self.passive(id, |session, records| {
            let (records, next_after, has_more) = project(records, after, limit);
            PeerPage {
                machine,
                session,
                records,
                next_after,
                has_more,
            }
        })
    }

    /// Summaries in stable ID order from listing offset `after`, an index
    /// into the ids of the directory's journals. A page describes only the
    /// sessions it returns, and the next one it finds, so paging through
    /// the listing is not quadratic in the sessions it holds.
    pub fn peer_list(&self, after: u64, limit: usize) -> Result<PeerList> {
        if !(1..=MAX_PAGE).contains(&limit) {
            return Err(SessionError::invalid(format!(
                "limit must be 1 to {MAX_PAGE}"
            )));
        }
        let ids = self.catalog.id_snapshot()?;
        let start = usize::try_from(after).unwrap_or(usize::MAX).min(ids.len());
        let mut sessions = Vec::new();
        let mut bytes = 0;
        let mut next = start;
        let mut has_more = false;
        for (index, id) in ids.iter().copied().enumerate().skip(start) {
            let ascii = id.ascii();
            let id = std::str::from_utf8(&ascii).expect("hex session id");
            let info = match self.catalog.describe(id).map_err(SessionError::from) {
                Ok(info) => info,
                // companions, deletions, sessions gone since the read, and
                // damaged journals, which a listing reports.
                Err(e)
                    if e.code == ErrorCode::NotFound
                        || e.code == ErrorCode::Closed
                        || e.code == ErrorCode::Invalid =>
                {
                    continue;
                }
                Err(e) => return Err(e),
            };
            let peer = info_summary(&info);
            let size = serde_json::to_vec(&peer)?.len();
            if sessions.len() == limit || (!sessions.is_empty() && bytes + size > MAX_PAGE_BYTES) {
                has_more = true;
                break;
            }
            bytes += size;
            sessions.push(peer);
            next = index + 1;
        }
        Ok(PeerList {
            machine: machine_name(&self.config),
            sessions,
            next_after: next as u64,
            has_more,
        })
    }

    /// Durably accepts one recipient's mail without loading, recovering,
    /// claiming, or waking it. A retry of the same envelope is a duplicate.
    pub fn receive_mail(&self, mail: &Mail) -> Result<MailReceipt> {
        mail.check().map_err(SessionError::invalid)?;
        let id = mail.to.session.as_str();
        validate_id(id)?;
        let loaded = self.loaded(id);
        if let Some(session) = loaded {
            return session.receive_mail(mail);
        }
        let operation = self.admit(id);
        if self.stopped.load(Ordering::Acquire) {
            return Err(SessionError::closed());
        }
        let loaded = self.loaded(id);
        if let Some(session) = loaded {
            drop(operation);
            return session.receive_mail(mail);
        }
        if !self.path(id).is_file() {
            return Err(SessionError::not_found());
        }
        // a reservation of `id` keeps its loads, unloads, and lifecycle work
        // out while the journal's writer lock is held, and lets other ids
        // proceed; recovery stays with the next load.
        let reservation = self.operations.reserve(operation, id);
        self.dormancy.step(id, "mail reserved");
        let running = reservation.run();
        // a fence (fork, shutdown) may have loaded `id` or stopped the
        // manager while this waited for a slot.
        if self.stopped.load(Ordering::Acquire) {
            return Err(SessionError::closed());
        }
        let loaded = self.loaded(id);
        if let Some(session) = loaded {
            drop(running);
            drop(reservation);
            return session.receive_mail(mail);
        }
        // another writer holds the journal; nothing was written, so a retry is safe.
        let (mut journal, state) = self.open_managed_journal(id).map_err(|error| {
            // a fence may have removed the journal while this waited.
            if !self.path(id).is_file() {
                SessionError::not_found()
            } else if error.code == ErrorCode::Conflict
                && error.reason != Some("archive_reclaim_disabled")
            {
                SessionError::unavailable(format!(
                    "the recipient journal is busy; retry with the same key: {error}"
                ))
            } else {
                error
            }
        })?;
        if text(&state.session, "id") != id {
            return Err(SessionError::not_found());
        }
        if let Some(receipt) = duplicate(&state, mail)? {
            return Ok(receipt);
        }
        admissible(&state)?;
        self.dormancy.step(id, "mail folded");
        let event =
            json!({"seq":state.last_seq+1,"time":now(),"type":ev_protocol::TYPE_MAIL,"mail":mail});
        state.validate_event(&event)?;
        if let Err(error) = journal.append(&event, AppendClass::Normal) {
            return Err(if error.code == ErrorCode::Conflict {
                error
            } else {
                SessionError::unavailable(format!(
                    "the mail write is uncertain; retry with the same key: {error}"
                ))
            });
        }
        // the append synced; dropping the journal releases its lock.
        drop(journal);
        // a summary kept for the journal predates the mail; a listing within
        // the restamp window would serve it unchanged.
        self.catalog_changed(id);
        drop(running);
        drop(reservation);
        // viewers of the unloaded session attach again and read it.
        self.signal_changed(id);
        if let Some(callback) = &self.config.changed {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                callback(id, ev_protocol::TYPE_MAIL);
            }));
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
        crate::refuse_disabled_reclaim(&owner.state)?;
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
        self.append(
            &mut owner,
            ev_protocol::TYPE_MAIL,
            "mail",
            json!(mail),
            AppendClass::Normal,
        )?;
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
    if state.closed {
        return Err(SessionError::closed());
    }
    if state.inbox.len() >= ev_protocol::peer::MAX_RECEIPTS {
        return Err(SessionError::conflict(
            "the recipient reached its mail receipt limit",
        ));
    }
    Ok(())
}

pub(crate) fn coordination_identity(state: &AuthoritativeState) -> CoordinationIdentity {
    CoordinationIdentity {
        address: PeerAddress {
            session: state.view.session.id.clone(),
            machine: String::new(),
        },
        // discovery may change after this fold is cached; fill it at the call.
        machine: String::new(),
        parent: state.view.session.parent.clone(),
        companion: state.view.session.companion.is_some(),
        closed: state.closed,
    }
}

pub(crate) fn summary(state: &AuthoritativeState) -> PeerSummary {
    let mut peer = info_summary(&summarize_durable(state));
    let delegations = state.view.delegations();
    peer.children = delegations[delegations.len().saturating_sub(MAX_EDGES)..]
        .iter()
        .map(|d| PeerEdge {
            session: d.child.clone(),
            call: d.call.clone(),
            machine: d.machine.clone(),
        })
        .collect();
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
fn project(lines: &[Bytes], after: u64, limit: usize) -> (Vec<PeerRecord>, u64, bool) {
    let start = usize::try_from(after)
        .unwrap_or(usize::MAX)
        .min(lines.len());
    let mut page = Vec::new();
    let mut next = after;
    let mut bytes = 0;
    if limit == 0 {
        return (page, next, start < lines.len());
    }
    for (index, line) in lines.iter().enumerate().skip(start) {
        let event = decode(line);
        let seq = event["seq"].as_u64().unwrap_or_default();
        if seq <= after {
            continue;
        }
        if let Some(record) = public_record(&event, lines, index) {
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

/// The public projection of one message event, record `index` of `lines`,
/// without replay, arguments, facts, or attachment bytes.
pub(crate) fn public_record(event: &Value, lines: &[Bytes], index: usize) -> Option<PeerRecord> {
    if text(event, "type") != "message" {
        return None;
    }
    let m = &event["message"];
    let role = text(m, "role");
    let mut body = text(m, "text").to_owned();
    let mut tool = String::new();
    match role {
        "user" | "assistant" => {}
        "tool" => tool = tool_name(lines, index, text(m, "tool_call_id")),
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
        _ if !text(m, "skill").is_empty() => "skill",
        _ if m["planning"] == true => "planning",
        _ if m["voice"] == true => "voice",
        _ if !text(m, "input").is_empty() => match text(m, "from") {
            // older journals mark no input, and none can be told apart.
            "" => "human",
            ev_protocol::INPUT_FROM_PARENT => "parent",
            ev_protocol::INPUT_FROM_SCHEDULE => "schedule",
            ev_protocol::INPUT_FROM_PLAN => "plan",
            ev_protocol::INPUT_FROM_VOICE => "voice",
            ev_protocol::INPUT_FROM_NOTIFICATION => "notification",
            ev_protocol::INPUT_FROM_GOAL => "goal",
            from if ev_protocol::delegated_input_source(from).is_some() => "delegated_input",
            _ => "generated",
        },
        _ => "generated",
    }
}

fn tool_name(lines: &[Bytes], index: usize, call: &str) -> String {
    // a result follows its call within the same turn.
    for event in lines[..index].iter().rev().map(|line| decode(line)) {
        if text(&event, "type") == "turn.start" {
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
