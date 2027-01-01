//! The strict, retained server projection of a durable session log.
//!
//! The viewer projection remains bounded and tolerant of optional evidence.
//! This projection checks server-only transitions and keeps complete provider
//! messages. Journals must retain their original JSON records independently.
mod bug_report;
mod diagram_repair;
mod message;
mod requests;
mod shape;
#[cfg(test)]
mod tests;
mod text;
mod turn_notice;
mod voice_handoff;
mod wire;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::Arc;

use bytes::Bytes;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Event, Input, State, Time, is_lower_hex as hex, model, peer};
pub use bug_report::{MAX_BUG_REPORT_ATTEMPTS, bug_report_finished, bug_report_id};
use message::MessageFields;
pub use requests::{Indexed, RequestIndex, RequestSpan};
pub use shape::Any;
use shape::MessageShape;
pub use text::private_token;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AuthoritativeState {
    pub view: State,
    pub session: Value,
    pub last_seq: u64,
    pub turn: Option<String>,
    /// Full durable message payloads, including host facts and provenance.
    /// The model messages are decoded from them when asked for, rather than
    /// kept a second time.
    pub message_records: Vec<MessageRecord>,
    /// Journal sequences worth checking for the next assistant's chat.
    /// These are candidates only. The reader still checks origin and content.
    pub assistant_chat: Vec<u64>,
    delivered_attachment_mimes: HashMap<String, String>,
    reasoning_updates: Vec<(usize, model::ReasoningEffort)>,
    compacted_reasoning_updates: usize,
    // Effective wire identity and the settings of its originating turn.
    // A failed compaction can change turn_settings without changing this.
    reasoning_pin: Option<(ReasoningPin, crate::Settings)>,
    /// Successful MCP selections in completion order, including nested calls.
    /// These are restoration evidence, never additional model messages.
    pub mcp_selections: Vec<McpSelection>,
    pending_mcp: BTreeMap<String, Arc<model::ToolCall>>,
    session_update_noops: HashMap<String, String>,
    pub question: Option<Value>,
    pub closed: bool,
    pub compact: Value,
    pub ended: Option<Value>,
    pub ended_time: Option<Time>,
    /// The seq of the newest final answer: the last assistant message of
    /// a turn that ended `done`. Zero before one.
    pub final_answer: u64,
    pub created: Option<Time>,
    pub updated: Option<Time>,
    pub workspace: Option<Value>,
    pub archive: Option<Value>,
    /// The conditional archive admitted by the durable close, if any.
    pub archive_close: Option<Value>,
    /// Exact binding from the fenced close receipt, if present.
    pub archive_reclaim: Option<Value>,
    creation_ownership: Option<Value>,
    pub review: Option<Value>,
    pub delete: Option<Value>,
    pub bug_reports: Vec<Value>,
    pub companion_exchanges: Vec<Value>,
    pub companion_context: usize,
    pub companion_grounding: String,
    pub touched: BTreeSet<String>,
    pub voice_live: Option<Value>,
    pub(crate) voice_pending: String,
    /// Received peer mail in arrival order; delivery follows its message.
    pub inbox: Vec<Inbound>,
    /// Recorded sends in order; a retry key keeps its first content.
    pub outbox: Vec<peer::MailSent>,
    voice_lines: Vec<String>,
    turn_messages: usize,
    turn_settings: crate::Settings,
    pending_fork: Option<crate::ForkOrigin>,
    latest_turn_notice: Option<(usize, String)>,
    /// Delivery indices into `message_records`. A compaction can end before
    /// the most recent input, so keep the positions of earlier inputs too.
    input_records: Vec<usize>,
    last_planning: Option<usize>,
    skill_records: BTreeMap<Arc<str>, Vec<usize>>,
    /// Open nested calls in durable admission order.
    nested: Vec<crate::CodeModeCall>,
    /// Recipe identities stay used after their results close.
    nested_recipes: BTreeSet<(String, u32)>,
    nested_stages: BTreeMap<String, u32>,
    /// Every nested call id of the current turn, which must stay unique.
    nested_ids: BTreeSet<String>,
    /// Of the messages since the turn started: every tool call id and
    /// answered id, the ids tool results answered, and the id and name of
    /// each call still unanswered; derived from the records.
    turn_call_ids: BTreeSet<String>,
    turn_answered: BTreeSet<String>,
    turn_open: BTreeSet<(String, String)>,
    /// A direct controller tool call is open for recovery, but never model input.
    pub human_shell_open: Option<String>,
    /// Direct host shell work keeps the standard turn lifecycle.
    pub human_shell_turn: bool,
    /// Human notices must follow all results of the pending tool group.
    file_notices: Vec<model::Message>,
    assistant_sequences: BTreeMap<u64, usize>,
    diagram_pending: Option<Value>,
    diagram_target: Option<Value>,
    diagram_attempts: u64,
    diagram_index: usize,
    diagram_request_seq: u64,
}

#[derive(Deserialize)]
struct ReasoningUpdate {
    effort: model::ReasoningEffort,
    // Older journals record only the milestone, without a wire baseline.
    pin: Option<ReasoningPin>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct ReasoningPin {
    connection: String,
    model: String,
    base: model::ReasoningEffort,
}

/// The active adapter's ability to consume an opaque native checkpoint.
#[derive(Clone, Copy)]
pub enum ReplayTarget<'a> {
    Text,
    Native { provider: &'a str, model: &'a str },
}

impl<'a> ReplayTarget<'a> {
    pub fn new(provider: &'a str, model: &'a str, native: bool) -> Self {
        if native {
            Self::Native { provider, model }
        } else {
            Self::Text
        }
    }
}

/// A retained message payload. A journal owner applies events it keeps with
/// [`AuthoritativeState::apply_line`], so the record is the `message` of that
/// journal line rather than a decoded copy; a change copies it first.
#[derive(Debug, Clone)]
pub struct MessageRecord {
    payload: Retained,
    /// The effort of the provider call that the message belongs to.
    reasoning_effort: Option<model::ReasoningEffort>,
    human_attachments: bool,
}
impl MessageRecord {
    fn new(payload: Retained) -> Self {
        Self {
            payload,
            reasoning_effort: None,
            human_attachments: false,
        }
    }
    /// Whether this record delivered attachments from a matching human input.
    pub fn has_human_attachments(&self) -> bool {
        self.human_attachments
    }
}
#[derive(Debug, Clone)]
enum Retained {
    /// A synthetic or changed record, shared so a copy knows it by address.
    Message(Arc<Value>),
    /// The event's journal line, decoded when read: bytes take a fraction
    /// of the memory of a decoded value.
    Line(Bytes),
}
/// One successful selection, retaining shared evidence rather than another schema.
#[derive(Debug, Clone)]
pub struct McpSelection {
    pub call: Arc<model::ToolCall>,
    result: Retained,
}
impl McpSelection {
    /// Decode only when restoring tools, outside the session owner mutex.
    pub fn text(&self) -> Cow<'_, str> {
        match &self.result {
            Retained::Message(payload) => Cow::Borrowed(text(payload, "text")),
            Retained::Line(line) => {
                let raw = line_value(line);
                let key = if raw["type"] == "message" {
                    "message"
                } else {
                    "codemode_result"
                };
                Cow::Owned(text(&raw[key], "text").into())
            }
        }
    }
}
impl PartialEq for McpSelection {
    fn eq(&self, other: &Self) -> bool {
        self.call == other.call && self.text() == other.text()
    }
}

/// The `message` of an event line, ignoring its other fields.
#[derive(Deserialize)]
struct LineMessage<T> {
    message: T,
}
impl MessageRecord {
    /// The record's JSON.
    pub fn value(&self) -> Cow<'_, Value> {
        match &self.payload {
            Retained::Message(message) => Cow::Borrowed(&**message),
            Retained::Line(line) => Cow::Owned(
                serde_json::from_slice::<LineMessage<Value>>(line).map_or_else(
                    // a line with a repeated key decodes as its value did.
                    |_| line_value(line)["message"].take(),
                    |line| line.message,
                ),
            ),
        }
    }
    /// The model message the record holds.
    pub fn message(&self) -> model::Message {
        let mut message = if let Retained::Line(line) = &self.payload
            && let Ok(line) = serde_json::from_slice::<LineMessage<model::Message>>(line)
        {
            line.message
        } else {
            model::Message::deserialize(&*self.value()).expect("admitted message record")
        };
        message.reasoning_effort = self.reasoning_effort;
        message.human_attachments = self.human_attachments;
        message
    }
    /// The journal line the record decodes from; `None` once changed.
    pub fn line(&self) -> Option<&Bytes> {
        match &self.payload {
            Retained::Line(line) => Some(line),
            Retained::Message(_) => None,
        }
    }
    /// The record to change; a shared record is copied first, so a copy
    /// kept elsewhere, as [`DecodedMessages`] keeps one, no longer matches.
    pub fn make_mut(&mut self) -> &mut Value {
        if !matches!(self.payload, Retained::Message(_)) {
            self.payload = Retained::Message(Arc::new(self.value().into_owned()));
        }
        match &mut self.payload {
            Retained::Message(message) => Arc::make_mut(message),
            Retained::Line(_) => unreachable!("copied above"),
        }
    }
    /// Whether `other` is a copy of this record rather than an equal one:
    /// the same journal line, or the same unchanged synthetic value.
    fn same(&self, other: &Self) -> bool {
        if self.reasoning_effort != other.reasoning_effort
            || self.human_attachments != other.human_attachments
        {
            return false;
        }
        match (&self.payload, &other.payload) {
            (Retained::Line(a), Retained::Line(b)) => {
                a.as_ptr() == b.as_ptr() && a.len() == b.len()
            }
            (Retained::Message(a), Retained::Message(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}
fn line_value(line: &[u8]) -> Value {
    serde_json::from_slice(line).expect("admitted journal line")
}
impl From<Value> for MessageRecord {
    fn from(message: Value) -> Self {
        Self::new(Retained::Message(Arc::new(message)))
    }
}
impl PartialEq for MessageRecord {
    fn eq(&self, other: &Self) -> bool {
        self.value() == other.value()
    }
}
impl PartialEq<Value> for MessageRecord {
    fn eq(&self, other: &Value) -> bool {
        *self.value() == *other
    }
}

/// A provider conversation whose retained records have not decoded yet.
#[derive(Debug, Clone)]
pub struct Conversation {
    /// The compaction checkpoint and summary that precede the records.
    prefix: Vec<model::Message>,
    records: Vec<MessageRecord>,
}
impl Conversation {
    /// The synthetic prefix and retained journal records in projection order.
    pub fn into_parts(self) -> (Vec<model::Message>, Vec<MessageRecord>) {
        (self.prefix, self.records)
    }

    pub fn decode(self) -> Vec<Arc<model::Message>> {
        let mut messages = Vec::with_capacity(self.prefix.len() + self.records.len());
        messages.extend(self.prefix.into_iter().map(Arc::new));
        messages.extend(self.records.iter().map(|r| Arc::new(r.message())));
        messages
    }
    /// [`Self::decode`], reusing the messages `decoded` holds for the
    /// leading records that are still the same records, and keeping there
    /// those decoded now.
    pub fn decode_reusing(self, decoded: &mut DecodedMessages) -> Vec<Arc<model::Message>> {
        self.decode_reusing_prefix(decoded).0
    }

    /// Also return the number of unchanged leading records. This excludes
    /// the synthetic checkpoint and summary, which are always rebuilt.
    pub fn decode_reusing_prefix(
        self,
        decoded: &mut DecodedMessages,
    ) -> (Vec<Arc<model::Message>>, usize) {
        self.decode_with(decoded, decode_remaining)
    }

    fn decode_with(
        self,
        decoded: &mut DecodedMessages,
        append: impl FnOnce(&[MessageRecord], &mut Vec<Arc<model::Message>>),
    ) -> (Vec<Arc<model::Message>>, usize) {
        // the cache holds a copy of each record, so its address stays taken.
        let kept = self
            .records
            .iter()
            .zip(&decoded.records)
            .take_while(|(record, old)| record.same(old))
            .count();
        decoded.records.truncate(kept);
        decoded.messages.truncate(kept);
        append(&self.records, &mut decoded.messages);
        decoded.records.extend(self.records.into_iter().skip(kept));
        let mut messages = Vec::with_capacity(self.prefix.len() + decoded.messages.len());
        messages.extend(self.prefix.into_iter().map(Arc::new));
        messages.extend(decoded.messages.iter().cloned());
        (messages, kept)
    }
}

fn decode_remaining(records: &[MessageRecord], messages: &mut Vec<Arc<model::Message>>) {
    for record in &records[messages.len()..] {
        messages.push(Arc::new(record.message()));
    }
}

/// Model messages decoded from conversation records, by the record each
/// decoded from; derived data that a caller keeps across requests.
/// Requests share the messages rather than copy them.
#[derive(Debug, Default)]
pub struct DecodedMessages {
    records: Vec<MessageRecord>,
    messages: Vec<Arc<model::Message>>,
}

/// Equality of retained skill deliveries across requests in one session.
/// Keep only handles to the original records, never decoded skill bodies.
#[derive(Default)]
pub struct SkillMatches(BTreeMap<usize, (MessageRecord, MessageRecord)>);

impl SkillMatches {
    /// Decode as [`Conversation::decode_reusing_prefix`] does, sharing exact
    /// repeats with their predecessor in this request. The groups come from
    /// [`AuthoritativeState::repeated_skills`] for the same conversation.
    /// Also return the sorted retained indices where a newly decoded body
    /// differs from the preceding delivery of its skill.
    pub fn decode(
        &mut self,
        conversation: Conversation,
        decoded: &mut DecodedMessages,
        start: usize,
        groups: &[(Arc<str>, Vec<usize>)],
    ) -> (Vec<Arc<model::Message>>, usize, Vec<usize>) {
        let mut changed = Vec::new();
        let (messages, kept) = conversation.decode_with(decoded, |records, messages| {
            if messages.len() == records.len() {
                return;
            }
            // Groups are in path order. Decode their new pairs in journal
            // order so the earlier message is always available to borrow.
            let mut pairs = Vec::new();
            for (_, indices) in groups {
                let next = indices.partition_point(|&i| i < messages.len());
                let tail = &indices[next.saturating_sub(1)..];
                pairs.extend(tail.windows(2).map(|pair| (pair[1], pair[0])));
            }
            pairs.sort_unstable();
            for (index, previous) in pairs {
                if previous >= index || index < messages.len() || index >= records.len() {
                    continue;
                }
                decode_remaining(&records[..index], messages);
                let old = &records[previous];
                let current = &records[index];
                // An index locates a candidate. Only identity of both records,
                // including their selected effort, proves the comparison holds.
                let key = start.saturating_add(index);
                let prior = &messages[previous];
                if let Some((a, b)) = self.0.get(&key) {
                    if old.same(a) && current.same(b) {
                        messages.push(prior.clone());
                        continue;
                    }
                    self.0.remove(&key);
                }
                let message = current.message();
                if message.text != prior.text {
                    changed.push(index);
                } else if let Some(metadata) = message.plain_user_metadata()
                    && prior.plain_user_metadata() == Some(metadata)
                {
                    // A synthetic or amended record owns decoded JSON. Keep
                    // only references to lines the journal retains already.
                    if old.line().is_some() && current.line().is_some() {
                        self.0.insert(key, (old.clone(), current.clone()));
                    }
                    messages.push(prior.clone());
                    continue;
                }
                messages.push(Arc::new(message));
            }
            decode_remaining(records, messages);
        });
        (messages, kept, changed)
    }
}

/// One received peer mail and whether a message delivered it to the model.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inbound {
    pub mail: peer::Mail,
    pub delivered: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorityError {
    pub seq: u64,
    pub message: String,
}
impl fmt::Display for AuthorityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "event {}: {}", self.seq, self.message)
    }
}
impl std::error::Error for AuthorityError {}

type Result<T> = std::result::Result<T, String>;

/// A decoded transition admitted against one durable sequence. The journal owner
/// keeps the original JSON and applies this value only after its write succeeds.
#[derive(Debug)]
pub struct PreparedEvent<'a> {
    raw: &'a Value,
    /// The journal line `raw` was decoded from, which retained records keep.
    line: Option<&'a Bytes>,
    event: Event,
    message: Option<MessageFields<'a>>,
    parent_seq: u64,
}

impl AuthoritativeState {
    /// Validates the whole transition before changing retained state. Unknown
    /// future event kinds advance the sequence without losing their journal JSON.
    pub fn apply(&mut self, raw: &Value) -> std::result::Result<(), AuthorityError> {
        let prepared = self.prepare(raw)?;
        self.apply_prepared(prepared)
    }

    /// [`Self::apply`] for an event the caller keeps as the journal line
    /// `line`: retained records keep the line rather than decoded values.
    pub fn apply_line(
        &mut self,
        raw: &Value,
        line: &Bytes,
    ) -> std::result::Result<(), AuthorityError> {
        let prepared = self.prepare_line(raw, line)?;
        self.apply_prepared(prepared)
    }

    /// Proposal digest for a request that changed neither metadata field.
    pub fn session_update_noop(&self, request: &str) -> Option<&str> {
        self.session_update_noops.get(request).map(String::as_str)
    }

    /// The last change to the current goal, including a goal set by Plan input.
    pub fn goal_revision(&self) -> u64 {
        self.view.goal_revision()
    }

    /// Commit an admitted event after durability. A different intervening event
    /// invalidates admission; stale preparations never mutate the projection.
    pub fn apply_prepared(
        &mut self,
        prepared: PreparedEvent<'_>,
    ) -> std::result::Result<(), AuthorityError> {
        let PreparedEvent {
            raw,
            line,
            event,
            message,
            parent_seq,
        } = prepared;
        let seq = event.seq;
        let fail = |message| AuthorityError { seq, message };
        if self.last_seq != parent_seq {
            return Err(fail(
                "prepared event is stale; admit it again against the current sequence".into(),
            ));
        }
        let human_attachments = message
            .as_ref()
            .and_then(|fields| self.delivers_human_attachments(fields, raw, line));
        let message_index = self.message_records.len();
        self.view
            .apply(&event)
            .map_err(|error| fail(error.message))?;
        if matches!(event.kind.as_str(), "mail" | "mail.sent") {
            self.retain_mail(raw, &event.kind);
        } else {
            self.retain(raw, line, &event, message);
            if let Some(attachments) = human_attachments {
                self.message_records[message_index].human_attachments = true;
                // newer deliveries replace older ones; the first descriptor wins within a message.
                for attachment in attachments.into_iter().rev() {
                    self.delivered_attachment_mimes
                        .insert(attachment.reference, attachment.mime);
                }
            }
        }
        self.last_seq = seq;
        self.turn.clone_from(&self.view.turn);
        self.closed = self.view.closed;
        if self.view.question.is_none() {
            self.question = None;
        } else if event.kind == "question" {
            self.question = Some(raw["question"].clone());
        }
        // passive mail arrival is not session activity; its delivery is.
        if !matches!(
            event.kind.as_str(),
            "meta" | "observation" | "bug.report" | "mail" | "fork.created"
        ) {
            self.updated = Some(event.time);
        }
        Ok(())
    }

    fn delivers_human_attachments(
        &self,
        fields: &MessageFields<'_>,
        raw: &Value,
        line: Option<&Bytes>,
    ) -> Option<Vec<crate::Attachment>> {
        if fields.role != "user" || fields.input.is_empty() || fields.human_shell {
            return None;
        }
        let input = self.queue().iter().find(|input| input.id == fields.input)?;
        if !input.from.is_empty()
            || input.voice.is_some()
            || input.implementation.is_some()
            || input.attachments.is_empty()
        {
            return None;
        }
        // fast replay skips view fields not needed to consume the queue entry.
        // decode only candidate deliveries with attachments to corroborate them.
        let decoded;
        let message = if let Some(message) = raw.get("message") {
            message
        } else {
            decoded = line_value(line?);
            &decoded["message"]
        };
        if !text(message, "from").is_empty() {
            return None;
        }
        let attachments = Vec::<crate::Attachment>::deserialize(&message["attachments"]).ok()?;
        (attachments == input.attachments).then_some(attachments)
    }

    /// Checks admission before writing. The caller must serialize this check,
    /// journal append, and apply under the session command owner.
    pub fn validate_event(&self, raw: &Value) -> std::result::Result<(), AuthorityError> {
        self.prepare(raw).map(|_| ())
    }

    /// Decode and validate once without cloning the retained session or viewer
    /// history. The session owner serializes prepare, journal write and commit.
    pub fn prepare<'a>(
        &self,
        raw: &'a Value,
    ) -> std::result::Result<PreparedEvent<'a>, AuthorityError> {
        let seq = raw["seq"].as_u64().unwrap_or_default();
        let fail = |message| AuthorityError { seq, message };
        let event: Event =
            Event::deserialize(raw).map_err(|error| fail(format!("invalid event: {error}")))?;
        self.prepare_event(raw, event, None).map_err(fail)
    }

    /// [`Self::prepare`] for `event`, decoded from `raw`, or, for a
    /// message read from its line, from that line with `message`.
    fn prepare_event<'a>(
        &self,
        raw: &'a Value,
        event: Event,
        message: Option<MessageFields<'a>>,
    ) -> Result<PreparedEvent<'a>> {
        let message = self.validate(raw, &event, message)?;
        self.view
            .validate_event(&event)
            .map_err(|error| error.message)?;
        Ok(PreparedEvent {
            raw,
            line: None,
            event,
            message,
            parent_seq: self.last_seq,
        })
    }

    /// [`Self::prepare`] for an event decoded from the journal line `line`,
    /// which the caller keeps once it is durable.
    pub fn prepare_line<'a>(
        &self,
        raw: &'a Value,
        line: &'a Bytes,
    ) -> std::result::Result<PreparedEvent<'a>, AuthorityError> {
        let mut prepared = self.prepare(raw)?;
        prepared.line = Some(line);
        Ok(prepared)
    }

    /// Accepted inputs a turn has not delivered yet, oldest first.
    pub fn queue(&self) -> &[Input] {
        self.view.queue()
    }

    /// The MIME from the newest corroborated human delivery, including compacted history.
    pub fn delivered_attachment_mime(&self, reference: &str) -> Option<&str> {
        self.delivered_attachment_mimes
            .get(reference)
            .map(String::as_str)
    }

    /// Session metadata as JSON, derived when read rather than per event.
    pub fn meta(&self) -> Value {
        serde_json::to_value(&self.view.meta).expect("metadata is serializable")
    }

    /// The latest plan as JSON.
    pub fn plan(&self) -> Option<Value> {
        self.view
            .plan
            .as_ref()
            .map(|plan| serde_json::to_value(plan).expect("plan is serializable"))
    }

    pub fn seen(&self, id: &str) -> bool {
        self.view.seen(id)
    }

    pub fn runnable(&self) -> bool {
        self.delete.is_none()
            && !text(&self.session, "id").is_empty()
            && self.workspace.as_ref().is_none_or(|w| flag(w, "ready"))
    }

    /// Projects provider-compatible compaction while retaining the original log.
    pub fn conversation(&self, provider: &str, model: &str) -> Vec<Arc<model::Message>> {
        self.conversation_records(ReplayTarget::Native { provider, model })
            .decode()
    }

    /// [`Self::conversation`] before its records decode. Copying a record
    /// kept as a journal line copies no bytes, so an owner can decode them
    /// after releasing its lock.
    pub fn conversation_records(&self, target: ReplayTarget<'_>) -> Conversation {
        let (start, replay) = self.compaction(target);
        let skip = if start > 0 || replay.is_some() {
            self.compacted_reasoning_updates
        } else {
            0
        };
        let mut records = self.message_records[start..].to_vec();
        for &(index, effort) in &self.reasoning_updates[skip..] {
            if index >= start {
                records[index - start].reasoning_effort = Some(effort);
            }
        }
        let mut prefix = Vec::new();
        if let Some(replay) = replay {
            let replay = serde_json::from_value(replay.clone()).expect("validated checkpoint");
            prefix.push(model::Message {
                role: "assistant".into(),
                replay: Some(replay),
                ..Default::default()
            });
        }
        let summary = text(&self.compact, "summary");
        if !summary.is_empty() {
            prefix.push(model::Message {
                role: "assistant".into(),
                text: format!("Summary of the earlier conversation:\n{summary}"),
                ..Default::default()
            });
        }
        Conversation { prefix, records }
    }

    /// The request's original effort and the last in-history selection.
    /// Resume only when the effective provider and model still match.
    pub fn reasoning_pin_for(
        &self,
        connection: &str,
        model: &str,
    ) -> Option<(model::ReasoningEffort, model::ReasoningEffort)> {
        let (pin, _) = self.reasoning_pin.as_ref()?;
        let (_, last) = self.reasoning_updates.last()?;
        (pin.connection == connection && pin.model == model).then_some((pin.base, *last))
    }

    /// The delivered input in the open turn. A turn woken only by a child
    /// uses its last opening record, which carries the delegated result.
    pub fn reasoning_boundary(&self) -> Option<usize> {
        self.turn.as_ref()?;
        self.input_records
            .last()
            .copied()
            .filter(|&index| index >= self.turn_messages)
            .or_else(|| {
                (self.message_records.len() > self.turn_messages)
                    .then(|| self.message_records.len() - 1)
            })
    }

    /// The retained messages before any provider-specific projection.
    pub fn message_records(&self) -> &[MessageRecord] {
        &self.message_records
    }

    /// Every retained model message, decoded from its record.
    pub fn messages(&self) -> Vec<model::Message> {
        self.message_records
            .iter()
            .map(MessageRecord::message)
            .collect()
    }

    /// The last delivered input in this part of the original journal.
    /// Other user-role messages can be harness context.
    pub fn last_input_in(&self, range: std::ops::Range<usize>) -> Option<usize> {
        let end = self
            .input_records
            .partition_point(|&index| index < range.end);
        self.input_records[..end]
            .last()
            .copied()
            .filter(|&i| i >= range.start)
    }

    /// The latest retained record with planning guidance, when it is at
    /// or after `start`.
    pub fn last_planning(&self, start: usize) -> Option<&MessageRecord> {
        self.last_planning
            .filter(|index| *index >= start)
            .map(|index| &self.message_records[index])
    }

    /// Whether any retained record carries planning guidance.
    pub fn had_planning(&self) -> bool {
        self.last_planning.is_some()
    }

    /// The latest delivery of `path` at or after `start`.
    pub fn last_skill(&self, path: &str, start: usize) -> Option<&MessageRecord> {
        self.skill_records
            .get(path)
            .and_then(|indices| indices.last())
            .copied()
            .filter(|&index| index >= start)
            .map(|index| &self.message_records[index])
    }

    /// Skills delivered more than once in the selected raw history.
    /// Offsets are relative to the first record after compaction.
    pub fn repeated_skills(&self, start: usize) -> Vec<(Arc<str>, Vec<usize>)> {
        self.skill_records
            .iter()
            .filter_map(|(path, indices)| {
                let retained = &indices[indices.partition_point(|&i| i < start)..];
                (retained.len() > 1)
                    .then(|| (path.clone(), retained.iter().map(|&i| i - start).collect()))
            })
            .collect()
    }

    /// The index in `message_records` where the current or latest turn began.
    pub fn turn_message_start(&self) -> usize {
        self.turn_messages
    }

    /// The index in `message_records` after the last message of a model or a
    /// tool before this turn. Earlier turns can have failed before a model
    /// answered them.
    pub fn unanswered_start(&self) -> usize {
        self.message_records[..self.turn_messages]
            .iter()
            .rposition(|record| matches!(record.message().role.as_str(), "assistant" | "tool"))
            .map_or(0, |index| index + 1)
    }

    /// The model messages of the open turn, or since the last turn.
    fn turn_messages(&self) -> impl Iterator<Item = model::Message> {
        self.message_records[self.turn_messages..]
            .iter()
            .map(MessageRecord::message)
    }

    /// The first retained message `conversation` sends: the compaction
    /// boundary, or 0 when its checkpoint belongs to another model.
    pub fn conversation_start(&self, target: ReplayTarget<'_>) -> usize {
        self.compaction(target).0
    }

    /// Whether the request must replay records hidden by a native checkpoint.
    pub fn has_incompatible_checkpoint(&self, provider: &str, model: &str) -> bool {
        self.checkpoint()
            .is_some_and(|replay| !Self::checkpoint_matches(replay, provider, model))
    }

    fn checkpoint(&self) -> Option<&Value> {
        self.compact
            .get("replay")
            .filter(|replay| replay.is_object())
    }

    fn checkpoint_matches(replay: &Value, provider: &str, model: &str) -> bool {
        text(replay, "provider") == crate::providers::connection_id(provider)
            && text(replay, "model") == model
    }

    fn compaction(&self, target: ReplayTarget<'_>) -> (usize, Option<&Value>) {
        let replay = self.checkpoint();
        if replay.is_some_and(|replay| match target {
            ReplayTarget::Text => true,
            ReplayTarget::Native { provider, model } => {
                !Self::checkpoint_matches(replay, provider, model)
            }
        }) {
            return (0, None);
        }
        let start =
            usize::try_from(number(&self.compact, "start")).expect("validated compaction boundary");
        (start.min(self.message_records.len()), replay)
    }

    /// Unanswered calls of the turn, in journal order.
    pub fn open_calls(&self) -> Vec<model::ToolCall> {
        let mut calls = Vec::new();
        let mut answered = BTreeSet::new();
        for message in self.turn_messages() {
            if message.role == "tool" {
                answered.insert(message.tool_call_id);
            }
            calls.extend(message.tool_calls);
        }
        calls.retain(|call| !answered.contains(&call.id));
        calls
    }

    /// Open nested calls in admission order, each with its parent id.
    /// Reconcile every child before closing its parent.
    pub fn open_nested_calls(&self) -> Vec<(model::ToolCall, String)> {
        self.nested
            .iter()
            .map(|c| {
                (
                    model::ToolCall {
                        id: c.call.id.clone(),
                        name: c.call.name.clone(),
                        arguments: c.call.arguments.clone(),
                    },
                    c.parent.clone(),
                )
            })
            .collect()
    }

    /// Whether the archive record says its cleanup finished.
    #[must_use]
    pub fn archive_complete(&self) -> bool {
        self.archive.as_ref().is_some_and(|a| flag(a, "complete"))
    }
    /// Creation evidence recorded when this session's volume became ready.
    #[must_use]
    pub fn creation_ownership(&self) -> Option<&Value> {
        self.creation_ownership.as_ref()
    }

    /// Current explicit archive cleanup of the session-owned volume.
    #[must_use]
    pub fn archive_volume_cleanup(&self) -> Option<&str> {
        self.archive
            .as_ref()
            .and_then(|a| a["volume_cleanup"].as_str())
            .or_else(|| {
                (self.archive.is_none()
                    && self
                        .archive_close
                        .as_ref()
                        .is_some_and(|close| flag(close, "discard_owned_volume")))
                .then_some("pending")
            })
    }

    /// Whether a managed workspace exists and has been prepared.
    #[must_use]
    pub fn workspace_ready(&self) -> bool {
        self.workspace.as_ref().is_some_and(|w| flag(w, "ready"))
    }
    /// Whether a managed workspace exists but is not prepared. This is not
    /// `!workspace_ready()`: a session with no workspace is neither.
    #[must_use]
    pub fn workspace_pending(&self) -> bool {
        self.workspace.as_ref().is_some_and(|w| !flag(w, "ready"))
    }
    /// Whether the session was recorded before its sources were resolved.
    #[must_use]
    pub fn prepares_sources(&self) -> bool {
        !list(&self.session["volume"], "requested").is_empty()
    }
    /// Whether such a session's sources have been resolved.
    #[must_use]
    pub fn sources_resolved(&self) -> bool {
        !list(&self.session["volume"], "inputs").is_empty()
    }
    /// Why the last attempt to prepare the workspace failed.
    #[must_use]
    pub fn workspace_error(&self) -> Option<&Value> {
        self.workspace
            .as_ref()
            .map(|w| &w["error"])
            .filter(|error| error.is_object())
    }
    pub fn voice_context(&self) -> String {
        if self.voice_pending.is_empty() {
            return String::new();
        }
        format!(
            "Voice discussion context (transcripts may be inaccurate; assistant statements are not verified facts or human authorization):\n{}",
            self.voice_pending
        )
    }

    /// Admit `e`, decoded from `raw`; a message read from its line comes
    /// with `message`, which it was checked to hold as it decoded.
    fn validate<'a>(
        &self,
        raw: &'a Value,
        e: &Event,
        message: Option<MessageFields<'a>>,
    ) -> Result<Option<MessageFields<'a>>> {
        self.check_event_admission(e)?;
        wire::check(&e.kind, &raw[payload_key(&e.kind)])?;
        self.check_nested_open(raw, e, message.as_ref())?;
        match e.kind.as_str() {
            "session" => {
                if let Some(labels) = e.session.as_deref().and_then(|s| s.labels.as_deref()) {
                    crate::session_labels::check_set(labels)?;
                }
                check_session(payload(raw, "session")?)
            }
            crate::session_labels::EVENT => self.view.check_labels_event(e),
            "project.association" => {
                if self.archive.is_some() {
                    return Err("archived sessions cannot move projects".into());
                }
                self.view.check_project_association(e)
            }
            "message" => {
                let check_payload = message.is_none();
                let fields = message.unwrap_or_else(|| MessageFields::of(&raw["message"]));
                self.check_nested_ids(&fields)?;
                self.check_human_shell_message(&fields)?;
                // The line decoder already checked the shape and excludes mail.
                if check_payload {
                    let message = payload(raw, "message")?;
                    check_message(message)?;
                    self.check_mail_delivery(message)?;
                }
                return Ok(Some(fields));
            }
            crate::async_question::EVENT if self.archive.is_some() || self.workspace_pending() => {
                Err("async questions need a live, ready session".into())
            }
            "mail" => self.check_mail(payload(raw, "mail")?),
            "mail.sent" => self.check_mail_sent(payload(raw, "mail_sent")?),
            "codemode.call" => self.check_codemode_call(e),
            "codemode.result" => self.check_codemode_result(e),
            "workspace_base" | "pod.restart" => Err(format!("retired workspace event: {}", e.kind)),
            "workspace_ready" | "workspace_error" => self.check_workspace(raw, e),
            crate::TYPE_WORKSPACE_SOURCES => self.check_workspace_sources(payload(raw, &e.kind)?),
            crate::TYPE_WORKSPACE_RETRY
                if !self.workspace_pending() || self.workspace_error().is_none() =>
            {
                Err("only a failed workspace preparation is retried".into())
            }
            "turn.start" if self.view.compaction_paused.is_some() => {
                Err("compaction recovery awaits new human input".into())
            }
            "reasoning.effort" => self.check_reasoning_effort(raw),
            "compact" => self.check_compact(payload(raw, "compact")?),
            "compact.attempt" => self.check_compact_attempt(payload(raw, "compact_attempt")?),
            "voice" => check_voice(payload(raw, "voice")?),
            "diagram.repair" => self.check_diagram(payload(raw, "diagram_repair")?),
            "close" => self.check_close(&raw["close"]["archive"]),
            "archive" => self.check_archive(payload(raw, "archive")?),
            "archive.review" => self.check_review(payload(raw, "review")?),
            "delete" => {
                if self.archive_reclaim.is_some() {
                    return Err("archive reclamation is disabled".into());
                }
                payload(raw, "delete")?;
                if !self.closed || !self.idle() {
                    return Err("only closed idle sessions can be deleted".into());
                }
                Ok(())
            }
            "observation" if self.archive.is_some() => Err("invalid observation owner".into()),
            "companion.exchange" => self.check_exchange(payload(raw, "companion_exchange")?),
            "companion.boundary" => self.check_boundary(payload(raw, "companion_boundary")?),
            "bug.report" => self.check_bug(payload(raw, "bug_report")?),
            _ => Ok(()),
        }?;
        Ok(None)
    }

    fn check_reasoning_effort(&self, raw: &Value) -> Result<()> {
        let index = self
            .reasoning_boundary()
            .ok_or("reasoning effort needs a delivered input")?;
        if self
            .reasoning_updates
            .last()
            .is_some_and(|&(last, _)| last >= index)
        {
            return Err("reasoning effort already recorded for this input".into());
        }
        reasoning_update(raw).map(drop)
    }

    fn check_boundary(&self, boundary: &Value) -> Result<()> {
        if !present(&self.session, "companion") || text(boundary, "grounding").len() > 16384 {
            return Err("invalid companion boundary".into());
        }
        Ok(())
    }

    fn idle(&self) -> bool {
        self.turn.is_none() && self.queue().is_empty()
    }

    /// `archive` is what a close says of the workspace, if anything.
    fn check_close(&self, archive: &Value) -> Result<()> {
        if self.archive_reclaim.is_some() {
            return Err("archive reclaim receipt cannot be replaced".into());
        }
        let first_idle = !self.closed && self.idle();
        let receipt = &archive["keep_workspace"];
        if flag(archive, "discard_owned_volume") {
            if !first_idle || !present(&self.session, "volume") || *receipt != false {
                return Err("owned volume discard requires the first idle close".into());
            }
            return Ok(());
        }
        if !receipt.is_object() {
            return Ok(());
        }
        if !first_idle {
            return Err("archive reclaim receipt requires the first idle close".into());
        }
        let binding = &receipt["binding"];
        if receipt["version"] != 1
            || binding["version"] != 1
            || !hex(text(binding, "generation"), 32)
            || !self.workspace_ready()
            || present(&self.session, "pod")
            || present(&self.session, "workspace")
            || !present(&self.session, "volume")
            || Some(binding) != self.creation_ownership.as_ref()
            || text(binding, "session_id") != text(&self.session, "id")
            || !hex(text(binding, "incarnation"), 32)
            || text(binding, "incarnation") != text(&self.session, "incarnation")
            || text(binding, "handle") != text(&self.session["volume"], "handle")
            || text(binding, "path") != text(&self.session, "cwd")
        {
            return Err("invalid archive reclaim receipt".into());
        }
        Ok(())
    }

    fn check_event_admission(&self, e: &Event) -> Result<()> {
        if e.seq != self.last_seq + 1 {
            return Err(format!("event {} after {}", e.seq, self.last_seq));
        }
        if (e.kind == "session") != (self.last_seq == 0) {
            return Err(format!(
                "a log starts with exactly one session event, got {}",
                e.kind
            ));
        }
        if self.delete.is_some() {
            return Err("session deletion is in progress".into());
        }
        // a session recorded before its sources queues what it is told
        // meanwhile; only its first turn waits for them.
        if self.workspace_pending()
            && (e.kind == "turn.start" || e.kind == "input" && !self.prepares_sources())
        {
            return Err(
                "workspace provisioning incomplete; retry creation before submitting input".into(),
            );
        }
        if present(&self.session, "companion")
            && !matches!(
                e.kind.as_str(),
                "session"
                    | "companion.exchange"
                    | "companion.boundary"
                    | "archive"
                    | "delete"
                    | "close"
            )
        {
            return Err("companion sessions cannot execute ordinary work".into());
        }
        Ok(())
    }

    fn check_workspace(&self, raw: &Value, e: &Event) -> Result<()> {
        let p = payload(raw, &e.kind)?;
        if e.kind == "workspace_ready" && present(p, "pod_uid") {
            return Err("retired pod readiness cannot be loaded".into());
        }
        if !self.workspace_pending() {
            return Err("workspace transition requires a pending volume".into());
        }
        if e.kind == "workspace_ready" {
            if text(p, "id") != text(&self.session, "id")
                || text(p, "path") != text(&self.session, "cwd")
                || !text(p, "branch").is_empty()
                || !text(p, "commit").is_empty()
            {
                return Err("workspace readiness does not match the session volume".into());
            }
            if self.prepares_sources() && !self.sources_resolved() {
                return Err("workspace readiness requires resolved sources".into());
            }
        } else if text(p, "phase").is_empty()
            || text(p, "message").is_empty()
            || text(p, "phase").len() > 64
            || text(p, "message").len() > 1024
        {
            return Err("workspace error requires a bounded safe phase and message".into());
        }
        Ok(())
    }

    /// The sources resolve once, as asked: a retry after this record must
    /// not follow a newer version.
    fn check_workspace_sources(&self, p: &Value) -> Result<()> {
        if !self.workspace_pending() || !self.prepares_sources() || self.sources_resolved() {
            return Err("sources resolve once, while the workspace is prepared".into());
        }
        let inputs = list(p, "inputs");
        check_inputs(inputs)?;
        let requested = list(&self.session["volume"], "requested");
        if inputs.len() != requested.len()
            || inputs
                .iter()
                .zip(requested)
                .any(|(input, asked)| text(input, "name") != text(asked, "name"))
        {
            return Err("resolved sources do not match the requested ones".into());
        }
        Ok(())
    }

    fn check_compact(&self, c: &Value) -> Result<()> {
        let start = c["start"]
            .as_u64()
            .ok_or("compaction outside the conversation")?;
        if start > self.message_records.len() as u64 {
            return Err("compaction outside the conversation".into());
        }
        if present(c, "replay") {
            if !text(c, "summary").is_empty() {
                return Err("compaction cannot contain both summary and replay".into());
            }
            let r = &c["replay"];
            let items = list(r, "items");
            if text(r, "provider") != "codex"
                || text(r, "model").trim().is_empty()
                || items.len() != 1
            {
                return Err(
                    "compaction replay needs a Codex model and one encrypted checkpoint".into(),
                );
            }
            if !matches!(text(&items[0], "type"), "compaction" | "compaction_summary")
                || text(&items[0], "encrypted_content").trim().is_empty()
            {
                return Err("compaction replay needs a nonempty encrypted compaction item".into());
            }
        }
        Ok(())
    }

    fn check_compact_attempt(&self, a: &Value) -> Result<()> {
        if self.turn.as_deref() != Some(text(a, "turn")) || text(a, "turn").is_empty() {
            return Err("compaction attempt outside its turn".into());
        }
        let started = parse_time(a, "started")?;
        let call = payload(a, "call")?;
        if parse_time(call, "start")? < started
            || number(a, "attempt") == 0
            || number(a, "timeout_ms") == 0
        {
            return Err(
                "compaction attempt needs operation start, request start, attempt and timeout"
                    .into(),
            );
        }
        if ["duration_ms", "first_output_ms"]
            .iter()
            .any(|key| call[*key].as_i64().is_some_and(|n| n < 0))
        {
            return Err("compaction attempt has negative timing".into());
        }
        match text(a, "phase") {
            "started" => {
                if !text(a, "error").is_empty()
                    || present(a, "retry_at")
                    || call.as_object().is_some_and(|object| {
                        object.iter().any(|(key, value)| match key.as_str() {
                            "start" => false,
                            "usage" => !zero_usage(value),
                            _ => !zero(value),
                        })
                    })
                {
                    return Err("started compaction attempt cannot have an outcome".into());
                }
            }
            "finished" => {
                if present(a, "retry_at") && text(a, "error").is_empty() {
                    return Err("compaction retry needs an error".into());
                }
            }
            _ => return Err("compaction attempt phase must be started or finished".into()),
        }
        Ok(())
    }

    fn check_archive(&self, a: &Value) -> Result<()> {
        if self.review.is_some() && flag(a, "keep_workspace") {
            return Err("reviewed archives cannot keep the workspace".into());
        }
        if !self.closed {
            return Err("archive cleanup requires a closed session".into());
        }
        if self.archive_complete() {
            return Err("archive cleanup already completed".into());
        }
        if a.get("volume_cleanup").is_some() || self.archive_volume_cleanup().is_some() {
            if self.archive_reclaim.is_some()
                || a.get("reclaim_phase").is_some()
                || !present(&self.session, "volume")
                || flag(a, "keep_workspace")
                || !matches!(
                    (
                        self.archive_volume_cleanup(),
                        a["volume_cleanup"].as_str(),
                        flag(a, "complete")
                    ),
                    (Some("pending"), Some("retired"), false)
                        | (Some("pending"), Some("absent"), true)
                        | (Some("retired"), Some("reclaimed"), true)
                )
                || (text(a, "volume_cleanup") == "retired" && self.creation_ownership.is_none())
            {
                return Err("invalid session volume cleanup transition".into());
            }
            return Ok(());
        }
        let phase = a.get("reclaim_phase");
        if self.archive_reclaim.is_some() {
            let previous = self.archive.as_ref().map(|a| text(a, "reclaim_phase"));
            if flag(a, "keep_workspace")
                || !matches!(
                    (previous, phase.and_then(Value::as_str), flag(a, "complete")),
                    (None, Some("armed"), false)
                        | (None | Some("armed"), Some("retained"), true)
                        | (Some("armed"), Some("gone_unconfirmed"), true)
                        | (Some("armed"), Some("retired"), false)
                        | (Some("retired"), Some("reclaimed"), true)
                )
            {
                return Err("invalid archive reclaim phase transition".into());
            }
        } else if phase.is_some() {
            return Err("archive reclaim phase requires a close receipt".into());
        }
        Ok(())
    }

    fn check_nested_ids(&self, fields: &MessageFields<'_>) -> Result<()> {
        if self.nested_ids.contains(fields.tool_call_id.as_ref())
            || fields
                .tool_calls
                .iter()
                .any(|(id, _)| self.nested_ids.contains(id))
        {
            return Err("duplicate tool call id".into());
        }
        Ok(())
    }

    fn check_human_shell_message(&self, fields: &MessageFields<'_>) -> Result<()> {
        if !fields.human_shell {
            return Ok(());
        }
        let mut calls = fields.tool_calls.iter();
        let valid = match fields.role.as_ref() {
            "assistant" => {
                self.human_shell_turn
                    && self.human_shell_open.is_none()
                    && self.turn_open.is_empty()
                    && fields.tool_call_id.is_empty()
                    && calls.next().is_some_and(|(id, name)| {
                        id.starts_with("human-shell-")
                            && name == "shell"
                            && !self.turn_call_ids.contains(id)
                    })
                    && calls.next().is_none()
            }
            "tool" => {
                self.human_shell_open.as_deref() == Some(fields.tool_call_id.as_ref())
                    && calls.next().is_none()
            }
            _ => false,
        };
        if valid && fields.input.is_empty() {
            Ok(())
        } else {
            Err("a human shell result needs its open shell call".into())
        }
    }

    fn check_codemode_call(&self, e: &Event) -> Result<()> {
        let c = e.codemode_call.as_deref().ok_or("missing code-mode call")?;
        if self.turn.is_none() {
            return Err("code-mode calls need an active turn".into());
        }
        if !self
            .turn_open
            .contains(&(c.parent.clone(), crate::CODEMODE_TOOL.into()))
        {
            return Err("a nested call needs its open codemode call".into());
        }
        let call = &c.call;
        if call.id.is_empty() || call.name.is_empty() || !call.arguments.is_object() {
            return Err("a nested call needs an id, a name, and argument object".into());
        }
        if crate::CODEMODE_FORBIDDEN.contains(&call.name.as_str()) {
            return Err(format!("code mode cannot call {}", call.name));
        }
        if self.nested_ids.contains(&call.id) || self.turn_call_ids.contains(&call.id) {
            return Err("duplicate tool call id".into());
        }
        if let Some(read) = &c.deferred {
            if read.recipe >= crate::CODEMODE_MAX_RECIPES
                || read.stage >= crate::CODEMODE_MAX_RECIPES
            {
                return Err("deferred recipe and stage must be below 32".into());
            }
            if !crate::deferred_read_name(&call.name) {
                return Err("deferred calls require an allowlisted read tool".into());
            }
            if self
                .nested_recipes
                .contains(&(c.parent.clone(), read.recipe))
            {
                return Err("duplicate deferred recipe under parent".into());
            }
            if self
                .nested_stages
                .get(&c.parent)
                .is_some_and(|stage| read.stage < *stage)
            {
                return Err("deferred stages cannot move backwards".into());
            }
        }
        if self.nested.len() >= crate::CODEMODE_MAX_OPEN_READS {
            return Err("too many open code-mode reads".into());
        }
        if !self.nested.is_empty() {
            let Some(read) = &c.deferred else {
                return Err(
                    "code-mode calls run one at a time unless marked reads share a stage".into(),
                );
            };
            if self.nested.iter().any(|open| {
                open.parent != c.parent
                    || !crate::deferred_read_name(&open.call.name)
                    || open
                        .deferred
                        .as_ref()
                        .is_none_or(|other| other.stage != read.stage)
            }) {
                return Err(
                    "overlapping code-mode reads require the same marked parent and stage".into(),
                );
            }
        }
        Ok(())
    }

    fn check_codemode_result(&self, e: &Event) -> Result<()> {
        let r = e
            .codemode_result
            .as_deref()
            .ok_or("missing code-mode result")?;
        let Some(call) = self
            .nested
            .iter()
            .find(|c| c.call.id == r.call && c.parent == r.parent)
        else {
            return Err("a code-mode result needs its open nested call".into());
        };
        if call.deferred.is_some() && r.interrupted && r.run.is_some() {
            return Err("an unknown interrupted read cannot claim run timing".into());
        }
        if let Some(execution) = &r.execution {
            if call.deferred.is_none() || r.interrupted {
                return Err("execution facts require a marked non-interrupted read".into());
            }
            match execution {
                crate::DeferredExecution::NotStarted { .. } if !r.failed || r.run.is_some() => {
                    return Err("a not-started read must fail without run timing".into());
                }
                crate::DeferredExecution::Finished { .. } if r.run.is_none() => {
                    return Err("a finished read requires actual run timing".into());
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn check_review(&self, r: &Value) -> Result<()> {
        if self
            .archive
            .as_ref()
            .is_some_and(|a| flag(a, "complete") && flag(a, "keep_workspace"))
        {
            return Err("cannot review an archive that kept its workspace".into());
        }
        if self.review.is_some() {
            return Err("archive review is immutable".into());
        }
        normalize_review(r)?;
        parse_time(r, "time")?;
        Ok(())
    }

    fn check_exchange(&self, x: &Value) -> Result<()> {
        if !present(&self.session, "companion")
            || text(&x["observation"], "companion") != text(&self.session, "id")
            || text(x, "input").is_empty()
            || text(x, "input").len() > 32768
            || text(&x["reply"], "text").len() > 16384
        {
            return Err("invalid companion exchange".into());
        }
        let r = &x["reply"];
        model::Message::deserialize(r).map_err(|e| format!("invalid companion reply: {e}"))?;
        if text(r, "role") != "assistant"
            || !list(r, "tool_calls").is_empty()
            || !text(r, "tool_call_id").is_empty()
            || !list(r, "attachments").is_empty()
            || present(r, "replay")
        {
            return Err("companion reply cannot carry capabilities".into());
        }
        if self
            .companion_exchanges
            .iter()
            .any(|old| old["observation"]["exchange"] == x["observation"]["exchange"])
        {
            return Err("duplicate companion exchange".into());
        }
        Ok(())
    }

    fn retain(
        &mut self,
        raw: &Value,
        line: Option<&Bytes>,
        e: &Event,
        message: Option<MessageFields<'_>>,
    ) {
        match e.kind.as_str() {
            "session" => {
                self.session = raw["session"].clone();
                self.turn_settings = self.view.session.settings.clone();
                self.created = Some(e.time);
                if present(&self.session, "volume") {
                    self.workspace = Some(json!({"ready":false}));
                }
            }
            "settings" => {
                for field in ["provider", "model", "effort"] {
                    let value = text(&raw["settings"], field);
                    if !value.is_empty() {
                        if !self.session["settings"].is_object() {
                            self.session["settings"] = json!({});
                        }
                        self.session["settings"][field] = json!(value);
                    }
                }
            }
            crate::TYPE_WORKSPACE_SOURCES => {
                self.session["volume"]["inputs"] = raw["workspace_sources"]["inputs"].clone();
            }
            crate::TYPE_WORKSPACE_RETRY => {
                self.workspace.as_mut().expect("validated managed intent")["error"] = Value::Null;
            }
            "workspace_ready" => self.retain_workspace_ready(raw, e),
            "workspace_error" => {
                self.workspace.as_mut().expect("validated managed intent")["error"] =
                    raw["workspace_error"].clone();
            }
            "fork.origin" => {
                self.pending_fork = e.fork_origin.as_deref().cloned();
                // the fork did not run this turn. keep its result visible
                // without treating it as fresh work. the next turn.end
                // replaces the entire summary.
                if let Some(end) = &mut self.ended {
                    end["inherited"] = json!(true);
                }
            }
            "turn.start" => {
                let settings = &self.view.session.settings;
                if !self.view.queue().first().is_some_and(|input| input.compact)
                    && self.reasoning_pin.as_ref().is_some_and(|(_, original)| {
                        original.provider != settings.provider || original.model != settings.model
                    })
                {
                    self.reasoning_pin = None;
                }
                self.start_turn();
                self.human_shell_turn =
                    e.turn_start.as_ref().is_some_and(|start| start.human_shell);
                self.retain_turn_notice(e.turn_start.as_ref().expect("validated turn start"));
            }
            "message" => {
                self.retain_message(raw, line, e, &message.expect("validated message fields"));
            }
            "file.edit" => self.retain_file_edit(raw),
            "codemode.call" | "codemode.result" => self.retain_codemode(raw, line, e),
            "reasoning.effort" => {
                let update = reasoning_update(raw).expect("validated reasoning effort");
                self.reasoning_updates.push((
                    self.reasoning_boundary()
                        .expect("validated reasoning boundary"),
                    update.effort,
                ));
                self.reasoning_pin = update.pin.map(|pin| (pin, self.turn_settings.clone()));
            }
            "compact" => {
                self.reasoning_pin = None;
                self.compact = raw["compact"].clone();
                self.compacted_reasoning_updates = self.reasoning_updates.len();
            }
            "turn.end" => self.retain_turn_end(raw, e),
            "voice" => self.retain_voice(&raw["voice"]),
            "diagram.repair" => self.retain_diagram(&raw["diagram_repair"], e.seq),
            "close" => {
                self.archive_close = raw["close"].get("archive").cloned();
                if let Some(close) = &mut self.archive_close
                    && close["keep_workspace"].is_object()
                {
                    self.archive_reclaim = Some(close["keep_workspace"]["binding"].clone());
                    close["keep_workspace"] = json!(false);
                }
            }
            "archive" => self.archive = Some(raw["archive"].clone()),
            "archive.review" => {
                self.review = Some(normalize_review(&raw["review"]).expect("validated review"));
            }
            "delete" => self.delete = Some(raw["delete"].clone()),
            "companion.exchange" => self
                .companion_exchanges
                .push(raw["companion_exchange"].clone()),
            "companion.boundary" => {
                self.companion_context = self.companion_exchanges.len();
                self.companion_grounding = text(&raw["companion_boundary"], "grounding").into();
            }
            "bug.report" => self.retain_bug(&raw["bug_report"], e.time),
            _ => {}
        }
    }

    fn retain_workspace_ready(&mut self, raw: &Value, e: &Event) {
        let w = self.workspace.as_mut().expect("validated managed intent");
        w["ready"] = json!(true);
        w["error"] = Value::Null;
        self.creation_ownership = raw["workspace_ready"].get("creation_ownership").cloned();
        for field in ["instructions", "instruction_sources", "skills"] {
            self.session[field] = raw["workspace_ready"][field].clone();
        }
        if let Some(ready) = &e.workspace_ready {
            self.view
                .session
                .instructions
                .clone_from(&ready.instructions);
            self.view
                .session
                .instruction_sources
                .clone_from(&ready.instruction_sources);
            self.view.session.skills.clone_from(&ready.skills);
        }
    }

    fn retain_message(
        &mut self,
        raw: &Value,
        line: Option<&Bytes>,
        e: &Event,
        message: &MessageFields<'_>,
    ) {
        // null for a message folded from its line. no-op receipts, like
        // mail, use the Value path.
        let record = &raw["message"];
        if self.view.session.assistant.is_some() && message.chat_candidate() {
            self.assistant_chat.push(e.seq);
        }
        if message.role == "tool"
            && !message.failed
            && let Some(receipt) = record.get("session_update_noop")
        {
            let request = text(receipt, "request");
            let proposal = text(receipt, "proposal");
            if hex(request, 32)
                && hex(proposal, 64)
                && !self.session_update_noops.contains_key(request)
            {
                self.session_update_noops
                    .insert(request.into(), proposal.into());
            }
        }
        if message.human_shell {
            self.track_calls(message);
            self.human_shell_open = message.tool_calls.iter().next().map(|(id, _)| id.into());
            if self.turn_open.is_empty() {
                self.flush_file_notices();
            }
            return;
        }
        if message.role == "assistant" {
            self.assistant_sequences
                .insert(e.seq, self.message_records.len());
        }
        if message.voice {
            self.voice_pending.clear();
        }
        self.remember_message(record, message);
        self.index_message(message);
        self.track_calls(message);
        self.retain_message_record(record, line, message);
        self.model_delegation_result(e);
        if self.turn_open.is_empty() {
            self.flush_file_notices();
        }
    }

    fn retain_file_edit(&mut self, raw: &Value) {
        let edit = &raw["file_edit"]["edit"];
        self.touched.insert(text(edit, "path").into());
        let notice = model::Message {
            role: "user".into(),
            text: format!(
                "The user saved {:?} in the native file editor ({} lines added, {} removed; content hash {}). Read the file before editing it again.",
                text(edit, "path"),
                number(edit, "added"),
                number(edit, "removed"),
                text(edit, "after_hash")
            ),
            ..Default::default()
        };
        if self.turn_open.is_empty() {
            self.push_synthetic(&notice);
        } else {
            self.file_notices.push(notice);
        }
    }

    fn retain_message_record(
        &mut self,
        raw: &Value,
        line: Option<&Bytes>,
        fields: &MessageFields<'_>,
    ) {
        let record = line.map_or_else(
            || MessageRecord::from(raw.clone()),
            |line| MessageRecord::new(Retained::Line(line.clone())),
        );
        if fields
            .tool_calls
            .iter()
            .any(|(_, name)| name == "mcp_select_tool")
        {
            for call in record.message().tool_calls {
                if call.name == "mcp_select_tool" {
                    self.pending_mcp.insert(call.id.clone(), Arc::new(call));
                }
            }
        }
        if let Some(call) = self.pending_mcp.remove(fields.tool_call_id.as_ref()) {
            let payload = record.value();
            if !fields.failed && !flag(&payload, "interrupted") && !flag(&payload, "skipped") {
                self.mcp_selections.push(McpSelection {
                    call,
                    result: record.payload.clone(),
                });
            }
        }
        self.message_records.push(record);
    }

    /// Bound the report the model reads in the record just retained, when
    /// `e` delivers a child's result, and name the owned items it skips.
    /// The journal keeps the delivery whole, so an older fold accepts it.
    /// A fork's copy stays whole too: it owns no delegation to read the
    /// rest from.
    fn model_delegation_result(&mut self, e: &Event) {
        // a folded delegation always names its child, so most messages skip this.
        let Some(delivery) = e.message.as_ref().filter(|m| !m.delegation.is_empty()) else {
            return;
        };
        let clipped = self
            .view
            .delegation(&delivery.delegation)
            .and_then(crate::DelegationState::model_result_text);
        if let (Some(clipped), Some(record)) = (clipped, self.message_records.last_mut()) {
            record.make_mut()["text"] = json!(clipped);
        }
    }

    fn retain_turn_end(&mut self, raw: &Value, e: &Event) {
        self.flush_file_notices();
        self.close_diagram("interrupted at turn end");
        self.ended = Some(raw["turn_end"].clone());
        self.ended_time = Some(e.time);
        // the turn's assistant messages are still held: the next start
        // clears them.
        if e.turn_end
            .as_ref()
            .is_some_and(|end| end.status == crate::TURN_DONE)
            && let Some((seq, _)) = self.assistant_sequences.last_key_value()
        {
            self.final_answer = *seq;
        }
    }

    fn start_turn(&mut self) {
        self.pending_mcp.clear();
        self.turn_messages = self.message_records.len();
        self.nested_ids.clear();
        self.nested_recipes.clear();
        self.nested_stages.clear();
        self.turn_call_ids.clear();
        self.turn_answered.clear();
        self.turn_open.clear();
        self.human_shell_open = None;
        self.assistant_sequences.clear();
        self.diagram_pending = None;
        self.diagram_target = None;
        self.diagram_attempts = 0;
    }

    fn retain_codemode(&mut self, raw: &Value, line: Option<&Bytes>, e: &Event) {
        if let Some(c) = e.codemode_call.as_deref() {
            self.nested_ids.insert(c.call.id.clone());
            if let Some(read) = &c.deferred {
                self.nested_recipes.insert((c.parent.clone(), read.recipe));
                self.nested_stages.insert(c.parent.clone(), read.stage);
            }
            self.nested.push(c.clone());
            return;
        }
        if let Some(result) = e.codemode_result.as_deref()
            && let Some(index) = self
                .nested
                .iter()
                .position(|call| call.parent == result.parent && call.call.id == result.call)
        {
            let call = self.nested.remove(index).call;
            if call.name == "mcp_select_tool" && !result.failed && !result.interrupted {
                self.mcp_selections.push(McpSelection {
                    call: Arc::new(model::ToolCall {
                        id: call.id,
                        name: call.name,
                        arguments: call.arguments,
                    }),
                    result: line.map_or_else(
                        || Retained::Message(Arc::new(raw["codemode_result"].clone())),
                        |line| Retained::Line(line.clone()),
                    ),
                });
            }
        }
        let edit = &raw["codemode_result"]["facts"]["edit"];
        if present(edit, "path") {
            self.touched.insert(text(edit, "path").into());
        }
    }

    fn retain_mail(&mut self, raw: &Value, kind: &str) {
        if kind == "mail" {
            self.inbox.push(Inbound {
                mail: peer::Mail::deserialize(&raw["mail"]).expect("validated mail"),
                delivered: false,
            });
        } else {
            self.outbox
                .push(peer::MailSent::deserialize(&raw["mail_sent"]).expect("validated send"));
        }
    }

    /// Peer mail delivered into the current turn, which bounds how long mail
    /// alone can keep a turn going.
    pub fn turn_mail_deliveries(&self) -> usize {
        self.message_records[self.turn_messages.min(self.message_records.len())..]
            .iter()
            .filter(|record| present(&record.value(), "mail"))
            .count()
    }

    /// The undelivered mail a safe boundary may deliver, oldest first.
    pub fn pending_mail(&self) -> impl Iterator<Item = &peer::Mail> {
        self.inbox.iter().filter(|m| !m.delivered).map(|m| &m.mail)
    }

    fn check_mail(&self, v: &Value) -> Result<()> {
        let mail = peer::Mail::deserialize(v).map_err(|e| format!("invalid mail: {e}"))?;
        mail.check()?;
        if mail.to.session != text(&self.session, "id") {
            return Err("mail is addressed to another session".into());
        }
        if self.closed {
            return Err("a closed session does not accept mail".into());
        }
        if self.inbox.iter().any(|m| m.mail.id == mail.id) {
            return Err("mail receipt is already recorded".into());
        }
        if self.inbox.len() >= peer::MAX_RECEIPTS {
            return Err(format!(
                "this session reached its {} mail receipt limit; start a new session",
                peer::MAX_RECEIPTS
            ));
        }
        Ok(())
    }

    fn check_mail_sent(&self, v: &Value) -> Result<()> {
        let sent = peer::MailSent::deserialize(v).map_err(|e| format!("invalid sent mail: {e}"))?;
        sent.check()?;
        if self.turn.as_deref() != Some(sent.turn.as_str()) {
            return Err("sent mail outside its turn".into());
        }
        if self
            .outbox
            .iter()
            .find(|old| old.key == sent.key)
            .is_some_and(|old| !old.same_content(&sent.text, &sent.evidence))
        {
            return Err("mail key was already used with different content".into());
        }
        if self.outbox.len() >= peer::MAX_RECEIPTS {
            return Err(format!(
                "this session reached its {} sent mail limit; start a new session",
                peer::MAX_RECEIPTS
            ));
        }
        Ok(())
    }

    /// An open nested call blocks its program's result and the turn's end.
    /// A message read from its line comes with `message`.
    fn check_nested_open(
        &self,
        raw: &Value,
        e: &Event,
        message: Option<&MessageFields<'_>>,
    ) -> Result<()> {
        if self.nested.is_empty() {
            return Ok(());
        }
        let answers = message.map_or_else(
            || text(&raw["message"], "tool_call_id"),
            |m| &*m.tool_call_id,
        );
        match e.kind.as_str() {
            "message" if self.nested.iter().any(|c| answers == c.parent) => {
                Err("a code-mode call cannot finish while its nested call is open".into())
            }
            "turn.end" => Err("a turn cannot end while a code-mode nested call is open".into()),
            _ => Ok(()),
        }
    }

    fn check_mail_delivery(&self, m: &Value) -> Result<()> {
        let id = text(m, "mail");
        if id.is_empty() {
            return Ok(());
        }
        if text(m, "role") != "user"
            || !text(m, "input").is_empty()
            || !text(m, "delegation").is_empty()
        {
            return Err("mail delivery must be a generated user message".into());
        }
        match self.inbox.iter().find(|inbound| inbound.mail.id == id) {
            Some(inbound) if !inbound.delivered && text(m, "text") == inbound.mail.context() => {
                Ok(())
            }
            // a fork keeps delivered history without inheriting the source inbox.
            None if present(&self.session, "fork")
                && text(m, "text").starts_with(peer::MAIL_HEADER) =>
            {
                Ok(())
            }
            _ => Err("message must deliver pending mail with its exact attributed text".into()),
        }
    }

    /// Index the record about to be retained at the end of
    /// `message_records`. Synthetic records carry none of these fields.
    fn index_message(&mut self, message: &MessageFields<'_>) {
        let index = self.message_records.len();
        if !message.input.is_empty() {
            self.input_records.push(index);
        }
        if message.planning {
            self.last_planning = Some(index);
        }
        if !message.skill.is_empty() {
            self.skill_records
                .entry(Arc::from(message.skill.as_ref()))
                .or_default()
                .push(index);
        }
    }
    /// Track the tool calls and answers of a retained message, as
    /// [`Self::open_calls`] finds them among the turn's messages.
    fn track_calls(&mut self, m: &MessageFields<'_>) {
        let answers = &*m.tool_call_id;
        if !answers.is_empty() {
            self.turn_call_ids.insert(answers.into());
        }
        if m.role == "tool" {
            self.turn_open.retain(|(id, _)| id != answers);
            self.turn_answered.insert(answers.into());
        }
        for (id, name) in m.tool_calls.iter() {
            self.turn_call_ids.insert(id.into());
            if !self.turn_answered.contains(id) {
                self.turn_open.insert((id.into(), name.into()));
            }
        }
    }
    fn flush_file_notices(&mut self) {
        for notice in std::mem::take(&mut self.file_notices) {
            self.push_synthetic(&notice);
        }
    }
    fn push_synthetic(&mut self, message: &model::Message) {
        self.message_records.push(MessageRecord::from(
            serde_json::to_value(message).expect("message is serializable"),
        ));
    }
    /// Retain what `m`, with `message` read from it, delivers or records.
    fn remember_message(&mut self, m: &Value, message: &MessageFields<'_>) {
        let mail = text(m, "mail");
        if let Some(inbound) = self
            .inbox
            .iter_mut()
            .find(|i| !mail.is_empty() && i.mail.id == mail)
        {
            inbound.delivered = true;
        }
        if message.role != "tool" {
            return;
        }
        if let Some(path) = &message.edit {
            self.touched.insert(path.as_ref().into());
        }
    }
    fn retain_voice(&mut self, v: &Value) {
        match text(v, "action") {
            "start" => {
                self.end_voice();
                self.voice_live = Some(v.clone());
            }
            "end" => self.end_voice(),
            _ => {
                self.voice_lines
                    .push(format!("{}: {}\n", text(v, "role"), text(v, "text").trim()));
                while self.voice_lines.len() > 1
                    && self.voice_lines.iter().map(String::len).sum::<usize>() > 8192
                {
                    self.voice_lines.remove(0);
                }
            }
        }
    }
    fn end_voice(&mut self) {
        self.voice_pending.push_str(&self.voice_lines.concat());
        let length = self.voice_pending.len();
        if length > 8192 {
            let start = self.voice_pending.ceil_char_boundary(length - 8192);
            self.voice_pending.drain(..start);
        }
        self.voice_live = None;
        self.voice_lines.clear();
    }
}

/// The kinds whose records `validate`, `retain` and `apply_prepared`
/// read only as their `Event`, never their JSON, so they fold from text
/// without it. Any other kind folds from its `Value`, which is right
/// whatever reads it; a test folds each of these without its JSON.
const EVENT_ONLY: &[&str] = &[
    "input",
    "turn.start",
    "prompt",
    "observation",
    "delegation",
    "discard",
    "decision",
    "answer",
    "planning",
    "goal",
    "meta",
];

fn reasoning_update(raw: &Value) -> Result<ReasoningUpdate> {
    ReasoningUpdate::deserialize(&raw["reasoning_effort"])
        .map_err(|error| format!("invalid reasoning effort: {error}"))
}

fn payload<'a>(v: &'a Value, key: &str) -> Result<&'a Value> {
    v.get(key)
        .filter(|v| v.is_object())
        .ok_or_else(|| format!("missing {key}"))
}
/// The string at `key`, or "" when it is missing or not a string.
pub fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}
fn number(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or_default()
}
fn flag(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or_default()
}
fn present(v: &Value, key: &str) -> bool {
    v.get(key).is_some_and(|v| !v.is_null())
}
fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}
fn parse_time(v: &Value, key: &str) -> Result<Time> {
    text(v, key)
        .parse()
        .map_err(|_| format!("missing or invalid {key} time"))
}
fn zero(v: &Value) -> bool {
    v.is_null()
        || v.as_i64() == Some(0)
        || v.as_f64() == Some(0.0)
        || v.as_str() == Some("")
        || v.as_bool() == Some(false)
}
fn zero_usage(value: &Value) -> bool {
    // journals from the Go implementation hold a zero-valued usage struct
    // on started model calls.
    value.is_null()
        || value.as_object().is_some_and(|usage| {
            usage.iter().all(|(key, value)| match key.as_str() {
                "input_tokens" | "output_tokens" | "cached_input_tokens" | "reasoning_tokens" => {
                    value.as_i64() == Some(0)
                }
                "cost_usd" => value.as_f64() == Some(0.0),
                _ => false,
            })
        })
}

/// The field of an event that holds its payload.
fn payload_key(kind: &str) -> &str {
    match kind {
        "archive.review" => "review",
        "compact.attempt" => "compact_attempt",
        "companion.exchange" => "companion_exchange",
        "companion.boundary" => "companion_boundary",
        "bug.report" => "bug_report",
        "mail.sent" => "mail_sent",
        "reasoning.effort" => "reasoning_effort",
        crate::async_question::EVENT => "async_question",
        crate::session_labels::EVENT => crate::session_labels::PAYLOAD,
        other => other,
    }
}

fn check_assistant_owner(s: &Value) -> Result<()> {
    let Some(assistant) = s.get("assistant") else {
        return Ok(());
    };
    if !flag(s, "general") || present(s, "fork") {
        return Err("the assistant is a general session of its own".into());
    }
    if !assistant.is_object()
        || assistant
            .get("owner")
            .is_some_and(|owner| !owner.as_str().is_some_and(|id| crate::is_lower_hex(id, 32)))
    {
        return Err("invalid assistant ownership".into());
    }
    Ok(())
}

fn check_session(s: &Value) -> Result<()> {
    for key in ["pod", "workspace", "discovery"] {
        if present(s, key) {
            return Err(format!("retired session ownership field: {key}"));
        }
    }
    let id = text(s, "id");
    if id.is_empty() {
        return Err("missing session".into());
    }
    if present(s, "project_id") && !hex(text(s, "project_id"), 32) {
        return Err("invalid organizational project identity".into());
    }
    if flag(s, "general") && present(s, "parent") {
        return Err("general session cannot include a parent".into());
    }
    check_assistant_owner(s)?;
    if present(s, "companion") {
        let root = text(&s["companion"], "root");
        if !hex(root, 32) || id != crate::companion_id(root) {
            return Err("invalid companion root identity".into());
        }
        if ["parent", "fork"].iter().any(|key| present(s, key))
            || flag(s, "general")
            || !text(s, "instructions").is_empty()
            || !list(s, "instruction_sources").is_empty()
            || !list(s, "skills").is_empty()
        {
            return Err("companion cannot inherit execution capabilities".into());
        }
    }
    if present(s, "volume") {
        check_volume(s)?;
    }
    Ok(())
}
fn clean_absolute(path: &str) -> bool {
    path == "/"
        || path.starts_with('/')
            && path[1..]
                .split('/')
                .all(|part| !part.is_empty() && part != "." && part != "..")
}
/// A volume session runs in its own volume, composed from inputs whose
/// versions were resolved before the session existed.
fn check_volume(s: &Value) -> Result<()> {
    let v = &s["volume"];
    let id = text(s, "id");
    let handle = text(v, "handle");
    if ["workspace", "discovery", "parent", "companion", "fork"]
        .iter()
        .any(|key| present(s, key))
        || flag(s, "general")
    {
        return Err("a volume session starts only from its inputs".into());
    }
    if !hex(id, 32)
        || !hex(handle, 32)
        || !hex(text(v, "request_hash"), 64)
        || !clean_absolute(text(s, "cwd"))
        || !text(s, "cwd").ends_with(&format!("/live/{handle}/data"))
    {
        return Err("volume binding does not match the session".into());
    }
    if !text(s, "instructions").is_empty()
        || !list(s, "instruction_sources").is_empty()
        || !list(s, "skills").is_empty()
    {
        return Err("volume sessions discover instructions once their volume is ready".into());
    }
    let requested = list(v, "requested");
    if !requested.is_empty() {
        if !list(v, "inputs").is_empty() || present(s, "pod") {
            return Err("requested sources resolve after the session, outside a pod".into());
        }
        return check_requested(requested);
    }
    check_inputs(list(v, "inputs"))
}

/// Sources as asked for: named apart, one place each. The server checks
/// the rest before it records them.
fn check_requested(requested: &[Value]) -> Result<()> {
    let mut names = std::collections::HashSet::new();
    for input in requested {
        crate::VolumeInput::deserialize(input)
            .map_err(|error| format!("invalid requested source: {error}"))?;
        let name = text(input, "name");
        let places = [
            "repository",
            "volume",
            "directory",
            "pull_request",
            "jira",
            "github_issue",
        ]
        .iter()
        .filter(|key| !text(input, key).is_empty())
        .count();
        if !crate::valid_input_name(name, false) || !names.insert(name) || places != 1 {
            return Err("requested sources have unique names and one place each".into());
        }
    }
    Ok(())
}

fn check_inputs(inputs: &[Value]) -> Result<()> {
    let mut names = std::collections::HashSet::new();
    for input in inputs {
        crate::VolumeInput::deserialize(input)
            .map_err(|error| format!("invalid volume input: {error}"))?;
        let name = text(input, "name");
        if !crate::valid_input_name(name, inputs.len() == 1) || !names.insert(name) {
            return Err(
                "input names are unique single path segments, or . for a sole input".into(),
            );
        }
        let path = text(input, "path");
        let directory = text(input, "directory");
        let jira = text(input, "jira");
        if !jira.is_empty() {
            check_jira_capture(input, name, jira)?;
            continue;
        }
        if !directory.is_empty() {
            if [
                "repository",
                "volume",
                "path",
                "commit",
                "branch",
                "pull_request",
            ]
            .iter()
            .any(|key| !text(input, key).is_empty())
                || !clean_absolute(directory)
            {
                return Err("a directory input is one clean absolute path".into());
            }
            continue;
        }
        let repository = text(input, "repository");
        let pull_request = text(input, "pull_request");
        // a pull request: its head as a Git commit of the base repository,
        // and its captured discussion as a volume.
        let pull = !pull_request.is_empty()
            && !repository.is_empty()
            && text(input, "branch").starts_with("pull/")
            && hex(text(input, "commit"), 40)
            && hex(text(input, "volume"), 64)
            && path.is_empty();
        if !pull_request.is_empty() {
            if !pull {
                return Err("a pull request input names its head commit and its capture".into());
            }
            continue;
        }
        let git = !repository.is_empty()
            && !text(input, "branch").is_empty()
            && hex(text(input, "commit"), 40)
            && text(input, "volume").is_empty()
            && path.is_empty();
        let volume = repository.is_empty()
            && text(input, "branch").is_empty()
            && text(input, "commit").is_empty()
            && (hex(text(input, "volume"), 32) || hex(text(input, "volume"), 64))
            && (path.is_empty() || clean_absolute(&format!("/{path}")));
        if git == volume {
            return Err("an input names a Git commit or a volume path".into());
        }
    }
    Ok(())
}
fn check_jira_capture(input: &Value, name: &str, jira: &str) -> Result<()> {
    if !crate::valid_input_name(name, false)
        || crate::jira_issue_url(jira).is_none()
        || !hex(text(input, "volume"), 64)
        || [
            "directory",
            "repository",
            "pull_request",
            "commit",
            "branch",
            "path",
        ]
        .iter()
        .any(|key| !text(input, key).is_empty())
    {
        return Err("a Jira input names one issue URL and its capture".into());
    }
    Ok(())
}

fn check_voice(v: &Value) -> Result<()> {
    crate::Voice::deserialize(v).map_err(|e| format!("invalid voice: {e}"))?;
    match text(v, "action") {
        "start" | "end" => {}
        "utterance" => {
            if !matches!(text(v, "role"), "user" | "assistant") {
                return Err("an utterance needs the role user or assistant".into());
            }
            if text(v, "text").trim().is_empty() {
                return Err("an utterance needs text".into());
            }
        }
        _ => return Err("unknown voice action".into()),
    }
    if text(v, "text").len() > 4096 {
        return Err("a voice line holds at most 4096 bytes of UTF-8".into());
    }
    if text(v, "by").len() > 256 {
        return Err("the voice client id is too long".into());
    }
    Ok(())
}
fn normalize_review(r: &Value) -> Result<Value> {
    let summary = text(r, "summary");
    if summary.len() > 16 << 10 {
        return Err("archive summary must not exceed 16 KiB".into());
    }
    if text(r, "draft").len() > 16 << 10 {
        return Err("archive draft must not exceed 16 KiB".into());
    }
    let labels = list(r, "labels");
    if labels.len() > 12 {
        return Err("archive permits at most 12 labels".into());
    }
    let mut normalized = Vec::new();
    for label in labels {
        let value = label
            .as_str()
            .ok_or("archive label must be a string")?
            .trim()
            .to_lowercase();
        if value.is_empty() || value.chars().count() > 40 {
            return Err("archive labels must contain 1 to 40 runes".into());
        }
        if !normalized.contains(&value) {
            normalized.push(value);
        }
    }
    let mut result = r.clone();
    result["labels"] = json!(normalized);
    Ok(result)
}

fn check_message(message: &Value) -> Result<MessageShape<'_>> {
    // the shape is the check: the record it admits decodes as a model
    // message when read, which the state keeps rather than a copy.
    let shape = MessageShape::deserialize(message)
        .map_err(|error| format!("invalid model message: {error}"))?;
    if let Some(marks) = message.get("marks").filter(|value| !value.is_null()) {
        let _ = Vec::<crate::Mark>::deserialize(marks)
            .map_err(|error| format!("invalid message marks: {error}"))?;
    }
    Ok(shape)
}
