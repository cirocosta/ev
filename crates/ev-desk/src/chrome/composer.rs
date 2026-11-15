//! The composer at the bottom of the feed: a multi-line text field, the
//! stop button, and what the session waits for (an approval, a question).
//!
//! Follows `docs/ev-view/composer.md` for what exists today: Enter sends,
//! and during a turn steers it; Cmd-Enter queues the message for the next
//! turn; Shift-Enter inserts a newline; the field grows to ten lines and
//! then scrolls; the draft belongs to the session and survives switching
//! tabs and relaunching; Esc stops a running turn (and otherwise returns
//! focus to the feed); a running turn shows Stop.
//!
//! **Sending.** [`Composer::submit`] sends through the hub with a fresh
//! input id and keeps the text in the field. The field clears only when
//! the request is accepted; if it fails, the field keeps the text and the
//! product's sentence shows above it (`Could not send: <error>. Your
//! message is back in the box.`), and sending the same text again reuses
//! the input id, so a message that reached the server after all is not
//! recorded twice (the server accepts an input id once). The composer
//! decides from [`Outcome`] of its own request id in the hub's
//! `Requests` slot and from nothing else: a session that went idle, the
//! count of commands that wait, or the last error can belong to another
//! command. Once it acted on an outcome it acknowledges it, so the hub
//! forgets it; commands it does not wait for (a claim, a stop) are
//! acknowledged when they finish.
//!
//! **Modes.** [`Send`] says what a send means: steer the running turn or
//! queue for after it. [`command`] is the one place that maps it to the
//! data plane's `SubmitMode`, which the client sends as the input's
//! `mode`.
//!
//! **Control.** When another client controls the session, the first
//! Enter asks to confirm and the second takes control (`Command::Claim`)
//! and then sends; the button "Take control and send" does it on the first
//! click; Stop, approvals and answers take control on their first action.
//! [`classify`] is the one place that tells a refusal for control
//! (`RequestError::NotController`, which names the controller) from a
//! closed session from any other failure. The footer and the takeover
//! prompt name the controller in the product's words ([`who`]).
//!
//! **Questions.** A pending question's options show here as buttons
//! (single choice: one click answers the query) or toggles with a Send
//! button (multiple); typing words and pressing Enter answers a query in
//! the reader's own words; Back returns to the query before. Each query is
//! answered in turn, and the last answer sends `Command::Answer`.
//!
//! Later tasks, not built: slash commands and their chips, attachments and
//! images, pending-input rows with "Remove pending input", model and
//! effort pickers, the modes (search, comment, fork, plan, goal), mentions,
//! review comments, the draft editor, and voice.

use std::collections::HashSet;
use std::sync::Arc;

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_host::{Event, Key, KeyState, Modifiers, Time};
use ev_live::Outcome as Answer;
use ev_live::{
    Command, Hub, Models, PendingInput, RequestError, RequestId, Requests, SessionKey, SubmitMode,
};
use ev_protocol::{Question, Reply};
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, TextFieldState, TextFieldStyle, Ui};

use crate::chrome::metrics;
use crate::chrome::pending;
use crate::chrome::picker::{self, Staged, Which};
use crate::icons::{Icon, Mark};
use crate::theme::{Styles, size, slots};

/// The most lines the field grows to before it scrolls.
pub const MAX_LINES: u32 = 10;

/// What a send means.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Send {
    /// Enter during a turn: the model gets the message at its next step.
    Steer,
    /// Enter with no turn, or Cmd-Enter: its own turn, after the one that
    /// runs.
    Queue,
}

/// The request that carries `text` as input `id` in `mode`.
pub fn command(text: String, id: String, mode: Send) -> Command {
    let mode = match mode {
        Send::Steer => SubmitMode::Steer,
        Send::Queue => SubmitMode::Queue,
    };
    Command::Submit { text, id, mode }
}

/// How the product names a controlling client: by what it is, never by
/// its id. A viewer's ids start with `ev-view-` (or `ev-desk-`), a child
/// session's parent with `subagent-`, `?` is a client that did not say.
pub fn who(client: &str) -> &'static str {
    if client.is_empty() || client == "?" {
        "another client"
    } else if client.starts_with("ev-view-") || client.starts_with("ev-desk-") {
        "another viewer"
    } else if client.starts_with("subagent-") {
        "its parent session"
    } else {
        "a terminal"
    }
}

/// What asking to discard a pending input came to.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Discard {
    /// Another client controls the session, it is closed, or the server
    /// has not recorded the input: nothing is asked.
    Refused,
    /// A removal of this input already waits.
    Duplicate,
    /// Ask the server to discard it.
    Dispatch,
}

/// The box after a failed send: the failed text, then what is there now,
/// unless the box still starts with the failed text.
fn stack(failed: &str, now: &str) -> String {
    if now.trim_end().starts_with(failed) || failed.is_empty() {
        now.to_owned()
    } else if now.trim().is_empty() {
        failed.to_owned()
    } else {
        format!("{failed}\n{now}")
    }
}

/// The box after the server accepted `sent`: what follows the sent text
/// when the box still starts with it (the reader typed on), nothing when
/// it holds only that, and the box as it is when the reader rewrote the
/// sent part (that is a new draft).
fn remainder(now: &str, sent: &str) -> String {
    match now.trim_end().strip_prefix(sent) {
        Some(rest) => rest.trim_start().to_owned(),
        None => now.to_owned(),
    }
}

/// How a failed request reads to the composer.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Another client controls the session.
    Control,
    /// The session is closed.
    Closed,
    /// Anything else.
    Other,
}

/// Tells what a failed request says: the data plane's typed error for
/// a refusal for control, and its closed-session message otherwise.
pub fn classify(error: &RequestError) -> Failure {
    match error {
        RequestError::NotController { .. } => Failure::Control,
        RequestError::Failed(message) if message.to_lowercase().contains("session is closed") => {
            Failure::Closed
        }
        RequestError::Failed(_) => Failure::Other,
    }
}

/// What a send whose outcome the hub dropped unread says.
/// Only an unchanged resend is safe: the retry keeps the input id while
/// the text is the same, and the server records one id once.
const UNKNOWN: &str = "The result of sending your message is unknown. Your message is back in \
                       the box; sending it again unchanged is safe.";

/// The sentence the product shows for a failed send.
fn failure_text(error: &RequestError) -> String {
    match classify(error) {
        Failure::Control => {
            "Another client took control first; your message is back in the box".to_owned()
        }
        Failure::Closed => CLOSED.to_owned(),
        Failure::Other => format!("Could not send: {error}. Your message is back in the box."),
    }
}

/// A send that waits for its outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Sent {
    request: RequestId,
    input: String,
    /// The text the request carries: what an acceptance takes out of the
    /// box, and a failure puts back.
    text: String,
    mode: Send,
    /// The request is the `Configure` that comes before the submit: the
    /// submit goes when it is accepted, and never when it fails.
    configuring: bool,
    /// The picks the send carried: an acceptance clears them unless the
    /// reader picked again meanwhile.
    staged: Staged,
}

/// Where the reader is in answering a pending question.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Answering {
    /// The question's id.
    question: String,
    /// The replies to the queries before the current one.
    replies: Vec<Reply>,
    /// The options toggled for the current query (multiple choice).
    picked: Vec<usize>,
    /// The answer is on its way.
    sent: Option<RequestId>,
}

/// One session's composer.
#[derive(Default)]
pub struct Composer {
    /// The text field's state: the draft.
    pub field: TextFieldState,
    sent: Option<Sent>,
    /// The input id of the last failed send, with the text it carried.
    retry: Option<(String, String)>,
    error: Option<String>,
    answering: Answering,
    /// The client that controls the session when it is not this one.
    other: Option<String>,
    /// The controller a refusal named, for when the snapshot has not.
    refused_by: Option<String>,
    /// The footer that says so.
    control_text: String,
    /// The first Enter asked to take control; the next one does.
    confirm: Option<Send>,
    /// Commands sent without waiting for their outcome: acknowledged
    /// when they finish, so the hub does not keep them.
    loose: Vec<RequestId>,
    /// Pending inputs whose removal waits for the server.
    discarding: HashSet<String>,
    /// The discard requests that are on their way, with their inputs.
    discards: Vec<(RequestId, String)>,
    /// The decision of an approval that is on its way. It shows as
    /// "Sending" on the approval's row, and is acknowledged when it
    /// finishes.
    deciding: Option<RequestId>,
    /// What the reader picked for the next message: sent with it.
    pub staged: Staged,
    /// The models and efforts the server offers; none until it answers.
    pub models: Option<Arc<Models>>,
    /// The picker that is open.
    pub open: Option<Which>,
    /// When the lists were last asked for.
    pub models_asked: Option<Time>,
    /// The session's own model and effort, from its snapshot.
    now: (String, String),
    /// The stop request that is on its way: the button says "Stopping".
    stopping: Option<RequestId>,
    /// Focus the field in the next frame.
    focus: bool,
    /// The revision of the field the records last saw.
    saved: u64,
}

/// What the reader chose, for the window to carry out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Stop the running turn.
    Stop,
}

/// What the composer shows besides its field.
pub struct View<'a> {
    /// The question that waits for an answer.
    pub question: Option<&'a Question>,
    /// A turn runs.
    pub running: bool,
    /// The session's journal holds a `close`.
    pub closed: bool,
    /// Commands sent for the session and not finished.
    pub pending: u32,
    /// The inputs that have not run yet.
    pub waiting: &'a [PendingInput],
}

impl Composer {
    /// A composer holding `draft`.
    pub fn new(draft: &str) -> Self {
        let mut composer = Self::default();
        composer.field.set_text(draft);
        composer.saved = composer.field.revision();
        composer
    }

    /// Asks for keyboard focus in the next frame.
    pub fn focus(&mut self) {
        self.focus = true;
    }

    /// The text to record as the draft, when it changed since the last
    /// call.
    pub fn changed_draft(&mut self) -> Option<&str> {
        let revision = self.field.revision();
        (revision != std::mem::replace(&mut self.saved, revision)).then(|| self.field.text())
    }

    /// What the last failure says, if there was one.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// A send waits for the hub's word.
    pub fn sending(&self) -> bool {
        self.sent.is_some() || self.answering.sent.is_some()
    }

    /// The input id the next send of the same text will carry: the one of
    /// the failed send, kept for the retry.
    pub fn retry_id(&self) -> Option<&str> {
        self.retry.as_ref().map(|(id, _)| id.as_str())
    }

    /// The client that controls the session instead of this one.
    pub fn other_controller(&self) -> Option<&str> {
        self.other.as_deref()
    }

    /// Whether the first Enter already asked to take control.
    pub fn confirming(&self) -> bool {
        self.confirm.is_some()
    }

    /// What the first Enter asks: who controls the session, in the
    /// product's words, and what the next Enter does.
    pub fn takeover_prompt(&self) -> String {
        let client = self
            .other
            .as_deref()
            .or(self.refused_by.as_deref())
            .unwrap_or_default();
        let name = who(client);
        let mut chars = name.chars();
        let head = chars.next().map(|c| c.to_uppercase().collect::<String>());
        format!(
            "{}{} controls this session. Press Enter again to take control and send.",
            head.unwrap_or_default(),
            chars.as_str()
        )
    }

    /// Takes the controller from the session's snapshot: the text of the
    /// footer is made when it changes, not every frame.
    pub fn set_controller(&mut self, client: &str, ours: bool) {
        let other = (!client.is_empty() && !ours).then_some(client);
        if self.other.as_deref() != other {
            self.other = other.map(str::to_owned);
            self.control_text = self
                .other
                .as_ref()
                .map(|c| format!("Control retained by {}", who(c)))
                .unwrap_or_default();
            self.confirm = None;
        }
    }

    /// Sends the field's text to `session` as `mode`; returns whether a
    /// request went out. Nothing is sent for empty text, while a send
    /// waits, or in a closed session (which says so). When another client
    /// controls the session the first call asks for a confirmation and
    /// the second takes control and sends.
    pub fn submit(
        &mut self,
        hub: &Hub,
        session: &SessionKey,
        (mode, closed): (Send, bool),
    ) -> bool {
        let text = self.field.text().trim_end().to_owned();
        if text.trim().is_empty() || self.sent.is_some() {
            return false;
        }
        if closed {
            self.error = Some(failure_text(&RequestError::new("session is closed")));
            return false;
        }
        if self.other.is_some() && self.confirm.is_none() {
            self.confirm = Some(mode);
            return false;
        }
        self.confirm = None;
        self.send(hub, session, (mode, text));
        true
    }

    /// Takes control and sends: the button's first click.
    pub fn take_control_and_send(&mut self, hub: &Hub, session: &SessionKey, mode: Send) -> bool {
        self.confirm = Some(mode);
        self.submit(hub, session, (mode, false))
    }

    fn send(&mut self, hub: &Hub, session: &SessionKey, (mode, text): (Send, String)) {
        // the text of a failed send goes out under its old id: the server
        // knows whether it ever arrived
        let input = match self.retry.take() {
            Some((id, was)) if was == text => id,
            _ => ev_client::new_input_id(),
        };
        self.claim_if_needed(hub, session);
        let text_sent = text.clone();
        // a pick goes first, and the message only when it is accepted
        let provider = picker::provider_of(self.models.as_deref(), &self.now.0);
        let configure = picker::change(&self.staged, &provider, &self.now.0, &self.now.1);
        let configuring = configure.is_some();
        let request = hub.request(
            session,
            configure.unwrap_or_else(|| command(text, input.clone(), mode)),
        );
        self.error = None;
        self.sent = Some(Sent {
            request,
            input,
            text: text_sent,
            mode,
            configuring,
            staged: self.staged.clone(),
        });
    }

    /// Takes the session's own model and effort from its snapshot.
    pub fn set_settings(&mut self, model: &str, effort: &str) {
        if self.now.0 != model || self.now.1 != effort {
            self.now = (model.to_owned(), effort.to_owned());
        }
    }

    /// Applies what the reader picked: staged, nothing is sent.
    pub fn apply_pick(&mut self, pick: picker::Out) {
        if let Some((provider, model)) = pick.model
            && let Some(models) = self.models.clone()
        {
            self.staged
                .pick_model(&models, &provider, &model, &self.now.1);
        }
        if let Some(effort) = pick.effort {
            self.staged.effort = effort;
        }
    }

    /// The outcome of the `Configure` that goes before a message: its
    /// acceptance sends the message, its failure keeps the draft and says
    /// why, and the message is not sent.
    fn observe_configure(
        &mut self,
        hub: &Hub,
        requests: &Requests,
        session: &SessionKey,
        sent: Sent,
    ) {
        match requests.outcome(session, sent.request) {
            Some(Answer::Accepted) => {
                hub.acknowledge(session, sent.request);
                let request = hub.request(
                    session,
                    command(sent.text.clone(), sent.input.clone(), sent.mode),
                );
                self.sent = Some(Sent {
                    request,
                    configuring: false,
                    ..sent
                });
            }
            Some(Answer::Failed(error)) => {
                if let RequestError::NotController { controller } = error {
                    self.confirm = Some(sent.mode);
                    if !controller.is_empty() {
                        self.refused_by = Some(controller.to_string());
                    }
                }
                self.error = Some(match classify(error) {
                    Failure::Control => {
                        "Another client took control first; your message is back in the box"
                            .to_owned()
                    }
                    Failure::Closed => CLOSED.to_owned(),
                    Failure::Other => format!(
                        "Could not switch the model: {error}. Your message is back in the box."
                    ),
                });
                self.sent = None;
                hub.acknowledge(session, sent.request);
            }
            None if requests.evicted(session, sent.request) => {
                self.error = Some(UNKNOWN.to_owned());
                self.sent = None;
            }
            Some(Answer::Pending) | None => {}
        }
    }

    /// Asks to discard a pending input. `recorded` holds the ids the
    /// server recorded and has not run. Never takes control, and never
    /// deletes anything here: the line goes when the server's discard
    /// event arrives. A `Dispatch` is for [`Composer::discard_sent`] to
    /// follow.
    pub fn discard(&mut self, input: &str, recorded: &[&str], closed: bool) -> Discard {
        if self.other.is_some() || closed || !recorded.contains(&input) {
            return Discard::Refused;
        }
        if !self.discarding.insert(input.to_owned()) {
            return Discard::Duplicate;
        }
        Discard::Dispatch
    }

    /// Follows the request that discards `input`: the removal is
    /// acknowledged when the request finishes, and a failure says so.
    pub fn discard_sent(&mut self, id: RequestId, input: &str) {
        self.discards.push((id, input.to_owned()));
    }

    /// The server answered a discard (its event arrived, or the request
    /// failed): the input is no longer being removed.
    pub fn discard_done(&mut self, input: &str) {
        self.discarding.remove(input);
    }

    /// Whether a discard of `input` waits for the server.
    pub fn discarding(&self, input: &str) -> bool {
        self.discarding.contains(input)
    }

    /// Takes control before an action that does so on its first use
    /// (Stop, a decision, an answer), when another client has it.
    pub fn claim_if_needed(&mut self, hub: &Hub, session: &SessionKey) {
        if self.other.is_some() {
            let id = hub.request(session, Command::Claim);
            self.loose.push(id);
        }
    }

    /// Records the decision of an approval that was sent: the approval's
    /// row says "Sending" until it finishes.
    pub fn deciding(&mut self, id: RequestId) {
        self.deciding = Some(id);
    }

    /// Whether the decision of an approval is on its way.
    pub fn is_deciding(&self) -> bool {
        self.deciding.is_some()
    }

    /// Records the stop that was sent: the button reads "Stopping" until
    /// it finishes.
    pub fn stop_sent(&mut self, id: RequestId) {
        self.stopping = Some(id);
        self.loose.push(id);
    }

    /// Records a command the composer does not wait for (a stop, a
    /// decision): its outcome is acknowledged when it finishes.
    pub fn loose(&mut self, id: RequestId) {
        self.loose.push(id);
    }

    /// Reads the outcome of what was sent from `requests`: a failure keeps
    /// the draft and shows its error, an acceptance clears the field. Only
    /// the outcome of the composer's own request counts, and it is
    /// acknowledged once acted on.
    pub fn observe(&mut self, hub: &Hub, requests: &Requests, session: &SessionKey) {
        self.loose
            .retain(|id| match requests.outcome(session, *id) {
                Some(Answer::Pending) => true,
                Some(_) => {
                    hub.acknowledge(session, *id);
                    false
                }
                // acknowledged or dropped for the bound
                None => false,
            });
        self.observe_discards(hub, requests, session);
        if let Some(id) = self.stopping
            && !matches!(requests.outcome(session, id), Some(Answer::Pending))
        {
            self.stopping = None;
        }
        if let Some(id) = self.deciding {
            match requests.outcome(session, id) {
                Some(Answer::Failed(error)) => {
                    self.error = Some(format!("Could not send the decision: {error}"));
                    self.deciding = None;
                    hub.acknowledge(session, id);
                }
                Some(Answer::Accepted) => {
                    self.deciding = None;
                    hub.acknowledge(session, id);
                }
                // dropped for the bound before it was read: whether it
                // was accepted shows in the journal, not here
                None if requests.evicted(session, id) => self.deciding = None,
                Some(Answer::Pending) | None => {}
            }
        }
        if let Some(sent) = self.sent.clone().filter(|s| s.configuring) {
            self.observe_configure(hub, requests, session, sent);
        } else if let Some(sent) = self.sent.clone() {
            match requests.outcome(session, sent.request) {
                Some(Answer::Failed(error)) => {
                    if let RequestError::NotController { controller } = error {
                        // the server says another client has it: ask to
                        // take it
                        self.confirm = Some(sent.mode);
                        if !controller.is_empty() {
                            self.refused_by = Some(controller.to_string());
                        }
                    }
                    self.error = Some(failure_text(error));
                    // the failed text is back in the box without losing
                    // what was typed since (the old viewer's
                    // `composer::stack`)
                    let merged = stack(&sent.text, self.field.text());
                    if merged != self.field.text() {
                        self.field.set_text(&merged);
                    }
                    self.retry = Some((sent.input, sent.text));
                    self.sent = None;
                    hub.acknowledge(session, sent.request);
                }
                Some(Answer::Accepted) => {
                    // only the accepted text leaves the box: what was
                    // typed while the request was outstanding stays
                    let left = remainder(self.field.text(), &sent.text);
                    if left != self.field.text() {
                        self.field.set_text(&left);
                    }
                    self.error = None;
                    self.retry = None;
                    self.sent = None;
                    if self.staged == sent.staged {
                        self.staged = Staged::default();
                    }
                    hub.acknowledge(session, sent.request);
                }
                None if requests.evicted(session, sent.request) => {
                    // the hub dropped the outcome before this read it:
                    // it may have been accepted or have failed. Nothing
                    // is assumed: the text goes back in the box and the
                    // same input id stays for the retry, which the
                    // server records once when the text is the same
                    self.error = Some(UNKNOWN.to_owned());
                    let merged = stack(&sent.text, self.field.text());
                    if merged != self.field.text() {
                        self.field.set_text(&merged);
                    }
                    self.retry = Some((sent.input, sent.text));
                    self.sent = None;
                }
                Some(Answer::Pending) | None => {}
            }
        }
        if let Some(request) = self.answering.sent {
            match requests.outcome(session, request) {
                Some(Answer::Failed(error)) => {
                    self.error = Some(failure_text(error));
                    self.answering.sent = None;
                    self.answering.replies.clear();
                    hub.acknowledge(session, request);
                }
                Some(Answer::Accepted) => {
                    self.answering = Answering::default();
                    hub.acknowledge(session, request);
                }
                None if requests.evicted(session, request) => {
                    self.error = Some(
                        "The result of sending your answer is unknown. Answer again.".to_owned(),
                    );
                    self.answering.sent = None;
                    self.answering.replies.clear();
                }
                Some(Answer::Pending) | None => {}
            }
        }
    }

    /// Follows the discards that wait: a failure says so, and a removal
    /// that finished is no longer being removed.
    fn observe_discards(&mut self, hub: &Hub, requests: &Requests, session: &SessionKey) {
        let mut waiting = std::mem::take(&mut self.discards);
        waiting.retain(|(id, input)| match requests.outcome(session, *id) {
            Some(Answer::Pending) => true,
            Some(outcome) => {
                if let Answer::Failed(error) = outcome {
                    self.error = Some(format!("Could not remove pending input: {error}"));
                }
                self.discarding.remove(input);
                hub.acknowledge(session, *id);
                false
            }
            None => {
                self.discarding.remove(input);
                false
            }
        });
        self.discards = waiting;
    }

    /// Whether the hub's next word changes what this composer shows.
    pub fn awaits(&self) -> bool {
        self.sending() || self.deciding.is_some()
    }

    /// Tracks which question is pending, so the answers of one do not
    /// leak into the next.
    fn track(&mut self, question: Option<&Question>) {
        match question {
            Some(q) if q.id != self.answering.question => {
                self.answering = Answering {
                    question: q.id.clone(),
                    ..Answering::default()
                };
            }
            None if !self.answering.question.is_empty() && self.answering.sent.is_none() => {
                self.answering = Answering::default();
            }
            _ => {}
        }
    }

    /// Sends the answer of the current query; the last one sends the
    /// whole answer.
    fn reply(&mut self, hub: &Hub, session: &SessionKey, question: &Question, reply: Reply) {
        self.answering.replies.push(reply);
        self.answering.picked.clear();
        if self.answering.replies.len() >= question.questions.len() {
            let answers = self.answering.replies.clone();
            self.claim_if_needed(hub, session);
            let id = hub.request(
                session,
                Command::Answer {
                    question: question.id.clone(),
                    answers,
                },
            );
            self.answering.sent = Some(id);
            self.error = None;
        }
    }
}

/// Where the reader's words go while a question waits: they answer the
/// current query instead of being sent as a message.
pub fn answer_in_words(
    composer: &mut Composer,
    hub: &Hub,
    session: &SessionKey,
    question: &Question,
) -> bool {
    let text = composer.field.text().trim().to_owned();
    if text.is_empty() || composer.answering.sent.is_some() {
        return false;
    }
    let options = std::mem::take(&mut composer.answering.picked);
    composer.reply(hub, session, question, Reply { options, text });
    composer.field.clear();
    true
}

/// What happened in the composer during a frame.
#[derive(Debug, Default, PartialEq, Eq)]
// independent facts of one frame, not a state machine
#[allow(clippy::struct_excessive_bools)]
pub struct Outcome {
    /// A button the window carries out.
    pub action: Option<Action>,
    /// Enter (or Cmd-Enter, `true`) was pressed with text in the field.
    pub submitted: Option<bool>,
    /// "Take control and send" was clicked.
    pub take_control: bool,
    /// An option of the current query was clicked.
    pub option: Option<usize>,
    /// The Send button of a multiple-choice query was clicked.
    pub send_picked: bool,
    /// Back, in a question, was clicked.
    pub back: bool,
    /// The remove button of a pending input was clicked.
    pub discard: Option<String>,
    /// Escape was pressed in the field.
    pub escape: bool,
    /// A model or an effort was picked.
    pub pick: picker::Out,
    /// The pencil was clicked.
    pub canvas: bool,
}

/// What a closed session says where the composer was.
pub const CLOSED: &str = "This session is closed";

/// Declares the composer and returns what the reader did.
// the panels of one frame, in order
#[allow(clippy::too_many_lines)]
pub fn show(
    ui: &mut Ui,
    styles: &Styles,
    composer: &mut Composer,
    view: &View,
    marks: &mut Vec<Mark>,
) -> Outcome {
    composer.track(view.question);
    let caption = ui.theme().caption;
    let field_style = field_style(ui);
    let failed = TextStyle {
        paint: Paint::indexed(slots::FAILED),
        ..caption
    };
    let waiting = TextStyle {
        paint: Paint::indexed(slots::WAITING),
        ..caption
    };
    // no fill: the feed's ground shows behind the box; 12 above, 16 below
    let outer = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges {
            left: size::INSET,
            top: metrics::TOP,
            right: size::INSET,
            bottom: metrics::BOTTOM,
        })
        .align(Align::Center, Align::Start);
    let mut out = Outcome::default();
    if view.closed {
        // a closed session accepts no input: the line takes the box's
        // place, as in the old viewer (the draft stays with the tab)
        let faint = TextStyle {
            paint: Paint::indexed(slots::FAINT),
            ..caption
        };
        // left in the reading column, 12 above and below, on the feed's
        // ground: no bar
        let column = Style::column()
            .size(Sizing::grow_between(0.0, size::MEASURE), Sizing::FIT)
            .padding(Edges::xy(0.0, metrics::TOP));
        ui.container(Id::new("composer"), &outer, |ui| {
            ui.container(Id::new("closed-column"), &column, |ui| {
                ui.label(Id::new("closed"), CLOSED, &faint, false);
            });
        });
        return out;
    }
    ui.container(Id::new("composer"), &outer, |ui| {
        let column = Style::column().size(Sizing::grow_between(0.0, size::MEASURE), Sizing::FIT);
        ui.container(Id::new("column"), &column, |ui| {
            // notices: 8 in from the box, 4 above it
            let notice = Edges {
                left: 8.0,
                top: 0.0,
                right: 8.0,
                bottom: 4.0,
            };
            let line = Style::row().size(Sizing::GROW, Sizing::FIT).padding(notice);
            if let Some(error) = &composer.error {
                ui.container(Id::new("error-box"), &line, |ui| {
                    ui.label(Id::new("error"), error, &failed, true);
                });
            }
            if composer.confirm.is_some() {
                let prompt = composer.takeover_prompt();
                ui.container(Id::new("confirm-box"), &line, |ui| {
                    ui.label(Id::new("confirm"), &prompt, &waiting, true);
                });
            }
            if view.pending > 0 && composer.sending() {
                ui.container(Id::new("sending-box"), &line, |ui| {
                    ui.label(Id::new("sending"), "Sending\u{2026}", &waiting, false);
                });
            }
            out.discard = pending::show(ui, composer, view.waiting, view.running, marks);
            if let Some(question) = view.question {
                question_panel(ui, composer, question, &mut out);
            }
            if std::mem::take(&mut composer.focus) {
                ui.focus(Id::new("field"));
            }
            let placeholder = if view.question.is_some() {
                "Answer in your own words"
            } else if view.running {
                "Steer the running turn"
            } else {
                "Send a message"
            };
            let field_id = ui.scoped(Id::new("field"));
            let field = ui.text_field(
                Id::new("field"),
                &mut composer.field,
                placeholder,
                &field_style,
            );
            let has_text = !composer.field.text().trim().is_empty();
            if field.submitted && has_text {
                out.submitted = Some(false);
            } else if has_text && queue_key(ui, field_id) {
                out.submitted = Some(true);
            }
            if field.changed {
                composer.confirm = None;
            }
            out.escape = field.escaped;
            controls(ui, styles, composer, view, marks, &mut out);
        });
    });
    out
}

/// The row under the box: the pickers, who controls the session, the
/// pencil, Stop (when a turn can be stopped) and Send. Stop sits to the
/// left of Send; it never takes Send's place.
fn controls(
    ui: &mut Ui,
    styles: &Styles,
    composer: &mut Composer,
    view: &View,
    marks: &mut Vec<Mark>,
    out: &mut Outcome,
) {
    let caption = ui.theme().caption;
    let faint = TextStyle {
        paint: Paint::indexed(slots::FAINT),
        ..caption
    };
    let row = Style::row()
        .size(Sizing::GROW, Sizing::fit(metrics::CONTROLS, f32::INFINITY))
        .padding(Edges {
            left: 0.0,
            top: metrics::CONTROLS_GAP,
            right: 0.0,
            bottom: 0.0,
        })
        .align(Align::Start, Align::Center);
    ui.container(Id::new("controls"), &row, |ui| {
        let facts = picker::Facts {
            models: composer.models.as_deref(),
            staged: &composer.staged,
            model: &composer.now.0,
            effort: &composer.now.1,
        };
        out.pick = picker::show(ui, styles, &mut composer.open, &facts, marks);
        ui.spacer(Sizing::Fixed(metrics::PICKER_GAP), Sizing::Fixed(1.0));
        // the status takes the room between the pickers and the buttons
        let status = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("status"), &status, |ui| {
            if !composer.control_text.is_empty() {
                ui.label_truncated(Id::new("control"), &composer.control_text, &faint);
            }
        });
        let other = composer.other.is_some();
        if pencil(ui, marks) {
            out.canvas = true;
        }
        ui.spacer(Sizing::Fixed(4.0), Sizing::Fixed(1.0));
        if view.running {
            let label = if composer.stopping.is_some() {
                "Stopping\u{2026}"
            } else if other {
                "Take control and stop"
            } else {
                "Stop"
            };
            if stop(ui, label, composer.stopping.is_none(), marks) {
                out.action = Some(Action::Stop);
            }
            ui.spacer(Sizing::Fixed(8.0), Sizing::Fixed(1.0));
        }
        let has_text = !composer.field.text().trim().is_empty();
        let enabled = has_text && !composer.sending();
        let label = if other && view.question.is_none() {
            "Take control and send"
        } else {
            "Send"
        };
        if send(ui, styles, label, enabled, marks) {
            if other && view.question.is_none() {
                out.take_control = true;
            } else {
                out.submitted = Some(false);
            }
        }
    });
}

/// The pencil: "Draw a canvas", 28 points square.
fn pencil(ui: &mut Ui, marks: &mut Vec<Mark>) -> bool {
    let style = Style::row()
        .size(Sizing::Fixed(28.0), Sizing::Fixed(28.0))
        .radius(6.0)
        .align(Align::Center, Align::Center);
    let r = ui.clickable(
        Id::new("pencil"),
        Role::Button,
        "Draw a canvas",
        &style,
        |ui, _| icon(ui, marks, Icon::Pencil, 15.0, slots::FAINT),
    );
    r.clicked()
}

/// An icon centered in a node of its own size.
fn icon(ui: &mut Ui, marks: &mut Vec<Mark>, icon: Icon, size: f32, slot: u8) {
    marks.push(Mark {
        id: ui.scoped(Id::new("icon")),
        icon,
        size,
        slot,
    });
    let at = Style::row().size(Sizing::Fixed(size), Sizing::Fixed(size));
    ui.container(Id::new("icon"), &at, |_| {});
}

/// The Stop button: a square and the word, in the danger color.
fn stop(ui: &mut Ui, label: &str, enabled: bool, marks: &mut Vec<Mark>) -> bool {
    let ink = TextStyle {
        paint: Paint::indexed(slots::FAILED),
        ..ui.theme().caption
    };
    let style = Style::row()
        .size(Sizing::FIT, Sizing::Fixed(metrics::BUTTON))
        .padding(Edges::xy(8.0, 0.0))
        .gap(6.0)
        .radius(6.0)
        .align(Align::Center, Align::Center);
    let body = |ui: &mut Ui, marks: &mut Vec<Mark>| {
        icon(ui, marks, Icon::Square, 12.0, slots::FAILED);
        ui.label(Id::new("l"), label, &ink, false);
    };
    if enabled {
        ui.clickable(Id::new("stop"), Role::Button, label, &style, |ui, _| {
            body(ui, marks);
        })
        .clicked()
    } else {
        ui.group(Id::new("stop"), Role::None, label, &style, |ui| {
            body(ui, marks);
        });
        false
    }
}

/// The Send button: the accent when it can send, the hover fill and faint
/// ink when it cannot.
fn send(ui: &mut Ui, styles: &Styles, label: &str, enabled: bool, marks: &mut Vec<Mark>) -> bool {
    let (fill, ink_slot) = if enabled {
        (Paint::indexed(ev_ui::slot::ACCENT), slots::ON_ACCENT)
    } else {
        (Paint::indexed(ev_ui::slot::HOVER), slots::FAINT)
    };
    let ink = TextStyle {
        paint: Paint::indexed(ink_slot),
        font: styles.row_title_new.font,
        ..ui.theme().caption
    };
    let style = Style::row()
        .size(Sizing::FIT, Sizing::Fixed(metrics::BUTTON))
        .padding(Edges::xy(12.0, 0.0))
        .gap(6.0)
        .radius(6.0)
        .fill(fill)
        .align(Align::Center, Align::Center);
    let body = |ui: &mut Ui, marks: &mut Vec<Mark>| {
        ui.label(Id::new("l"), label, &ink, false);
        icon(ui, marks, Icon::ArrowUp, 14.0, ink_slot);
    };
    if enabled {
        ui.clickable(Id::new("send"), Role::Button, label, &style, |ui, _| {
            body(ui, marks);
        })
        .clicked()
    } else {
        ui.group(Id::new("send"), Role::None, label, &style, |ui| {
            body(ui, marks);
        });
        false
    }
}

/// Whether Cmd-Enter was pressed in the field this frame.
fn queue_key(ui: &Ui, field: Id) -> bool {
    ui.events().any(|e| {
        e.target == Some(field)
            && matches!(&e.event, Event::Key(k)
                if k.state == KeyState::Down
                    && k.key == Key::Enter
                    && k.modifiers.contains(Modifiers::META))
    })
}

/// The field: the old viewer's box. The feed's ground for fill, a 1 point
/// muted border (30% idle, 55% focused, in place of the toolkit's ring),
/// 8 points of radius, 12 of padding, the accent for the caret.
fn field_style(ui: &Ui) -> TextFieldStyle {
    let t = ui.theme();
    let muted = |alpha: u8| Paint::Indexed {
        index: ev_draw::color::PaletteIndex(ev_ui::slot::TEXT_DIM),
        alpha,
    };
    let mut style = TextFieldStyle::from_theme(t);
    style.max_lines = MAX_LINES;
    style.radius = 8.0;
    style.padding = Edges::xy(12.0, 12.0);
    style.fill = Some(t.background);
    style.border = Some((1.0, muted(77)));
    style.focus_border = Some((1.0, muted(140)));
    style.caret = t.accent;
    style.placeholder = TextStyle {
        paint: Paint::indexed(slots::FAINT),
        ..t.body
    };
    style
}

/// The current query of a pending question: its text and options.
fn question_panel(ui: &mut Ui, composer: &Composer, question: &Question, out: &mut Outcome) {
    let t = ui.theme();
    let (caption, body, border, radius, accent) = (t.caption, t.body, t.border, t.radius, t.accent);
    let step = composer
        .answering
        .replies
        .len()
        .min(question.questions.len().saturating_sub(1));
    let Some(query) = question.questions.get(step) else {
        return;
    };
    let panel = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(12.0, 10.0))
        .gap(6.0)
        .radius(radius)
        .border(1.0, border);
    ui.container(Id::new("question"), &panel, |ui| {
        let head = format!(
            "Answering question \u{b7} {} of {}",
            step + 1,
            question.questions.len()
        );
        ui.label(Id::new("head"), &head, &caption, false);
        ui.label(Id::new("text"), &query.question, &body, true);
        let options = Style::row().gap(8.0).align(Align::Start, Align::Center);
        ui.container(Id::new("options"), &options, |ui| {
            for (index, option) in query.options.iter().enumerate() {
                let picked = query.multiple && composer.answering.picked.contains(&index);
                let id = Id::new("option").with(index as u64);
                let style = Style::row()
                    .padding(Edges::xy(12.0, 6.0))
                    .radius(radius)
                    .border(1.0, if picked { accent } else { border })
                    .align(Align::Center, Align::Center);
                let r = ui.clickable(id, Role::Button, &option.title, &style, |ui, _| {
                    ui.label(Id::new("l"), &option.title, &body, false);
                });
                if r.clicked() {
                    out.option = Some(index);
                }
            }
            if query.multiple {
                let last = step + 1 >= question.questions.len();
                let label = if last {
                    "Send answers"
                } else {
                    "Next question"
                };
                let send = ui.button(Id::new("send"), label);
                if send.clicked() {
                    out.send_picked = true;
                }
            }
            if step > 0 {
                let back = ui.button(Id::new("back"), "Back");
                if back.clicked() {
                    out.back = true;
                }
            }
        });
    });
}

/// Applies a click on option `index` of the current query.
pub fn pick(
    composer: &mut Composer,
    hub: &Hub,
    session: &SessionKey,
    question: &Question,
    index: usize,
) {
    let step = composer.answering.replies.len();
    let Some(query) = question.questions.get(step) else {
        return;
    };
    if query.multiple {
        if let Some(at) = composer.answering.picked.iter().position(|&i| i == index) {
            composer.answering.picked.remove(at);
        } else {
            composer.answering.picked.push(index);
        }
    } else {
        composer.reply(
            hub,
            session,
            question,
            Reply {
                options: vec![index],
                text: String::new(),
            },
        );
    }
}

/// Sends the toggled options of a multiple-choice query.
pub fn send_picked(composer: &mut Composer, hub: &Hub, session: &SessionKey, question: &Question) {
    let mut options = std::mem::take(&mut composer.answering.picked);
    options.sort_unstable();
    composer.reply(
        hub,
        session,
        question,
        Reply {
            options,
            text: String::new(),
        },
    );
}

/// Returns to the query before the current one.
pub fn back(composer: &mut Composer) {
    if composer.answering.sent.is_none() {
        composer.answering.replies.pop();
        composer.answering.picked.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_told_apart_in_one_place() {
        let control = RequestError::NotController {
            controller: "terminal-1".into(),
        };
        assert_eq!(classify(&control), Failure::Control);
        // the words of a plain failure never make it a refusal for control
        assert_eq!(
            classify(&RequestError::new("not_controller")),
            Failure::Other
        );
        assert_eq!(
            classify(&RequestError::new("the session is closed")),
            Failure::Closed
        );
        let down = RequestError::new("the server is down");
        assert_eq!(classify(&down), Failure::Other);
        assert_eq!(
            failure_text(&down),
            "Could not send: the server is down. Your message is back in the box."
        );
        assert_eq!(
            failure_text(&control),
            "Another client took control first; your message is back in the box"
        );
        assert_eq!(
            failure_text(&RequestError::new("session is closed")),
            "This session is closed"
        );
    }

    #[test]
    fn a_controller_is_named_as_the_product_names_it() {
        assert_eq!(who("ev-view-1f-2a"), "another viewer");
        assert_eq!(who("subagent-3f2a"), "its parent session");
        assert_eq!(who("0123456789abcdef"), "a terminal");
        assert_eq!(who("?"), "another client");
        assert_eq!(who(""), "another client");
        let mut c = Composer::default();
        c.set_controller("subagent-3f2a", false);
        assert_eq!(
            c.takeover_prompt(),
            "Its parent session controls this session. Press Enter again to take control and send."
        );
    }

    #[test]
    fn what_was_typed_during_a_send_survives_its_outcome() {
        assert_eq!(remainder("hello", "hello"), "");
        assert_eq!(remainder("hello\nand more", "hello"), "and more");
        assert_eq!(remainder("rewritten", "hello"), "rewritten");
        assert_eq!(stack("hello", "hello and more"), "hello and more");
        assert_eq!(stack("hello", ""), "hello");
        assert_eq!(stack("hello", "other"), "hello\nother");
    }

    #[test]
    fn a_discard_asks_only_for_a_recorded_input_of_an_open_owned_session() {
        let mut c = Composer::default();
        assert_eq!(
            c.discard("x", &["a"], false),
            Discard::Refused,
            "not recorded"
        );
        assert_eq!(c.discard("a", &["a"], true), Discard::Refused, "closed");
        assert_eq!(c.discard("a", &["a"], false), Discard::Dispatch);
        assert_eq!(c.discard("a", &["a"], false), Discard::Duplicate);
        assert!(c.discarding("a"), "the entry stays until the server says");
        c.discard_done("a");
        assert!(!c.discarding("a"));
        c.set_controller("terminal-1", false);
        assert_eq!(
            c.discard("a", &["a"], false),
            Discard::Refused,
            "another client controls"
        );
        assert!(!c.discarding("a"));
    }

    #[test]
    fn the_two_modes_map_to_the_two_submit_modes() {
        for (mode, wire) in [
            (Send::Steer, SubmitMode::Steer),
            (Send::Queue, SubmitMode::Queue),
        ] {
            assert_eq!(
                command("hi".into(), "id1".into(), mode),
                Command::Submit {
                    text: "hi".into(),
                    id: "id1".into(),
                    mode: wire
                }
            );
        }
    }
}
