//! The composer at the bottom of the feed: a multi-line text field
//! and what the session waits for (an approval, a question).
//!
//! Follows `docs/desk.md` for what exists today: Enter sends,
//! and during a turn steers it; Cmd-Enter queues the message for the next
//! turn; Shift-Enter inserts a newline; the field grows to ten lines and
//! then scrolls; the draft belongs to the session and survives switching
//! tabs and relaunching; Esc stops a running turn (and otherwise returns
//! focus to the feed).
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
//! queue for after it. A draft keeps that decision and the target turn
//! across control changes and retries.
//!
//! **Control.** When another client controls the session, the first
//! Enter asks to confirm and the second takes control (`Command::Claim`)
//! and then sends. Escape, approvals and answers take control on their
//! first action.
//! [`classify`] is the one place that tells a refusal for control
//! (`RequestError::NotController`, which names the controller) from a
//! closed session from any other failure. The status line and takeover
//! prompt name the controller in the product's words ([`who`]).
//!
//! **Questions.** A pending question takes the box's place with the
//! panel of [`answer`](crate::chrome::answer): its picks and words are
//! kept until the answer is accepted. The message draft stays in the box.
//!
//! **Slash commands and pickers.** The box offers slash commands as chips
//! ([`Slash`]; `crate::slash_ops` runs them) and the model and effort
//! pickers stage a change that the next send carries
//! ([`picker`](crate::chrome::picker)). A command the viewer cannot run
//! yet says `... is not built yet`.
//!
//! **Images.** [`attach`](crate::chrome::attach) holds the chips above the
//! box. A send waits for them to be ready, carries them in
//! `Command::Submit`, and an acceptance takes those chips with the text;
//! a failure or an unknown outcome keeps both.
//!
//! Not built: the comment mode, mentions, review comments,
//! and voice.

pub(crate) mod decision;
pub(crate) mod gallery;

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::Arc;

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_host::{Event, Time};
use ev_live::{
    Command, Fate, Hub, Models, PendingInput, RequestError, RequestId, Requests, SessionKey,
    SubmitBinding, SubmitMode,
};
use ev_protocol::{Attachment, Question, Reply};
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Submit, TextFieldState, TextFieldStyle, Ui};

use crate::chrome::answer;
use crate::chrome::attach::Attachments;
use crate::chrome::controls::{self, Button, Kind, button};
use crate::chrome::metrics;
use crate::chrome::pending;
use crate::chrome::picker::{self, Staged};
use crate::icons::{Icon, Mark};
use crate::keys::{ComposerAction, Keys};
use crate::record::workbench::SavedChip;
use crate::slash::{self, Choices, Command as Slashed, Pick, Stand, Suggestion};
use crate::theme::{Styles, Type, bleed, height, radius, role, size, slots, space};
pub use crate::voice_ops::Act as VoiceAction;

/// The composer's column: the feed's reading column and one reading
/// bleed on each side, which the box hangs in.
const COLUMN: f32 = size::MEASURE + 2.0 * bleed::READING;

/// The most lines the field grows to before it scrolls.
pub const MAX_LINES: u32 = 10;

/// What a send means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Send {
    /// Run the literal command in the session workspace.
    Shell,
    /// Steer only the turn shown when the reader chose this action.
    Steer(Arc<str>),
    /// Enter with no turn, or Cmd-Enter: its own turn, after the one that
    /// runs.
    Queue,
    /// An ordinary queue guarded by the selection the reader saw.
    GuardedQueue {
        lineage: String,
        expected_planning: bool,
    },
    /// Queue only in the journal that confirmed the Plan selection.
    PlanQueue {
        lineage: String,
        expected_planning: bool,
    },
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

/// `first` and `then` on lines of their own; either may be empty.
pub(crate) fn join(first: &str, then: &str) -> String {
    match (first.trim().is_empty(), then.trim().is_empty()) {
        (_, true) => first.to_owned(),
        (true, _) => then.to_owned(),
        _ => format!("{first}\n{then}"),
    }
}

/// The box after the server accepted `sent`: what follows the sent text
/// when the box still starts with it (the reader typed on), nothing when
/// it holds only that, and the box as it is when the reader rewrote the
/// sent part (that is a new draft) or none of it was sent. A space at the
/// end stays: the reader may be between two words.
fn remainder(now: &str, sent: &str) -> String {
    if sent.is_empty() {
        return now.to_owned();
    }
    match now.strip_prefix(sent) {
        // removing an accepted prefix must not introduce Shell mode
        Some(rest) if shell_source(rest).is_some() => format!(" {rest}"),
        Some(rest) if shell_source(rest.trim_start()).is_some() => rest.to_owned(),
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
        RequestError::Failed(_) | RequestError::Uncertain(_) => Failure::Other,
    }
}

/// A lost reply can mean the message is already in the journal.
/// Only an unchanged resend is safe: the retry keeps the input id while
/// the text is the same, and the server records one id once.
const UNKNOWN: &str =
    "Delivery is unknown. Check the feed before choosing Retry with the original draft.";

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

fn send_failure(sent: &Sent, fate: Fate<'_>) -> String {
    if sent.draft.is_shell() {
        return match fate {
            Fate::Failed(RequestError::Uncertain(message)) =>
                format!("{message}. Check the feed; Enter with the same draft reuses this command's ID."),
            Fate::Failed(RequestError::NotController { .. }) =>
                "Another client took control first; your command is still in the box.".into(),
            Fate::Failed(error) => format!("Could not run the shell command: {error}."),
            _ => "Shell command acceptance is unknown. Check the feed; Enter with the same draft reuses this command's ID.".into(),
        };
    }
    match (&sent.step, fate) {
        (SendStep::Claim(_), Fate::Failed(error)) => {
            format!("Could not take control: {error}. Your message is back in the box.")
        }
        (SendStep::Claim(_), _) => {
            "Could not confirm control. Your message is back in the box.".into()
        }
        (SendStep::Configure, Fate::Failed(error)) if classify(error) == Failure::Other => {
            format!("Could not switch the model: {error}. Your message is back in the box.")
        }
        (SendStep::Configure, Fate::Unknown) => {
            "Could not confirm the model change. Your message is back in the box.".into()
        }
        (_, Fate::Failed(error)) if !error.is_uncertain() => failure_text(error),
        _ => UNKNOWN.into(),
    }
}

/// A retry reuses the input ID, owner, and original mode only while
/// the entire submitted draft is unchanged.
struct Draft {
    input: String,
    binding: SubmitBinding,
    text: String,
    attachments: Vec<Attachment>,
    mode: Send,
}

enum SendStep {
    Claim(Box<Command>),
    Configure,
    Submit,
}

impl Draft {
    fn is_shell(&self) -> bool {
        self.mode == Send::Shell
    }

    fn configure_or_submit(
        &self,
        hub: &Hub,
        session: &SessionKey,
        configure: Option<Command>,
    ) -> (RequestId, SendStep) {
        match configure {
            Some(command) => (
                hub.request_submit(session, command, self.binding.clone()),
                SendStep::Configure,
            ),
            None => (self.submit(hub, session, false), SendStep::Submit),
        }
    }

    fn submit(&self, hub: &Hub, session: &SessionKey, take_control: bool) -> RequestId {
        hub.request_submit(session, self.command(take_control), self.binding.clone())
    }

    fn command(&self, take_control: bool) -> Command {
        let id = self.input.clone();
        match &self.mode {
            Send::Shell => Command::Shell {
                id,
                command: shell_source(&self.text).expect("a shell draft").into(),
            },
            Send::Steer(turn) => Command::Steer {
                id,
                text: self.text.clone(),
                turn: turn.to_string(),
                attachments: self.attachments.clone(),
                take_control,
            },
            Send::Queue => Command::Submit {
                id,
                text: self.text.clone(),
                mode: SubmitMode::Queue,
                attachments: self.attachments.clone(),
                take_control,
            },
            Send::PlanQueue {
                lineage,
                expected_planning,
            }
            | Send::GuardedQueue {
                lineage,
                expected_planning,
            } => Command::PlanQueue {
                id,
                text: self.text.clone(),
                lineage: lineage.clone(),
                expected_planning: *expected_planning,
                attachments: self.attachments.clone(),
                take_control,
            },
        }
    }
}

/// A send that waits for its outcome.
struct Sent {
    request: RequestId,
    draft: Draft,
    /// The attachment chips to remove only after acceptance.
    chips: Vec<u64>,
    draft_revision: u64,
    step: SendStep,
    recovering: bool,
    /// It was sent from `held`, not from the box, which stays the
    /// reader's next draft.
    detached: bool,
    /// The picks the send carried: an acceptance clears them unless the
    /// reader picked again meanwhile.
    staged: Staged,
}

/// The text an event types. Between two pages macOS knows of no field, and
/// a letter arrives as a key press.
pub(super) fn typed(event: &Event) -> Option<&str> {
    match event {
        Event::Text(ev_host::TextEvent::Commit(text), _) => Some(text),
        Event::Key(key) if key.state == ev_host::KeyState::Down => key
            .text
            .as_deref()
            .filter(|text| !text.chars().any(char::is_control)),
        _ => None,
    }
}

/// What the box offers while its text is a slash command: the chips,
/// the highlighted one, and what the suggestions were made from, so that
/// a frame that changed none of it makes none.
#[derive(Default)]
pub struct Slash {
    items: Option<Vec<Suggestion>>,
    at: usize,
    /// The field's revision and the models' identity the items were
    /// made for.
    seen: Option<(u64, usize)>,
    /// What the items depend on besides those changed.
    dirty: bool,
}

/// A slash command's request that waits for the server: the text stays
/// in the box until it is accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SlashSent {
    request: RequestId,
    text: String,
    /// What the command does, as a verb phrase for its failure.
    what: &'static str,
    /// The mode of the box the request carries out: its answer ends it.
    aim: Option<Aim>,
    planning: Option<bool>,
    /// What goes back to the box when the request fails.
    held: Option<String>,
}

struct StartGuard {
    incarnation: Option<String>,
    aim: Option<Aim>,
    /// The box moved from another session: all its images go up, not only
    /// those of held messages.
    moved: bool,
}

/// A message the reader sent that waits for the session, or for the
/// message before it. It is not the draft: the box is free for the next.
struct Held {
    text: String,
    /// The chips it carries, which stay above the box until they are sent.
    chips: Vec<u64>,
}

/// The message a session opens with until its journal has it; none stops
/// showing one.
pub(crate) struct Opening(pub(crate) Option<String>);

/// The unsent answers of a closed tab, for when it opens again.
#[derive(Default)]
pub(crate) struct KeptAnswers {
    /// The answer to the question that waited.
    question: Option<answer::Form>,
    /// The replies to cards, by card.
    cards: rustc_hash::FxHashMap<String, Option<answer::Form>>,
}

/// One session's composer.
// independent facts of one box, not a state machine
#[allow(clippy::struct_excessive_bools)]
#[derive(Default)]
pub struct Composer {
    /// The text field's state: the draft.
    pub field: TextFieldState,
    /// The nonblocking question card the reader chose to reply to: its
    /// panel takes the box's place until it is sent or put away.
    pub replying: Option<Arc<Question>>,
    /// Card drafts kept after Send. An empty slot means the form is open.
    pub(crate) reply_drafts: rustc_hash::FxHashMap<String, Option<answer::Form>>,
    /// The answer a closed tab left, until its question is on screen.
    kept_answer: Option<answer::Form>,
    /// The question answered here. its panel holds the keyboard until the
    /// server takes the answer; then the message box gets it.
    answered: Option<String>,
    sent: Option<Sent>,
    retry: Option<Draft>,
    forget_input_confirm: bool,
    input_uncertain: bool,
    /// What Start and the Enters after it sent, in order.
    held: std::collections::VecDeque<Held>,
    /// The feed shows the first held message: the box does not list it.
    held_shown: bool,
    /// What the feed is to show as the session's opening message, or that
    /// it is to stop.
    announce: Option<Opening>,
    /// Counts the changes of the messages that are not in the box.
    held_revision: u64,
    start_guard: Option<StartGuard>,
    start_binding: Option<SubmitBinding>,
    /// The images above the box.
    pub attach: Attachments,
    /// The revision of the chips the records last saw.
    saved_chips: u64,
    /// The thumbnails of the chips in the last frame, for the paint pass.
    pub thumbs: Vec<crate::chrome::chips::Thumb>,
    error: Option<String>,
    /// What the reader chose for the question that waits.
    pub form: answer::Form,
    /// When the reader last typed with this pane in command.
    typed_at: Option<ev_host::Time>,
    /// The client that controls the session when it is not this one.
    other: Option<String>,
    seen_controller: String,
    /// The controller a refusal named, for when the snapshot has not.
    refused_by: Option<String>,
    /// The status line that says so.
    control_text: String,
    /// The first Enter asked to take control; the next one does.
    confirm: Option<Send>,
    shell_confirm: Option<u64>,
    /// Commands sent without waiting for their outcome: acknowledged
    /// when they finish, so the hub does not keep them.
    loose: Vec<RequestId>,
    /// Pending inputs whose removal waits for the server.
    discarding: HashSet<String>,
    /// The discard requests that are on their way, with their inputs.
    discards: Vec<(RequestId, String)>,
    /// the approval action stays busy through request acceptance until
    /// its exact pending journal target changes or disappears.
    deciding: Option<decision::Pending>,
    /// What the reader picked for the next message: sent with it.
    pub staged: Staged,
    /// The models and efforts the server offers; none until it answers.
    pub models: Option<Arc<Models>>,
    /// When the lists were last asked for.
    pub models_asked: Option<Time>,
    /// The session's own model and effort, from its snapshot.
    now: (String, String),
    /// The authoritative provider from the session facts; empty records mean Codex.
    provider: String,
    /// The stop request that is on its way: its status says "Stopping".
    stopping: Option<RequestId>,
    /// Focus the field in the next frame.
    focus: bool,
    /// The field that shows this message, as the last frame declared it:
    /// when the message moves to another page's box, what was typed for the
    /// old one in between comes along.
    shown_by: Option<Id>,
    /// The revisions of the field and of the held messages the records
    /// last saw.
    saved: (u64, u64),
    /// The node of the field in the last frame that declared it.
    pub field_id: Option<Id>,
    voice_choices: slash::VoiceChoices,
    voice_owner: Arc<str>,
    /// The slash commands on offer.
    slash: Slash,
    /// A line the box shows for what a command said (not an error).
    notice: Option<String>,
    pub(crate) draft_unavailable: bool,
    /// A command that waits for a request.
    slash_sent: Option<SlashSent>,
    planning_receipt: Option<(std::sync::Arc<ev_protocol::command::Accepted>, bool)>,
    planning_unconfirmed: bool,
    planning_send: Option<(u64, u64)>,
    /// Esc cleared the box: the same press, seen again in the frame that
    /// follows, must not also stop the turn.
    eaten: bool,
    /// The command whose first Enter asked to take control.
    armed: Option<(Slashed, Option<String>)>,
    /// The draft editor, while it is open (Ctrl-G).
    pub draft: Option<crate::draft_editor::Draft>,
    /// The mode `/plan` or `/goal` turned the box into.
    aim: Option<Aim>,
}

/// What typing `/plan` or `/goal` turns the box into, as on iOS: the
/// command leaves the text and the box takes the mode's color.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Aim {
    /// Plan mode was asked for; the session's own state takes over once
    /// the server has it.
    Plan,
    /// The next Enter sets the box's text as the session's goal.
    Goal,
}

impl Aim {
    /// Takes the command out of `field` and into the aim, keeping the
    /// words after it and the caret on them; the separator goes with the
    /// command. Home's box and the session's box share this.
    pub(crate) fn take(field: &mut TextFieldState) -> Option<Self> {
        if field.composition().is_some() {
            return None;
        }
        let text = field.text();
        let (aim, rest) = Self::parse(text)?;
        let removed = text.len() - rest.len();
        let (anchor, head) = field.selection();
        let rest = rest.to_owned();
        field.set_text(&rest);
        field.select(anchor.saturating_sub(removed), head.saturating_sub(removed));
        Some(aim)
    }

    /// The box's mode while this aim holds it.
    pub(crate) fn mode(self) -> Mode {
        match self {
            Self::Plan => Mode::Plan,
            Self::Goal => Mode::Goal,
        }
    }

    /// The aim a draft starts, with the text after the command. The
    /// command counts once whitespace follows it, the separator, so a
    /// word typed key by key, such as `/planner` or `/plan/notes`, stays
    /// text; the bare command waits for that key or for its chip.
    fn parse(text: &str) -> Option<(Self, &str)> {
        [("/plan", Self::Plan), ("/goal", Self::Goal)]
            .into_iter()
            .find_map(|(name, aim)| {
                let rest = text.strip_prefix(name)?;
                rest.starts_with(char::is_whitespace)
                    .then(|| (aim, rest.trim_start()))
            })
    }
}

/// What the reader chose, for the window to carry out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Stop the running turn.
    Stop,
}

/// What the box is for: Plan mode wins over a goal. The border
/// shows the mode; some modes also need a status line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Compose,
    Plan,
    Fork,
    Goal,
    GoalPaused,
    /// The goal used its token budget: the box says so, as the iOS goal
    /// bar does, and takes messages and commands as it does with no goal.
    GoalSpent,
    Shell,
}

impl Mode {
    /// The mode of a session: whether Plan mode is on, and where its
    /// goal stands.
    pub fn of(planning: bool, goal: Option<Stand>) -> Self {
        match goal {
            _ if planning => Self::Plan,
            Some(Stand::Working) => Self::Goal,
            Some(Stand::Paused) => Self::GoalPaused,
            Some(Stand::BudgetLimited) => Self::GoalSpent,
            _ => Self::Compose,
        }
    }

    /// A leading `!` always identifies a shell draft. Otherwise a session
    /// in no mode takes the one `/plan` or `/goal` turned the box into.
    fn typed(self, text: &str, aim: Option<Aim>) -> Self {
        if shell_source(text).is_some() {
            return Self::Shell;
        }
        if slash::fork_prompt(text).is_some() {
            return Self::Fork;
        }
        match aim {
            _ if !matches!(self, Self::Compose | Self::GoalSpent) => self,
            Some(Aim::Plan) => Self::Plan,
            Some(Aim::Goal) => Self::Goal,
            None => self,
        }
    }

    /// The palette slot of the mode's color, and the words above the box
    /// for a mode whose color alone does not say enough.
    pub(crate) fn look(self) -> Option<(Option<&'static str>, u8)> {
        match self {
            Self::Compose => None,
            Self::Plan => Some((None, role::MODE_PLAN)),
            Self::Fork => Some((Some("Fork · Files stay shared"), role::MODE_FORK)),
            Self::Goal => Some((None, role::MODE_GOAL)),
            Self::GoalPaused => Some((Some("Goal paused"), role::MODE_GOAL)),
            Self::GoalSpent => Some((Some("Goal budget reached"), role::MODE_GOAL)),
            Self::Shell => Some((Some("Shell mode"), role::MODE_SHELL)),
        }
    }

    /// What the empty box asks for in a mode that says no words.
    pub(crate) fn placeholder(self) -> Option<&'static str> {
        match self {
            Self::Plan => Some("Describe what to plan; Backspace leaves Plan mode"),
            Self::Goal => Some("Describe the goal; Enter sets it, Backspace leaves"),
            _ => None,
        }
    }
}

/// Only a literal first character changes the kind of a draft.
fn shell_source(text: &str) -> Option<&str> {
    text.strip_prefix('!')
}

/// What the composer shows besides its field.
// independent facts of one frame, not a state machine
#[allow(clippy::struct_excessive_bools)]
pub struct View<'a> {
    /// Current layout width of this pane, not the previous frame.
    pub pane_width: f32,
    /// The session mode before considering the first character of a draft.
    pub mode: Mode,
    /// Room beside the reading column, as the feed above has it.
    pub inset: f32,
    /// The machine owning this session, if shown on a live page.
    pub machine: Option<&'a str>,
    /// The question that waits for an answer.
    pub question: Option<&'a Question>,
    /// A turn runs.
    pub running: bool,
    /// The open turn is a shell command that cannot be steered.
    pub shell_running: bool,
    /// The work rail above the composer already supplies its top inset.
    pub(crate) work_above: bool,
    /// The session's journal holds a `close`.
    pub closed: bool,
    /// The conversation goes on in another session, which a button opens.
    pub goes_on: bool,
    /// Commands sent for the session and not finished.
    pub pending: u32,
    /// The inputs that have not run yet.
    pub waiting: &'a [PendingInput],
    /// The keys of the box's commands, with the reader's changes.
    pub keys: &'a Keys,
    /// The Plan line, when the session has Plan state.
    pub plan: Option<crate::chrome::plan::View<'a>>,
    pub planning_pending: Option<bool>,
    pub open_turn: Option<&'a std::sync::Arc<str>>,
    /// The room (or pending room) belonging to this session.
    pub(crate) voice: Option<crate::voice_ops::ComposerVoice<'a>>,
}

impl Composer {
    /// A composer holding `draft`.
    pub fn new(draft: &str) -> Self {
        let mut composer = Self::default();
        composer.field.set_text(draft);
        composer.saved = (composer.field.revision(), 0);
        composer
    }

    /// A composer holding `draft` and the images that were above the box
    /// when the viewer last ran.
    pub(crate) fn restored(draft: &str, chips: &[SavedChip], draft_unavailable: bool) -> Self {
        let mut composer = Self::new(draft);
        composer.restore_chips(chips);
        composer.draft_unavailable = draft_unavailable;
        composer
    }

    /// Puts back the images of the record: a ready one as it was, one that
    /// did not finish as failed, with Retry when its file can still be
    /// read. The check of a file runs on the worker (`Attachments::restore`):
    /// nothing here touches the disk.
    pub fn restore_chips(&mut self, chips: &[SavedChip]) {
        if chips.is_empty() {
            return;
        }
        let lost = self.attach.restore(chips);
        self.saved_chips = self.attach.saved_revision();
        if !lost.is_empty() {
            self.notice = Some(lost);
        }
    }

    /// The chips the send in flight carries: they stay as they are until
    /// the server answers, as the old viewer's `locked` chips did.
    pub fn locked_chips(&self) -> &[u64] {
        self.sent.as_ref().map_or(&[], |sent| &sent.chips)
    }

    /// Removes a chip unless a send in flight carries it.
    pub fn remove_chip(&mut self, id: u64) {
        if !self.locked_chips().contains(&id) {
            self.attach.remove(id);
        }
    }

    /// Tries a failed chip again unless a send in flight carries it.
    pub fn retry_chip(&mut self, id: u64) -> Option<crate::chrome::attach::Work> {
        if self.locked_chips().contains(&id) {
            return None;
        }
        self.attach.retry(id)
    }

    /// What the record keeps of the images when they changed since the
    /// last call.
    pub fn changed_chips(&mut self) -> Option<Vec<SavedChip>> {
        let revision = self.attach.saved_revision();
        (revision != std::mem::replace(&mut self.saved_chips, revision))
            .then(|| self.attach.saved())
    }

    /// Continues what was typed into `field`, which this composer replaces.
    pub(crate) fn continue_field(&mut self, field: Option<Id>, text: &str) {
        self.shown_by = field;
        self.field.insert(text);
    }

    /// The field is `now`: the text that arrived for the one before it, in
    /// the frame that has only the new one, goes into the box.
    fn follow_field(&mut self, ui: &Ui, now: Id) {
        let Some(before) = self.shown_by.replace(now).filter(|id| *id != now) else {
            return;
        };
        for event in ui.events().filter(|e| e.target == Some(before)) {
            if let Some(text) = typed(&event.event)
                && !event.consumed()
            {
                self.field.insert(text);
                event.consume();
            }
        }
    }

    /// Asks for keyboard focus in the next frame.
    pub fn focus(&mut self) {
        self.focus = true;
    }

    /// The reader went to this conversation: the box takes the keyboard.
    /// An open draft knows itself whether it had it, unless the panel of a
    /// question took it: that question can leave while the tab is hidden,
    /// and nothing would have the keyboard then.
    pub(crate) fn selected(&mut self) {
        if self.draft.is_none() || self.answered.is_some() {
            self.focus();
        }
    }

    /// Withdraws a request for keyboard focus that the next frame has not
    /// carried out: something else that opens with the conversation (the
    /// find bar) takes the keyboard.
    pub fn cancel_focus(&mut self) {
        self.focus = false;
    }

    pub(crate) fn restore_draft_text(&mut self, text: &str) {
        self.field.set_text(text);
        self.saved = (self.field.revision(), self.held_revision);
        self.draft_unavailable = false;
    }

    /// The text to record as the draft, when it changed since the last
    /// call.
    pub fn changed_draft(&mut self) -> Option<Cow<'_, str>> {
        let revision = (self.field.revision(), self.held_revision);
        if revision == std::mem::replace(&mut self.saved, revision) {
            None
        } else {
            self.draft_unavailable = false;
            Some(self.unsent_text())
        }
    }

    /// Everything the server has not taken yet: the held messages, then
    /// the box. A viewer that ends now offers it as the draft.
    pub fn unsent_text(&self) -> Cow<'_, str> {
        let sent = self.sent.as_ref().filter(|sent| sent.detached);
        if sent.is_none() && self.held.is_empty() {
            return Cow::Borrowed(self.field.text());
        }
        let texts = sent
            .map(|sent| &sent.draft.text)
            .into_iter()
            .chain(self.held.iter().map(|held| &held.text));
        let mut out = texts.fold(String::new(), |out, text| join(&out, text));
        out = join(&out, self.field.text());
        Cow::Owned(out)
    }

    /// The chips the box offers now: `None` when its text is not a slash
    /// command.
    pub fn slash_items(&self) -> Option<&[Suggestion]> {
        self.slash.items.as_deref()
    }

    /// The highlighted chip.
    pub fn slash_at(&self) -> usize {
        self.slash.at
    }

    /// What the last command said, if it did.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Says something about the command that ran.
    pub fn say(&mut self, text: impl Into<String>) {
        self.notice = Some(text.into());
    }

    /// Replaces the text of the box (a command's text, a prefill).
    pub fn set_box(&mut self, text: &str) {
        self.field.set_text(text);
        self.focus = true;
    }

    /// Forgets what a command said and the takeover it armed.
    pub fn dismiss(&mut self) {
        self.notice = None;
        self.armed = None;
    }

    /// Clears the box and what a command said.
    pub fn clear_box(&mut self) {
        self.field.set_text("");
        self.notice = None;
        self.armed = None;
    }

    /// The mode `/plan` or `/goal` turned the box into.
    pub fn aim(&self) -> Option<Aim> {
        self.aim
    }

    /// A request that changes the box's mode waits for the server.
    pub fn awaits_mode(&self) -> bool {
        self.slash_sent.as_ref().is_some_and(|s| s.aim.is_some())
    }

    /// Leaves or enters a mode of the box's own.
    pub fn set_aim(&mut self, aim: Option<Aim>) {
        self.aim = aim;
    }

    /// Takes `/plan` or `/goal` out of the box's text and into its mode,
    /// keeping the words after it and the caret on them; the separator
    /// goes with the command.
    fn take_aim(&mut self) -> Option<Aim> {
        let aim = Aim::take(&mut self.field)?;
        self.aim = Some(aim);
        self.notice = None;
        self.armed = None;
        Some(aim)
    }

    /// What the last failure says, if there was one.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref().or(self.form.error.as_deref())
    }

    /// Takes the answers that were not sent, as the tab closes.
    pub(crate) fn take_answers(&mut self) -> Option<KeptAnswers> {
        let form = std::mem::take(&mut self.form);
        if !form.sending() && form.has_local_work() {
            match self.reply_drafts.get_mut(form.question_id()) {
                Some(slot) => *slot = Some(form),
                None => self.kept_answer = Some(form),
            }
        }
        let mut cards = std::mem::take(&mut self.reply_drafts);
        cards.retain(|_, form| form.as_ref().is_some_and(answer::Form::has_local_work));
        let question = self.kept_answer.take();
        (question.is_some() || !cards.is_empty()).then_some(KeptAnswers { question, cards })
    }

    /// Gives a tab that opens again the answers it left.
    pub(crate) fn keep_answers(&mut self, kept: KeptAnswers) {
        self.kept_answer = kept.question;
        self.reply_drafts = kept.cards;
    }

    /// Drops the answers that no question of the live session `snap` takes.
    pub(crate) fn drop_settled(&mut self, snap: &ev_live::SessionSnap) {
        if snap.questions_waiting == 0 {
            // no card takes a reply any more, and none shows the words
            self.reply_drafts.clear();
        }
        if snap.question.is_none() {
            // it was settled while the tab was closed
            self.kept_answer = None;
        }
    }

    /// Whether closing the tab would lose what the reader did here: a
    /// draft editor with unsaved text, text in the box, answers, chips, or a send
    /// on its way.
    pub fn has_local_work(&self) -> bool {
        self.draft
            .as_ref()
            .is_some_and(crate::draft_editor::Draft::blocks)
            || !self.field.text().trim().is_empty()
            || self.has_answer()
            || (self.reply_drafts.values().flatten()).any(answer::Form::has_local_work)
            || !self.attach.is_empty()
            || !self.held.is_empty()
            || self.start_guard.is_some()
            || self.sending()
    }

    /// An answer waits to be sent, on screen or until its question is.
    fn has_answer(&self) -> bool {
        self.form.has_local_work()
            || (self.kept_answer.as_ref()).is_some_and(answer::Form::has_local_work)
    }

    /// All there is here is words in the box, which any box can take.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn only_words(&self) -> bool {
        self.can_hand_on()
            // it may be sent already: only this box can ask for the same
            // input again
            && !self.has_uncertain_input_retry()
            // keep the draft in the box while it holds a blocking answer
            && !self.has_answer()
            && self.attach.is_empty()
            && self.draft.is_none()
            && self.sends_plainly()
            && !self.field.text().trim().is_empty()
    }

    /// Words from another box can go in here and mean what they did there.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn takes_words(&self) -> bool {
        !self.has_local_work() && !self.draft_unavailable && self.sends_plainly()
    }

    /// No goal or plan is asked for, and no model or effort was picked: they
    /// are of this box, and its words go nowhere without them.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn sends_plainly(&self) -> bool {
        self.aim.is_none() && self.staged.is_empty()
    }

    /// A send waits for the hub's word.
    pub fn sending(&self) -> bool {
        self.sent.is_some() || self.form.sent.is_some()
    }

    /// The input id the next send of the same text will carry: the one of
    /// the failed send, kept for the retry.
    pub fn retry_id(&self) -> Option<&str> {
        self.retry.as_ref().map(|draft| draft.input.as_str())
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
        let action = if self.shell_draft() {
            "run the command"
        } else {
            "send"
        };
        format!(
            "{}{} controls this session. Press Enter again to take control and {action}.",
            head.unwrap_or_default(),
            chars.as_str()
        )
    }

    /// Takes the controller from the session's snapshot: the text of the
    /// control notice is made when it changes, not every frame.
    pub fn set_controller(&mut self, client: &str, ours: bool) {
        if self.seen_controller != client {
            self.seen_controller.clear();
            self.seen_controller.push_str(client);
            self.armed = None;
            self.refused_by = None;
            self.confirm = None;
            self.shell_confirm = None;
        }
        let other = (!client.is_empty() && !ours).then_some(client);
        if self.other.as_deref() != other {
            self.other = other.map(str::to_owned);
            self.control_text = self
                .other
                .as_ref()
                .map(|c| {
                    let name = who(c);
                    let (first, rest) = name.split_at(1);
                    format!("{}{rest} controls this session", first.to_uppercase())
                })
                .unwrap_or_default();
            self.confirm = None;
        }
    }

    /// Takes back every message that was not sent: the reader reviews
    /// them in the box.
    pub(crate) fn return_held(&mut self) {
        self.start_guard = None;
        self.start_binding = None;
        let texts = self.held.drain(..).map(|held| held.text);
        let text = texts.fold(String::new(), |out, text| join(&out, &text));
        self.return_text(&text);
        self.held_changed();
        self.announce = Some(Opening(None));
    }

    /// Returns unsent words ahead of the current message draft.
    pub(crate) fn return_text(&mut self, text: &str) {
        if !text.trim().is_empty() {
            self.field.set_text(&join(text, self.field.text()));
        }
    }

    fn held_changed(&mut self) {
        self.held_revision += 1;
        self.held_shown &= !self.held.is_empty();
    }

    /// Holds `text` with every image above the box as the first message of
    /// a session that is being made. `shown`: the feed shows it.
    pub(crate) fn start_with(&mut self, text: &str, images: Attachments, shown: bool) {
        self.attach = images;
        if shell_source(text).is_some() {
            // a command runs only on an Enter in the session itself
            self.field.set_text(text);
            return;
        }
        let chips = self.attach.ready_ids();
        if text.is_empty() && chips.is_empty() {
            return;
        }
        self.held.push_back(Held {
            text: text.to_owned(),
            chips,
        });
        self.held_shown = shown && !text.is_empty();
        if self.held_shown {
            self.announce = Some(Opening(Some(text.to_owned())));
        }
        self.held_revision += 1;
    }

    /// The session exists: what is held may go once it is live and is the
    /// one the create reply named.
    pub(crate) fn session_made(&mut self, incarnation: Option<String>, aim: Option<Aim>) {
        // photos can arrive while the session is made
        let photos = self.held.front().is_some_and(|held| !held.chips.is_empty());
        if aim == Some(Aim::Goal) && photos {
            self.return_held();
            self.set_aim(aim);
            self.say(GOAL_ATTACHMENTS);
            return;
        }
        if !self.held.is_empty() || aim.is_some() || !self.attach.is_empty() {
            self.start_guard = Some(StartGuard {
                incarnation,
                aim,
                moved: false,
            });
        }
    }

    /// This is an assistant's box, whose draft follows its next chapter.
    pub(crate) fn follows_chapters(&mut self) {
        self.attach.keep_pixels();
    }

    /// Whether the draft can leave for another session: nothing in the box
    /// waits for an answer only this session gets. A send that failed is a
    /// draft again.
    pub(crate) fn can_hand_on(&self) -> bool {
        !self.sending()
            && self.slash_sent.is_none()
            && self.start_guard.is_none()
            && self.held.is_empty()
    }

    /// Moves the unsent draft into `next`, the empty box of the session the
    /// conversation goes on in. What the reader picked there already stays.
    /// Returns the image work to run there.
    pub(crate) fn hand_on(
        &mut self,
        next: &mut Composer,
        incarnation: Option<String>,
    ) -> Vec<crate::chrome::attach::Work> {
        std::mem::swap(&mut self.field, &mut next.field);
        std::mem::swap(&mut self.attach, &mut next.attach);
        if next.staged.is_empty() {
            std::mem::swap(&mut self.staged, &mut next.staged);
        }
        std::mem::swap(&mut self.draft, &mut next.draft);
        // a mode picked there is for words typed there, not for the moved ones
        if next.aim.is_none() || !next.field.text().is_empty() {
            std::mem::swap(&mut self.aim, &mut next.aim);
        }
        // the other session cannot know the input of a failed send: there
        // the text is a new message, which the reader may have sent already
        if self.has_uncertain_input_retry() {
            next.say("This message may already be sent. Check the earlier messages first.");
        }
        self.retry = None;
        self.input_uncertain = false;
        self.error = None;
        // revisions of two boxes can be equal: both records are written
        for composer in [self, &mut *next] {
            composer.saved = (u64::MAX, u64::MAX);
            composer.saved_chips = u64::MAX;
        }
        if next.attach.is_empty() {
            return Vec::new();
        }
        next.start_guard = Some(StartGuard {
            incarnation,
            aim: None,
            moved: true,
        });
        next.attach.disown()
    }

    /// Whether something entered waits only for its session to take it.
    pub(crate) fn waits_to_send(&self) -> bool {
        self.start_guard.is_some()
            || (!self.held.is_empty() && self.sent.is_none() && self.retry.is_none())
    }

    /// Whether `requests` answers a message that went out on its own: the
    /// next one waits for that answer, on screen or not.
    pub(crate) fn held_answered(&self, requests: &Requests, session: &SessionKey) -> bool {
        self.sent
            .as_ref()
            .filter(|sent| sent.detached)
            .is_some_and(|sent| requests.fate(session, sent.request) != Fate::Waiting)
    }

    /// The session was just made and is not known to be the live one yet.
    pub(crate) fn starting(&self) -> bool {
        self.start_guard.is_some()
    }

    /// Whether an Enter now goes behind messages that wait to be sent.
    pub(crate) fn sends_behind(&self) -> bool {
        self.retry.is_none()
            && (!self.held.is_empty() || self.sent.as_ref().is_some_and(|sent| sent.detached))
    }

    /// The images of the messages that wait to be sent.
    pub(crate) fn held_chips(&self) -> Vec<u64> {
        let held = self.held.iter().flat_map(|held| &held.chips);
        held.copied().collect()
    }

    /// Holds the box's message behind those that wait and empties the box.
    pub(crate) fn hold_message(&mut self) {
        if self.shell_draft() {
            self.say("Shell commands run once the session is ready; your draft is kept.");
            return;
        }
        let text = self.field.text().trim().to_owned();
        let chips = self.free_chips();
        if text.is_empty() && chips.is_empty() {
            return;
        }
        if let Some(why) = self.attach.refused(&chips) {
            self.notice = Some(why);
            return;
        }
        self.held.push_back(Held { text, chips });
        self.field.set_text("");
        self.dismiss();
        self.held_revision += 1;
    }

    /// The images above the box that no message has taken.
    fn free_chips(&self) -> Vec<u64> {
        let sent = self.sent.as_ref().filter(|sent| sent.detached);
        let mut ids = self.attach.ready_ids();
        ids.retain(|id| {
            !self.held.iter().any(|held| held.chips.contains(id))
                && !sent.is_some_and(|sent| sent.chips.contains(id))
        });
        ids
    }

    /// The held messages the feed does not show, and whether each is the
    /// next to go.
    pub(crate) fn held_messages(&self) -> impl Iterator<Item = (usize, &str)> {
        self.held
            .iter()
            .enumerate()
            .skip(usize::from(self.held_shown))
            .map(|(at, held)| (at, held.text.as_str()))
    }

    /// What was written after Start's message `first`, held or in the box.
    pub(crate) fn later_text(&self, first: &str) -> String {
        // only a message the feed shows is Start's: a source alone holds none
        let later = self.held.iter().skip(usize::from(self.held_shown));
        let text = later.fold(String::new(), |out, held| join(&out, &held.text));
        let mut typed = self.field.text();
        // a command is not held: it waits in the box, where Home has it too
        if shell_source(first).is_some()
            && let Some(rest) = typed.strip_prefix(first)
        {
            typed = rest.trim_start();
        }
        join(&text, typed)
    }

    /// Puts a held message back in the box, before what it holds.
    pub(crate) fn unhold(&mut self, at: usize) {
        if let Some(held) = self.held.remove(at) {
            let text = join(&held.text, self.field.text());
            self.set_box(&text);
            self.held_changed();
        }
    }

    /// The first held message as a goal's objective.
    pub(crate) fn take_objective(&mut self) -> Option<String> {
        let held = self.held.pop_front()?;
        self.held_shown = false;
        self.held_revision += 1;
        Some(held.text)
    }

    /// What the feed is to show as the opening message, once it changes.
    pub(crate) fn take_announced(&mut self) -> Option<Opening> {
        self.announce.take()
    }

    pub(crate) fn start_setup(
        &mut self,
        snap: &ev_live::SessionSnap,
        hub: &Hub,
        session: &SessionKey,
    ) -> Option<(Option<Aim>, SubmitBinding, Vec<u64>)> {
        let guard = self.start_guard.as_ref()?;
        let Some(expected) = guard.incarnation.as_deref().filter(|id| !id.is_empty()) else {
            self.return_held();
            self.say("Could not confirm the created session. Review the draft and photos before sending.");
            return None;
        };
        if snap.status != ev_live::Status::Live || snap.lineage.as_deref().is_none_or(str::is_empty)
        {
            return None;
        }
        let binding = hub.submit_binding(session);
        if !binding.matches_live_incarnation(expected) {
            self.return_held();
            self.say("The session changed. Review the draft and photos before sending.");
            return None;
        }
        if snap.closed || (!snap.controller.ours && !snap.controller.client.is_empty()) {
            self.return_held();
            self.say(
                "The session is closed or controlled elsewhere. Review the draft before sending.",
            );
            return None;
        }
        let (aim, moved) = (guard.aim, guard.moved);
        let chips = self.attach.ready_ids();
        if let Some(held) = self.held.front()
            && !held.chips.iter().all(|id| chips.contains(id))
        {
            // the reader took an image out: nothing goes up unasked
            self.return_held();
            return None;
        }
        self.start_guard = None;
        self.start_binding = Some(binding.clone());
        // only what was entered: an image still above the box goes nowhere,
        // unless the whole box moved here
        let upload = if moved { chips } else { self.held_chips() };
        Some((aim, binding, upload))
    }

    pub(crate) fn draft_revision(&self) -> (u64, u64) {
        (self.field.revision(), self.attach.content_revision())
    }

    /// Sends the first held message once the session is live, the one
    /// before it was accepted and its images are up.
    pub(crate) fn submit_held(
        &mut self,
        hub: &Hub,
        session: &SessionKey,
        snap: &ev_live::SessionSnap,
    ) -> bool {
        if self.start_guard.is_some()
            || self.planning_request_waiting()
            || self.planning_unconfirmed
            || self.sent.is_some()
            || self.slash_sent.is_some()
            || self.retry.is_some()
            || snap.status != ev_live::Status::Live
        {
            return false;
        }
        let Some(held) = self.held.front() else {
            self.start_binding = None;
            return false;
        };
        let mut waits = false;
        for id in &held.chips {
            use super::attach::State;
            match self.attach.chips().iter().find(|chip| chip.id == *id) {
                Some(chip) if matches!(chip.state, State::Ready(_)) => {}
                Some(chip) if !matches!(chip.state, State::Failed(_)) => waits = true,
                // the reader took an image out, or it needs one: the
                // message is a draft again
                _ => {
                    self.return_held();
                    return false;
                }
            }
        }
        if waits {
            return false;
        }
        let binding = self
            .start_binding
            .clone()
            .unwrap_or_else(|| hub.submit_binding(session));
        if !binding.same_owner(&hub.submit_binding(session)) {
            self.return_held();
            self.say("The session changed. Review the draft and photos before sending.");
            return false;
        }
        if snap.closed || self.other.is_some() {
            self.return_held();
            self.say(
                "The session is closed or controlled elsewhere. Review the draft before sending.",
            );
            return false;
        }
        let Some(mode) = self.queue_mode(snap) else {
            return false;
        };
        let attachments = match self.attach.ready_of(&held.chips, &binding) {
            Ok(attachments) => attachments,
            Err(why) => {
                self.return_held();
                self.notice = Some(why);
                return false;
            }
        };
        let held = self.held.pop_front().expect("the first held message");
        self.held_shown = false;
        self.send(hub, session, (mode, held.text, attachments), binding, false);
        if let Some(sent) = &mut self.sent {
            sent.chips = held.chips;
            sent.detached = true;
        }
        self.held_revision += 1;
        true
    }

    pub(crate) fn shell_draft(&self) -> bool {
        shell_source(self.field.text()).is_some()
    }

    pub(crate) fn submit_shell(
        &mut self,
        hub: &Hub,
        session: &SessionKey,
        blocked: Option<&str>,
        pasted_image: bool,
        binding: SubmitBinding,
    ) -> bool {
        if self.sends_behind() {
            self.say("Shell commands run once your messages are sent; your draft is kept.");
            return false;
        }
        if self.has_uncertain_input_retry() {
            self.say("This draft may already be sent. Restore it and choose Retry, or forget its retry before sending a new command.");
            return false;
        }
        if self.sent.is_some() || self.slash_sent.is_some() {
            return false;
        }
        let Some(command) = shell_source(self.field.text()) else {
            return false;
        };
        if command.trim().is_empty() {
            self.notice = Some("Type a command after !.".into());
            return false;
        }
        if command.len() > ev_protocol::command::MAX_SHELL_COMMAND_BYTES || command.contains('\0') {
            self.notice = Some("Use a shell command of at most 64 KiB without NUL.".into());
            return false;
        }
        if let Some(reason) = blocked {
            self.notice = Some(reason.into());
            return false;
        }
        if pasted_image || !self.attach.is_empty() {
            self.notice = Some("Remove the attachments before running a shell command.".into());
            return false;
        }
        let revision = self.field.revision();
        if (self.other.is_some() || self.refused_by.is_some())
            && (self.confirm.is_none() || self.shell_confirm != Some(revision))
        {
            self.confirm = Some(Send::Shell);
            self.shell_confirm = Some(revision);
            return false;
        }
        self.confirm = None;
        self.shell_confirm = None;
        self.send(
            hub,
            session,
            (Send::Shell, self.field.text().to_owned(), Vec::new()),
            binding,
            false,
        );
        true
    }

    /// Sends the field's text to `session` as `mode`; returns whether a
    /// request went out. Nothing is sent for empty text, while a send
    /// waits, or in a closed session (which says so). When another client
    /// controls the session the first call asks for a confirmation and
    /// the second takes control and sends.
    pub(crate) fn submit(
        &mut self,
        hub: &Hub,
        session: &SessionKey,
        (mode, closed): (Send, bool),
        binding: SubmitBinding,
    ) -> bool {
        self.planning_send = None;
        // The field can change again after a submit event in the same frame.
        if slash::fork_prompt(self.field.text()).is_some() {
            return false;
        }
        self.submit_message(hub, session, (mode, closed), false, Some(binding))
    }

    fn has_uncertain_input_retry(&self) -> bool {
        self.input_uncertain && self.retry.is_some()
    }

    fn uncertain_input_retry(&self) -> Option<Send> {
        if !self.has_uncertain_input_retry() || self.sent.is_some() {
            return None;
        }
        let saved = self.retry.as_ref()?;
        let attachments = self.attach.ready().ok()?;
        (self.field.text().trim_end() == saved.text
            && attachments == saved.attachments
            && !saved.is_shell())
        .then(|| saved.mode.clone())
    }

    pub fn retry_input(&mut self, hub: &Hub, session: &SessionKey, closed: bool) -> bool {
        let Some(mode) = self.uncertain_input_retry() else {
            return false;
        };
        self.submit_message(hub, session, (mode, closed), true, None)
    }

    pub fn forget_input_retry(&mut self) {
        if !self.has_uncertain_input_retry() {
            return;
        }
        if self.forget_input_confirm {
            self.retry = None;
            self.input_uncertain = false;
            self.forget_input_confirm = false;
            self.say("Retry forgotten. The earlier attempt may still have been accepted.");
        } else {
            self.forget_input_confirm = true;
            self.say("The earlier attempt may still have been accepted. Confirm forgetting its retry before sending a new message.");
        }
    }

    fn submit_message(
        &mut self,
        hub: &Hub,
        session: &SessionKey,
        (mode, closed): (Send, bool),
        explicit_retry: bool,
        presented: Option<SubmitBinding>,
    ) -> bool {
        if self.has_uncertain_input_retry()
            && (self.uncertain_input_retry().as_ref() != Some(&mode)
                || (matches!(mode, Send::PlanQueue { .. }) && !explicit_retry))
        {
            self.say("This draft may already be sent. Restore it and choose Retry, or forget its retry before sending a new message.");
            return false;
        }
        if self.shell_confirm.take().is_some() {
            self.confirm = None;
        }
        let text = self.field.text().trim_end().to_owned();
        let chips = self.free_chips();
        if (text.trim().is_empty() && chips.is_empty()) || self.sent.is_some() {
            return false;
        }
        // an image that is not ready holds the message back, and says which
        // A direct composer action carries the presentation the reader
        // confirmed. A retry or automatic handoff cannot request takeover.
        let explicit_action = presented.is_some();
        let binding = self
            .retry
            .as_ref()
            .filter(|draft| draft.text == text)
            .map_or_else(
                || presented.unwrap_or_else(|| hub.submit_binding(session)),
                |draft| draft.binding.clone(),
            );
        let attachments = match self.attach.ready_of(&chips, &binding) {
            Ok(attachments) => attachments,
            Err(why) => {
                self.notice = Some(why);
                return false;
            }
        };
        if closed {
            self.error = Some(failure_text(&RequestError::new("session is closed")));
            return false;
        }
        if (self.other.is_some() || self.confirm.is_some()) && self.confirm.as_ref() != Some(&mode)
        {
            self.confirm = Some(mode);
            return false;
        }
        let take_control = explicit_action
            && self.confirm.as_ref() == Some(&mode)
            && !self.has_uncertain_input_retry();
        self.confirm = None;
        self.send(
            hub,
            session,
            (mode, text, attachments),
            binding,
            take_control,
        );
        true
    }

    fn send(
        &mut self,
        hub: &Hub,
        session: &SessionKey,
        (mode, text, attachments): (Send, String, Vec<Attachment>),
        binding: SubmitBinding,
        take_control: bool,
    ) {
        self.forget_input_confirm = false;
        let recovering = self.has_uncertain_input_retry()
            && self.uncertain_input_retry().as_ref() == Some(&mode);
        let draft = match self.retry.take() {
            Some(draft)
                if draft.text == text && draft.attachments == attachments && draft.mode == mode =>
            {
                draft
            }
            _ => Draft {
                input: ev_client::new_input_id(),
                binding,
                text,
                attachments,
                mode,
            },
        };
        let shell = draft.is_shell();
        let chips = self.free_chips();
        if shell && self.other.is_none() && self.refused_by.is_some() {
            self.loose
                .push(hub.request_submit(session, Command::Claim, draft.binding.clone()));
        } else if shell {
            self.claim_if_needed_bound(hub, session, &draft.binding);
        }
        // a pick goes first, and the message only when it is accepted
        let configure = (!shell && !recovering)
            .then(|| {
                picker::change(
                    &self.staged,
                    self.current_provider(),
                    &self.now.0,
                    &self.now.1,
                )
            })
            .flatten();
        let (request, step) = match (take_control, configure) {
            // A separately requested settings change needs control first.
            (true, Some(change)) => (
                hub.request_submit(session, Command::Claim, draft.binding.clone()),
                SendStep::Claim(Box::new(change)),
            ),
            (true, None) => (draft.submit(hub, session, true), SendStep::Submit),
            (false, change) => draft.configure_or_submit(hub, session, change),
        };
        self.error = None;
        self.notice = None;
        self.sent = Some(Sent {
            request,
            draft,
            chips,
            draft_revision: self.field.revision(),
            step,
            recovering,
            detached: false,
            staged: self.staged.clone(),
        });
    }

    /// Takes the session's own model and effort from its snapshot.
    pub fn set_settings(&mut self, provider: &str, model: &str, effort: &str) {
        let provider = if provider.is_empty() {
            "codex"
        } else {
            provider
        };
        if self.provider != provider || self.now.0 != model || self.now.1 != effort {
            provider.clone_into(&mut self.provider);
            self.now = (model.to_owned(), effort.to_owned());
            self.slash.dirty = true;
        }
    }

    fn current_provider(&self) -> &str {
        if self.provider.is_empty() {
            "codex"
        } else {
            &self.provider
        }
    }

    /// The model and the effort the next message uses: what the reader
    /// staged, else the session's own.
    pub fn picked(&self) -> (String, String, String) {
        let or = |staged: &str, now: &str| if staged.is_empty() { now } else { staged }.to_owned();
        let model = or(&self.staged.model, &self.now.0);
        let provider = if self.staged.provider.is_empty() {
            self.current_provider().to_owned()
        } else {
            self.staged.provider.clone()
        };
        (provider, model, or(&self.staged.effort, &self.now.1))
    }

    pub(crate) fn set_voice_choices(&mut self, choices: slash::VoiceChoices, owner: &Arc<str>) {
        if self.voice_choices != choices || self.voice_owner != *owner {
            self.voice_choices = choices;
            self.voice_owner = Arc::clone(owner);
            self.slash.dirty = true;
        }
    }

    /// Makes the chips for the box's text, when the text or the lists
    /// changed since they were made.
    fn refresh_slash(&mut self) {
        let models = self.models.as_ref().map_or(0, |m| Arc::as_ptr(m) as usize);
        let seen = (self.field.revision(), models);
        if self.slash.seen == Some(seen) && !self.slash.dirty {
            return;
        }
        let typed = self
            .slash
            .seen
            .is_none_or(|(revision, ..)| revision != seen.0);
        self.slash.seen = Some(seen);
        self.slash.dirty = false;
        if !self.field.text().starts_with('/') {
            self.slash.items = None;
            self.slash.at = 0;
            return;
        }
        let (provider, model, effort) = self.picked();
        let lists = self.models.as_deref();
        let choices = Choices {
            catalog: lists,
            provider: &provider,
            efforts: lists.map_or(&[][..], |m| m.efforts_for(&provider, &model)),
            model: &model,
            effort: &effort,
            voice: self.voice_choices,
            voice_owner: &self.voice_owner,
        };
        let items = slash::suggest(self.field.text(), &choices);
        let shown = items.as_deref().unwrap_or_default();
        let shown = &shown[..shown.len().min(slash::MAX_CHIPS)];
        if typed {
            self.slash.at = 0;
        } else if let Some(old) = self
            .slash
            .items
            .as_ref()
            .and_then(|items| items.get(self.slash.at))
            && let Some(at) = shown.iter().position(|item| item.pick == old.pick)
        {
            self.slash.at = at;
        }
        self.slash.at = self.slash.at.min(shown.len().saturating_sub(1));
        self.slash.items = items;
    }

    /// Highlights chip `at` (a showcase pose).
    pub fn highlight_slash(&mut self, at: usize) {
        self.slash.at = at;
    }

    /// Moves the highlight by `delta`, wrapping around the row.
    fn move_slash(&mut self, delta: isize) {
        let count = self
            .slash
            .items
            .as_ref()
            .map_or(0, |items| items.len().min(slash::MAX_CHIPS));
        for _ in 0..delta.unsigned_abs() {
            if count > 0 {
                let back = if delta < 0 { count - 1 } else { 1 };
                self.slash.at = (self.slash.at + back) % count;
            }
        }
    }

    /// Takes chip `at`: shows a command's choices in the box, or returns
    /// the command and its choice for the window to run. With no chips
    /// it says no command matches.
    pub fn pick_slash(&mut self, at: usize, clear: &str) -> Option<(Slashed, Option<String>)> {
        self.slash.items.as_ref()?;
        if self.sent.is_some() || self.slash_sent.is_some() {
            return None;
        }
        let pick = self
            .slash
            .items
            .as_ref()
            .and_then(|items| items.get(at))
            .filter(|_| at < slash::MAX_CHIPS)
            .map(|s| s.pick.clone());
        let Some(pick) = pick else {
            self.notice = Some(format!("No command matches; {clear}"));
            return None;
        };
        match pick {
            // the chips of `/plan` and `/goal` do what typing them does
            Pick::Run(Slashed::Plan) => {
                self.clear_box();
                self.set_aim(Some(Aim::Plan));
                Some((Slashed::Plan, None))
            }
            Pick::Run(Slashed::Goal) => {
                self.clear_box();
                self.set_aim(Some(Aim::Goal));
                None
            }
            Pick::Choose(command) => {
                self.set_box(&format!("{} ", command.name()));
                None
            }
            Pick::Run(Slashed::Help) => {
                self.set_box("/");
                None
            }
            Pick::Run(command @ (Slashed::Rename | Slashed::Draw)) => {
                self.clear_box();
                Some((command, None))
            }
            Pick::Run(command) => Some((command, None)),
            Pick::With(Slashed::Model, model) => {
                let (provider, ..) = self.picked();
                self.clear_box();
                self.apply_pick(picker::Out {
                    model: Some((provider, model)),
                    ..picker::Out::default()
                });
                None
            }
            Pick::With(Slashed::Effort, effort) => {
                self.clear_box();
                self.apply_pick(picker::Out {
                    effort: Some(effort),
                    ..picker::Out::default()
                });
                None
            }
            Pick::With(Slashed::Rename, title) => {
                self.clear_box();
                Some((Slashed::Rename, Some(title)))
            }
            Pick::With(command, value) => Some((command, Some(value))),
            Pick::Model { provider, model } => {
                self.clear_box();
                self.apply_pick(picker::Out {
                    model: Some((provider, model)),
                    ..picker::Out::default()
                });
                None
            }
        }
    }

    /// Whether the command has taken control already, or asks first: the
    /// first Enter arms it, the next one runs it.
    pub fn armed_for(&mut self, command: Slashed, value: Option<&str>) -> bool {
        if self
            .armed
            .as_ref()
            .is_some_and(|(armed, saved)| *armed == command && saved.as_deref() == value)
        {
            self.armed = None;
            true
        } else {
            self.armed = Some((command, value.map(str::to_owned)));
            false
        }
    }

    pub(crate) fn clear_stop_confirmation(&mut self) {
        if self
            .armed
            .as_ref()
            .is_some_and(|(command, _)| *command == Slashed::Stop)
        {
            self.armed = None;
        }
    }

    pub(crate) fn clear_goal_confirmation(&mut self) {
        if self
            .armed
            .as_ref()
            .is_some_and(|(command, _)| *command == Slashed::Goal)
        {
            self.armed = None;
        }
    }

    pub(crate) fn clear_presented_confirmation(&mut self) {
        self.clear_stop_confirmation();
        self.clear_goal_confirmation();
        self.confirm = None;
        self.shell_confirm = None;
    }

    pub(crate) fn clear_turn_confirmation(&mut self) {
        self.clear_stop_confirmation();
        if matches!(self.confirm, Some(Send::Steer(_))) {
            self.confirm = None;
        }
    }

    pub(crate) fn clear_shell_confirmation(&mut self) {
        if self.shell_confirm.take().is_some() {
            self.confirm = None;
        }
    }

    /// Records a command's request: its text stays in the box until the
    /// server accepts it.
    pub fn slash_request(&mut self, request: RequestId, what: &'static str) {
        self.error = None;
        self.slash_sent = Some(SlashSent {
            request,
            text: self.field.text().trim_end().to_owned(),
            what,
            aim: None,
            planning: None,
            held: None,
        });
    }

    /// Records the request that carries out the box's mode. Plan mode
    /// took its command out of the box already: the words after it are
    /// the reader's next message and stay. A goal's objective is the
    /// box's text, which goes once the server accepts it.
    pub fn aim_request(&mut self, request: RequestId, what: &'static str, aim: Aim) {
        self.slash_request(request, what);
        if let Some(sent) = &mut self.slash_sent {
            if aim == Aim::Plan {
                sent.text.clear();
            }
            sent.aim = Some(aim);
        }
    }

    /// Follows the goal Start asked for: its objective is not in the box,
    /// and goes there if the server refuses it.
    pub fn goal_request(&mut self, request: RequestId, objective: &str) {
        self.aim_request(request, "change the goal", Aim::Goal);
        if let Some(sent) = &mut self.slash_sent {
            sent.text.clear();
            sent.held = Some(format!("/goal {objective}"));
        }
    }

    /// Keeps the exact selection that the staged draft is waiting for.
    pub fn planning_request(&mut self, request: RequestId, enabled: bool) {
        self.aim_request(request, "change Plan mode", Aim::Plan);
        if let Some(sent) = &mut self.slash_sent {
            sent.planning = Some(enabled);
        }
    }

    /// Applies what the reader picked: staged, nothing is sent.
    pub fn apply_pick(&mut self, pick: picker::Out) {
        let changed = pick.model.is_some() || pick.effort.is_some();
        if let Some((provider, model)) = pick.model
            && let Some(models) = self.models.clone()
        {
            self.staged
                .pick_model(&models, &provider, &model, &self.now.1);
            self.slash.dirty = true;
        }
        if let Some(effort) = pick.effort {
            self.staged.effort = effort;
            self.slash.dirty = true;
        }
        if changed {
            self.focus = true;
            let (provider, model, effort) = self.picked();
            self.say(format!(
                "Next message uses {provider} / {model} / {effort}."
            ));
        }
    }

    /// Advance one confirmed step at a time, keeping the frozen draft
    /// and input ID even if a later attempt fails during setup.
    fn observe_send(&mut self, hub: &Hub, requests: &Requests, session: &SessionKey) {
        let Some(pending) = &self.sent else { return };
        let fate = requests.fate(session, pending.request);
        if fate == Fate::Waiting {
            return;
        }
        let Some(mut sent) = self.sent.take() else {
            return;
        };
        if fate != Fate::Unknown {
            hub.acknowledge(session, sent.request);
        }
        if fate == Fate::Accepted {
            let configure = match sent.step {
                SendStep::Claim(change) => Some(*change),
                SendStep::Configure => None,
                SendStep::Submit => {
                    self.accept_send(&sent);
                    return;
                }
            };
            (sent.request, sent.step) = sent.draft.configure_or_submit(hub, session, configure);
            self.sent = Some(sent);
            return;
        }

        if let Fate::Failed(RequestError::NotController { controller }) = fate {
            if sent.draft.is_shell() {
                self.refused_by = Some(if controller.is_empty() {
                    "?".into()
                } else {
                    controller.to_string()
                });
                let same = self.shell_draft() && self.field.revision() == sent.draft_revision;
                self.confirm = same.then(|| sent.draft.mode.clone());
                self.shell_confirm = same.then_some(sent.draft_revision);
            } else if !self.shell_draft() {
                self.confirm = Some(match &sent.draft.mode {
                    Send::PlanQueue { .. } => Send::Queue,
                    mode => mode.clone(),
                });
                if !controller.is_empty() {
                    self.refused_by = Some(controller.to_string());
                }
            }
        }
        let input_unknown = !sent.draft.is_shell()
            && matches!(sent.step, SendStep::Submit)
            && (fate == Fate::Unknown
                || matches!(fate, Fate::Failed(error) if error.is_uncertain()));
        self.input_uncertain |= input_unknown;
        self.error = Some(if self.input_uncertain && !sent.draft.is_shell() {
            UNKNOWN.to_owned()
        } else {
            send_failure(&sent, fate)
        });
        if sent.detached {
            self.held_revision += 1;
            self.announce = Some(Opening(None));
        }
        // a refused message takes those behind it back with it: none of
        // them may go without it
        let returned = sent.detached && !input_unknown && !self.held.is_empty();
        if returned {
            self.return_held();
        }
        if !sent.draft.is_shell() {
            let merged = if returned {
                join(&sent.draft.text, self.field.text())
            } else {
                stack(&sent.draft.text, self.field.text())
            };
            if merged != self.field.text() {
                self.field.set_text(&merged);
            }
        }
        self.retry = (!returned
            && (self.input_uncertain
                || !matches!(&sent.draft.mode, Send::PlanQueue { .. })
                || !matches!(sent.step, SendStep::Submit)))
        .then_some(sent.draft);
    }

    /// Only the accepted text and chips leave. The user may have typed
    /// more or changed model while the request was in flight.
    fn accept_send(&mut self, sent: &Sent) {
        let draft = self.field.text();
        if sent.detached {
            // the box never held it
            self.held_revision += 1;
        } else if sent.draft.is_shell() {
            if self.field.revision() == sent.draft_revision && draft == sent.draft.text {
                self.field.set_text("");
            }
            self.refused_by = None;
        } else if !self.shell_draft() {
            let left = remainder(draft, &sent.draft.text);
            if left != draft {
                self.field.set_text(&left);
            }
        }
        self.attach.remove_sent(&sent.chips);
        self.error = None;
        self.retry = None;
        self.input_uncertain = false;
        if !sent.draft.is_shell() && !sent.recovering && self.staged == sent.staged {
            self.staged = Staged::default();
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
    /// (a decision or an answer), when another client has it.
    pub fn claim_if_needed(&mut self, hub: &Hub, session: &SessionKey) {
        if self.other.is_some() {
            let binding = hub.submit_binding(session);
            self.claim_if_needed_bound(hub, session, &binding);
        }
    }

    pub(crate) fn claim_if_needed_bound(
        &mut self,
        hub: &Hub,
        session: &SessionKey,
        binding: &SubmitBinding,
    ) {
        if self.other.is_some() {
            let id = hub.request_submit(session, Command::Claim, binding.clone());
            self.loose.push(id);
        }
    }

    /// Whether a stop is on its way: the status reads "Stopping".
    pub fn is_stopping(&self) -> bool {
        self.stopping.is_some()
    }

    /// Whether the decision of an approval is on its way.
    pub fn is_deciding(&self) -> bool {
        self.deciding.is_some()
    }

    pub(crate) fn request_stop(
        &self,
        hub: &Hub,
        session: &SessionKey,
        turn: &str,
        binding: SubmitBinding,
    ) -> RequestId {
        hub.request_submit(
            session,
            Command::Interrupt {
                turn: turn.into(),
                take_control: self.other_controller().is_some(),
            },
            binding,
        )
    }

    /// Records the stop that was sent: the status reads "Stopping" until
    /// it finishes. Only `stopping` follows it, so one branch owns its
    /// outcome: a refusal is told, and the id is acknowledged once.
    pub fn stop_sent(&mut self, id: RequestId) {
        self.loose.extend(self.stopping.replace(id));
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
        self.loose.retain(|id| match requests.fate(session, *id) {
            Fate::Accepted | Fate::Failed(_) => {
                hub.acknowledge(session, *id);
                false
            }
            // not published yet or pending: it will come. Dropped
            // for the bound: it is gone, nothing to acknowledge
            Fate::Waiting => true,
            Fate::Unknown => false,
        });
        self.observe_discards(hub, requests, session);
        self.observe_stop(hub, requests, session);
        self.observe_slash(hub, requests, session);
        self.observe_send(hub, requests, session);
        if let Some(request) = self.form.sent {
            match requests.fate(session, request) {
                // the picks and the words stay: the reader sends again
                Fate::Failed(error) => {
                    self.error = None;
                    self.form.error = Some(match classify(error) {
                        Failure::Control => {
                            "Another client took control first; your answer was not sent".to_owned()
                        }
                        Failure::Closed => CLOSED.to_owned(),
                        Failure::Other => format!("Could not send your answer: {error}"),
                    });
                    self.form.sent = None;
                    hub.acknowledge(session, request);
                }
                Fate::Accepted => {
                    self.form = answer::Form::default();
                    hub.acknowledge(session, request);
                }
                Fate::Unknown => {
                    self.error = None;
                    self.form.error = Some(
                        "The result of sending your answer is unknown. Answer again.".to_owned(),
                    );
                    self.form.sent = None;
                }
                Fate::Waiting => {}
            }
        }
    }

    /// Follows the command the box sent (a stop, a goal): its text leaves
    /// the box only when the server accepts it, and a failure keeps it.
    pub fn planning_request_waiting(&self) -> bool {
        self.slash_sent
            .as_ref()
            .is_some_and(|sent| sent.aim == Some(Aim::Plan))
    }

    pub fn stage_planning_send(&mut self) {
        self.planning_send = Some(self.draft_revision());
        self.say("Will queue this draft after Plan mode is confirmed");
    }

    pub fn resume_planning_send(
        &mut self,
        hub: &Hub,
        session: &SessionKey,
        snap: &ev_live::SessionSnap,
    ) -> bool {
        if self.planning_request_waiting() || snap.status != ev_live::Status::Live {
            return false;
        }
        let Some(revision) = self.planning_send.take() else {
            return false;
        };
        let Some((receipt, expected_planning)) = &self.planning_receipt else {
            return false;
        };
        let Some(lineage) = receipt
            .lineage
            .clone()
            .filter(|id| snap.lineage.as_deref() == Some(id.as_str()))
        else {
            return false;
        };
        let mode = Send::PlanQueue {
            lineage,
            expected_planning: *expected_planning,
        };
        revision == self.draft_revision()
            && !self.planning_unconfirmed
            && snap.status == ev_live::Status::Live
            && snap.approval.is_none()
            && snap.question.is_none()
            && self.replying.is_none()
            && self.other_controller().is_none()
            && slash::fork_prompt(self.field.text()).is_none()
            && self.submit_message(hub, session, (mode, snap.closed), false, None)
    }

    pub fn planning_send_blocked(&self) -> bool {
        self.planning_request_waiting() || self.planning_unconfirmed
    }

    pub fn reconcile_planning(&mut self, snap: &ev_live::SessionSnap) {
        let selected = snap.facts.planning_pending.unwrap_or_else(|| {
            snap.facts
                .planning
                .as_ref()
                .is_some_and(|plan| plan.enabled)
        });
        if self
            .planning_receipt
            .as_ref()
            .is_some_and(|(receipt, expected)| {
                snap.lineage.is_some()
                    && snap.lineage.as_deref() == receipt.lineage.as_deref()
                    && snap.seq >= receipt.seq
                    && selected != *expected
            })
        {
            self.planning_receipt = None;
            self.planning_send = None;
            if self.aim == Some(Aim::Plan) {
                self.aim = None;
            }
            self.say("Plan selection changed; draft kept. Choose the mode again.");
        }
    }

    pub fn planning_queues(&mut self, snap: &ev_live::SessionSnap) -> bool {
        self.reconcile_planning(snap);
        if self.planning_receipt.as_ref().is_some_and(|(receipt, _)| {
            snap.lineage.is_some() && receipt.lineage.as_deref() != snap.lineage.as_deref()
        }) {
            self.planning_receipt = None;
            self.planning_unconfirmed = true;
            self.say("Plan selection belongs to another journal. Reselect the mode or explicitly queue the draft.");
        }
        if self.planning_receipt.as_ref().is_some_and(|(receipt, _)| {
            snap.lineage.is_some()
                && snap.lineage.as_deref() == receipt.lineage.as_deref()
                && snap.seq >= receipt.seq
        }) {
            self.planning_receipt = None;
        }
        self.planning_receipt.is_some() || snap.facts.planning_pending.is_some()
    }

    /// Freeze the observed selection and journal for an ordinary queued message.
    pub(crate) fn queue_mode(&self, snap: &ev_live::SessionSnap) -> Option<Send> {
        let (lineage, selected) = self.queue_target(snap)?;
        Some(Send::GuardedQueue {
            lineage: lineage.to_owned(),
            expected_planning: selected,
        })
    }

    pub(crate) fn queue_target<'a>(
        &self,
        snap: &'a ev_live::SessionSnap,
    ) -> Option<(&'a str, bool)> {
        let lineage = snap
            .lineage
            .as_deref()
            .filter(|lineage| !lineage.is_empty() && snap.status == ev_live::Status::Live)?;
        let selected = self
            .planning_receipt
            .as_ref()
            .filter(|(receipt, _)| receipt.lineage.as_deref() == Some(lineage))
            .map_or_else(
                || {
                    snap.facts.planning_pending.unwrap_or_else(|| {
                        snap.facts
                            .planning
                            .as_ref()
                            .is_some_and(|plan| plan.enabled)
                    })
                },
                |(_, expected)| *expected,
            );
        Some((lineage, selected))
    }

    fn observe_slash(&mut self, hub: &Hub, requests: &Requests, session: &SessionKey) {
        let Some(asked) = self.slash_sent.as_ref().map(|s| s.request) else {
            return;
        };
        let fate = requests.fate(session, asked);
        if self.planning_request_waiting() && !matches!(fate, Fate::Waiting | Fate::Accepted) {
            self.planning_send = None;
        }
        // Plan mode that was not had shows no more once its ask failed
        if !matches!(fate, Fate::Waiting | Fate::Accepted)
            && self
                .slash_sent
                .as_ref()
                .is_some_and(|s| s.aim == Some(Aim::Plan))
            && self.aim == Some(Aim::Plan)
        {
            self.aim = None;
        }
        // taken, not copied, and only when its fate is in
        match fate {
            Fate::Waiting => {}
            Fate::Accepted => {
                let Some(sent) = self.slash_sent.take() else {
                    return;
                };
                if let Some(enabled) = sent.planning
                    && let Some(ev_live::Outcome::PlanningSaved(receipt)) =
                        requests.outcome(session, asked)
                {
                    self.planning_unconfirmed = false;
                    self.planning_receipt = Some((std::sync::Arc::clone(receipt), enabled));
                }
                let left = remainder(self.field.text(), &sent.text);
                if left != self.field.text() {
                    self.field.set_text(&left);
                }
                if sent.aim == Some(Aim::Goal) && self.aim == sent.aim {
                    self.aim = None;
                }
                hub.acknowledge(session, sent.request);
            }
            // the request left and the server may have acted: not a refusal
            Fate::Failed(error) if error.is_uncertain() => {
                let Some(sent) = self.slash_sent.take() else {
                    return;
                };
                self.planning_unconfirmed |= sent.aim == Some(Aim::Plan);
                self.return_objective(sent.held.as_deref());
                self.error = Some(format!(
                    "Could not confirm the request to {}: {error}. It may have been \
                     applied; your text is still in the box. Check the session before \
                     sending it again.",
                    sent.what
                ));
                hub.acknowledge(session, sent.request);
            }
            Fate::Failed(error) => {
                let Some(sent) = self.slash_sent.take() else {
                    return;
                };
                self.return_objective(sent.held.as_deref());
                self.error = Some(match classify(error) {
                    Failure::Control => {
                        format!("Could not {}: another client took control first", sent.what)
                    }
                    Failure::Closed => CLOSED.to_owned(),
                    Failure::Other => format!("Could not {}: {error}", sent.what),
                });
                hub.acknowledge(session, sent.request);
            }
            // dropped unread: whether the server took it is not known
            Fate::Unknown => {
                let Some(sent) = self.slash_sent.take() else {
                    return;
                };
                self.planning_unconfirmed |= sent.aim == Some(Aim::Plan);
                self.return_objective(sent.held.as_deref());
                self.error = Some(format!(
                    "The result of trying to {} is unknown. Your text is still in the box.",
                    sent.what
                ));
            }
        }
    }

    fn return_objective(&mut self, held: Option<&str>) {
        if let Some(held) = held {
            let text = join(held, self.field.text());
            self.field.set_text(&text);
            self.announce = Some(Opening(None));
        }
    }

    /// Follows the stop that was sent: the status reads "Stopping" until
    /// its outcome is read or was dropped.
    fn observe_stop(&mut self, hub: &Hub, requests: &Requests, session: &SessionKey) {
        let Some(id) = self.stopping else {
            return;
        };
        // an id the hub has not published yet is still on its way:
        // "stopping" holds until the outcome is read or was dropped
        match requests.fate(session, id) {
            Fate::Waiting => {}
            Fate::Accepted => {
                self.stopping = None;
                hub.acknowledge(session, id);
            }
            // the request left and the server may have acted
            Fate::Failed(error) if error.is_uncertain() => {
                self.error = Some(format!(
                    "The request to stop the turn may have been applied: {error}. \
                     Stop again if it still runs."
                ));
                self.stopping = None;
                hub.acknowledge(session, id);
            }
            Fate::Failed(error) => {
                // the old viewer's words: "Could not stop the turn"
                self.error = Some(match classify(error) {
                    Failure::Control => "Could not stop the turn: another client took \
                                         control first"
                        .to_owned(),
                    Failure::Closed => CLOSED.to_owned(),
                    Failure::Other => format!("Could not stop the turn: {error}"),
                });
                self.stopping = None;
                hub.acknowledge(session, id);
            }
            // dropped unread: the turn may or may not be stopping
            Fate::Unknown => {
                self.error = Some(
                    "The result of stopping the turn is unknown. Stop again if it still runs."
                        .to_owned(),
                );
                self.stopping = None;
            }
        }
    }

    /// Follows the discards that wait: a failure says so, and a removal
    /// that finished is no longer being removed.
    fn observe_discards(&mut self, hub: &Hub, requests: &Requests, session: &SessionKey) {
        let mut waiting = std::mem::take(&mut self.discards);
        waiting.retain(|(id, input)| match requests.fate(session, *id) {
            Fate::Waiting => true,
            Fate::Accepted => {
                self.discarding.remove(input);
                hub.acknowledge(session, *id);
                false
            }
            Fate::Failed(error) => {
                self.error = Some(format!("Could not remove pending input: {error}"));
                self.discarding.remove(input);
                hub.acknowledge(session, *id);
                false
            }
            // not published yet: it will be. Dropped for the bound: the
            // result is unknown, so nothing is claimed, but the guard
            // goes and the control works again
            Fate::Unknown => {
                self.discarding.remove(input);
                false
            }
        });
        self.discards = waiting;
    }

    /// Whether the hub's next word changes what this composer shows.
    pub fn awaits(&self) -> bool {
        self.sending()
            || self
                .deciding
                .as_ref()
                .is_some_and(|d| d.request().is_some())
            || self.slash_sent.is_some()
    }

    pub(crate) fn refuse_stale_decline(&mut self) {
        self.error = Some("Wait for the displayed question to catch up; nothing was sent.".into());
    }

    pub(crate) fn decline_question(
        &mut self,
        hub: &Hub,
        session: &SessionKey,
        question: &str,
        turn: &str,
        binding: ev_live::SubmitBinding,
    ) {
        if self.form.sent.is_some() {
            return;
        }
        self.form.sent = Some(hub.request_submit(
            session,
            Command::DeclineQuestion {
                question: question.into(),
                turn: turn.into(),
            },
            binding,
        ));
        self.answered = Some(question.into());
        self.error = None;
        self.notice = None;
    }

    /// Sends the answer: one reply per query, the last step's. Takes
    /// control first when another client has it.
    pub fn send_answer(
        &mut self,
        hub: &Hub,
        session: &SessionKey,
        question: &Question,
        answers: Vec<Reply>,
    ) {
        self.claim_if_needed(hub, session);
        let id = hub.request(
            session,
            Command::Answer {
                question: question.id.clone(),
                answers,
            },
        );
        self.form.sent = Some(id);
        self.form.error = None;
        self.answered = Some(question.id.clone());
        self.error = None;
    }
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
    pub steer: Option<std::sync::Arc<str>>,
    /// Retry a staged queue with its original identity and guard.
    pub retry_input: bool,
    /// Forget an unresolved staged queue after a warning.
    pub forget_input: bool,
    /// Fork text and its field revision at the activation event.
    pub fork: Option<(String, u64)>,
    /// Explicit shell activation, with the draft revision and whether the queue key was used.
    pub shell: Option<(u64, bool)>,
    /// What the reader did in the question panel.
    pub answer: answer::Out,
    /// The remove button of a pending input was clicked.
    pub discard: Option<String>,
    /// Escape was pressed in the field.
    pub escape: bool,
    /// "Resume answering" was clicked.
    pub resume: bool,
    /// Edit Message in Editor was pressed.
    pub edit: bool,
    /// A slash command the reader took, and its choice: the window runs
    /// it.
    pub command: Option<(Slashed, Option<String>)>,
    /// The box changed its own text or highlight: another frame shows it.
    pub redraw: bool,
    /// Images pasted into the box in input order.
    pub pasted: Vec<ev_host::ClipboardImage>,
    /// What the reader did to the Plan line.
    pub plan: Option<crate::chrome::plan::Act>,
    /// `/plan` or `/goal` turned the box into its mode in this frame.
    pub aim: Option<Aim>,
    /// Backspace in the empty box of a session in Plan mode.
    pub leave_plan: bool,
    /// What the reader did to the voice room.
    pub voice: Option<VoiceAction>,
    /// an explicit history view offered a link back to the assistant.
    pub go_on: bool,
    /// What the reader did to the chips.
    pub chips: crate::chrome::chips::Out,
}

/// How far the voice button sits inside the box's bottom and trailing
/// edges: centered on a box of one line.
const VOICE_INSET: f32 = 9.0;

/// What a closed session says where the composer was.
pub const CLOSED: &str = "This session is closed";

pub(crate) const GOAL_ATTACHMENTS: &str =
    "Goals cannot include photos. Remove the photos to set a goal, or send them in a message.";

/// A question that comes this soon after a key is not read yet: the next
/// keys are the rest of a sentence, not letters and a Space that answer it.
const TYPING: std::time::Duration = std::time::Duration::from_secs(2);

/// Gives the question on screen its answer form, and keeps the words of a
/// card's reply that left the screen unsent. A question that interrupts a
/// sentence does not take the keyboard.
fn pair_form(ui: &Ui, composer: &mut Composer, question: Option<&Question>, editing: bool) {
    let now = ui.frame_time().now;
    // the keys of another pane say nothing about this one, and a question
    // that comes behind it takes no key
    let commands = ui.focus_requests_allowed();
    if commands && ui.events().any(|event| typed(&event.event).is_some()) {
        composer.typed_at = Some(now);
    }
    let opened = |q| (composer.replying.as_deref()).is_some_and(|card| std::ptr::eq(card, q));
    let interrupts = commands
        && question.is_some_and(|q| q.id != composer.form.question_id() && !opened(q))
        && composer.typed_at.is_some_and(|at| now.since(at) < TYPING);
    if question.is_none_or(|q| q.id != composer.form.question_id())
        && let Some(slot @ None) = composer.reply_drafts.get_mut(composer.form.question_id())
    {
        *slot = Some(std::mem::take(&mut composer.form));
    }
    if let Some(question) = question
        && composer
            .replying
            .as_deref()
            .is_some_and(|card| std::ptr::eq(card, question))
        && let Some(draft) = composer
            .reply_drafts
            .get_mut(&question.id)
            .and_then(Option::take)
    {
        composer.form = draft;
    }
    if let Some(question) = question
        && question.id != composer.form.question_id()
    {
        composer.loose.extend(composer.form.sent.take());
        if let Some(kept) = (composer.kept_answer).take_if(|kept| kept.question_id() == question.id)
        {
            composer.form = kept;
            composer.form.refocus();
        }
    }
    composer.form.track(question);
    if interrupts && editing {
        composer.form.leave_keyboard();
    } else if interrupts && !composer.field.text().trim().is_empty() {
        composer.form.message_mode = true;
    }
}

/// a directly opened historical record links back to its assistant.
fn closed_line(ui: &mut Ui, styles: &Styles, outer: &Style, goes_on: bool) -> bool {
    let mut go_on = false;
    // a closed session accepts no input: the line takes the box's
    // place, as in the old viewer (the draft stays with the tab)
    let faint = ui.theme().caption.with_paint(Paint::indexed(slots::FAINT));
    // left in the reading column, 12 above and below, on the feed's
    // ground: no bar
    let column = Style::column()
        .size(Sizing::grow_between(0.0, COLUMN), Sizing::FIT)
        .padding(Edges::xy(bleed::READING, metrics::TOP));
    ui.container(Id::new("composer"), outer, |ui| {
        ui.container(Id::new("closed-column"), &column, |ui| {
            if goes_on {
                let look = Button::new(Kind::Ghost, "Open assistant");
                go_on = controls::button(ui, styles, None, Id::new("go-on"), look);
            } else {
                ui.label(Id::new("closed"), CLOSED, &faint, false);
            }
        });
    });
    go_on
}

/// Shows the question that waits, in the box's place.
fn question_panel(
    ui: &mut Ui,
    styles: &Styles,
    composer: &mut Composer,
    question: &Question,
    outer: &Style,
    (width, height): (f32, f32),
    allow_message_mode: bool,
) -> answer::Out {
    let mut answer = answer::Out::default();
    ui.container(Id::new("composer"), outer, |ui| {
        // the keyboard goes to the panel's options, not the message box
        if composer.focus && ui.focus_requests_allowed() {
            composer.focus = false;
            composer.form.refocus();
        }
        ui.container(Id::new("column"), &answer::column(), |ui| {
            let panel = answer::View {
                question,
                // images are a saved message too
                message_saved: !composer.field.text().trim().is_empty()
                    || !composer.attach.is_empty(),
                error: composer.error.as_deref(),
                controller: composer.other.as_deref(),
                height,
                width,
                allow_message_mode,
            };
            answer = answer::show(ui, styles, &mut composer.form, &panel);
        });
    });
    answer
}

/// Notices are on the box's text edge, 4 above it.
const NOTICE: Edges = Edges {
    left: bleed::READING,
    top: 0.0,
    right: bleed::READING,
    bottom: metrics::STACK_GAP,
};

/// Declares what the box says about itself and what waits in it: the
/// notices, the uncertain sends, the queued inputs and the images.
#[allow(clippy::too_many_lines)] // one notice after another
fn feedback(
    ui: &mut Ui,
    styles: &Styles,
    composer: &mut Composer,
    view: &View,
    mode: Mode,
    marks: &mut Vec<Mark>,
    out: &mut Outcome,
) {
    let caption = ui.theme().caption;
    let failed = caption.with_paint(Paint::indexed(slots::FAILED));
    // what waits on the reader (a takeover to confirm) is the accent;
    // what only informs is the second ink
    let waiting = caption.with_paint(Paint::indexed(role::ACCENT));
    let informs = styles.label;
    let line = Style::row().size(Sizing::GROW, Sizing::FIT).padding(NOTICE);
    // Queued inputs and long feedback may exceed the pane. This
    // region yields height to the field and keeps every action reachable.
    let auxiliary = Style::column().size(Sizing::GROW, Sizing::FIT);
    ui.scroll(Id::new("feedback"), &auxiliary, |ui| {
        if view.question.is_some() {
            let aside = Style::row()
                .size(Sizing::GROW, Sizing::FIT)
                .padding(Edges::xy(bleed::READING, 0.0));
            ui.container(Id::new("aside"), &aside, |ui| {
                let resume_ink = styles.small.with_paint(Paint::indexed(slots::QUESTION));
                let r = ui.clickable(
                    Id::new("resume"),
                    Role::Button,
                    "Question waiting \u{b7} Resume answering",
                    &Style::row().padding(Edges::xy(0.0, metrics::STACK_GAP)),
                    |ui, _| {
                        ui.label(
                            Id::new("l"),
                            "Question waiting \u{b7} Resume answering",
                            &resume_ink,
                            false,
                        );
                    },
                );
                out.resume = r.clicked();
            });
        }
        if let Some(plan) = &view.plan {
            out.plan = crate::chrome::plan::show(ui, plan, marks);
        }
        // the box's own mode is told by its color and placeholder
        if let Some((Some(text), slot)) = mode.look().filter(|_| composer.aim.is_none()) {
            ui.container(Id::new("mode-box"), &line.gap(space::S8), |ui| {
                ui.label(
                    Id::new("mode"),
                    text,
                    &styles.label.with_paint(Paint::indexed(slot)),
                    false,
                );
                if mode == Mode::Shell {
                    let machine = match view.machine {
                        Some("local") => "Local machine",
                        Some(machine) if !machine.is_empty() => machine,
                        _ => "Session machine",
                    };
                    ui.label(Id::new("shell-target"), machine, &informs, false);
                }
            });
        }
        if composer.confirm.is_none() && !composer.control_text.is_empty() {
            ui.container(Id::new("controller-box"), &line, |ui| {
                ui.label(
                    Id::new("controller"),
                    &composer.control_text,
                    &informs,
                    true,
                );
            });
        }
        if composer.stopping.is_some() {
            ui.container(Id::new("stopping-box"), &line, |ui| {
                ui.label(Id::new("stopping"), "Stopping…", &informs, false);
            });
        }
        if let Some(error) = composer.error() {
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
        if composer.draft_unavailable {
            ui.container(Id::new("draft-recovery-box"), &line, |ui| {
                ui.label(
                    Id::new("draft-recovery"),
                    "Saved draft could not be restored",
                    &failed,
                    true,
                );
            });
        }
        if let Some(text) = &composer.notice {
            ui.container(Id::new("notice-box"), &line, |ui| {
                ui.label(Id::new("notice"), text, &informs, true);
            });
        }
        if let Some(enabled) = view.planning_pending {
            ui.container(Id::new("planning-pending-box"), &line, |ui| {
                ui.label(
                    Id::new("planning-pending"),
                    if enabled {
                        "Plan mode starts next turn"
                    } else {
                        "Plan mode ends after this turn"
                    },
                    &informs,
                    true,
                );
            });
        }
        if composer.uncertain_input_retry().is_some()
            && button(
                ui,
                styles,
                Some(marks),
                Id::new("retry-plan-queue"),
                Button::new(
                    Kind::Ghost,
                    if composer
                        .uncertain_input_retry()
                        .is_some_and(|mode| matches!(mode, Send::Steer(_)))
                    {
                        "Retry steer"
                    } else {
                        "Retry queue"
                    },
                ),
            )
        {
            out.retry_input = true;
        }
        if composer.has_uncertain_input_retry()
            && button(
                ui,
                styles,
                Some(marks),
                Id::new("forget-plan-queue"),
                Button::new(
                    Kind::Ghost,
                    match (
                        composer.forget_input_confirm,
                        composer
                            .retry
                            .as_ref()
                            .is_some_and(|draft| matches!(&draft.mode, Send::Steer(_))),
                    ) {
                        (true, true) => "Confirm forget steer retry",
                        (false, true) => "Forget steer retry",
                        (true, false) => "Confirm forget queue retry",
                        (false, false) => "Forget queue retry",
                    },
                ),
            )
        {
            out.forget_input = true;
        }
        if (view.planning_pending.is_some()
            || composer.planning_request_waiting()
            || composer.planning_receipt.is_some())
            && let Some(turn) = view.open_turn
            && (!composer.field.text().trim().is_empty() || !composer.attach.is_empty())
            && !composer.shell_draft()
            && button(
                ui,
                styles,
                Some(marks),
                Id::new("steer-turn"),
                Button::new(Kind::Ghost, "Steer current turn"),
            )
        {
            out.steer = Some(turn.clone());
        }
        let own = composer.sent.as_ref().is_none_or(|sent| !sent.detached);
        if view.pending > 0 && composer.sending() && own {
            ui.container(Id::new("sending-box"), &line, |ui| {
                let text = if composer
                    .sent
                    .as_ref()
                    .is_some_and(|sent| sent.draft.is_shell())
                {
                    "Starting shell command…"
                } else {
                    "Sending…"
                };
                ui.label(Id::new("sending"), text, &informs, false);
            });
        }
        match pending::show(ui, composer, view.waiting, view.running, marks) {
            Some(pending::Removed::Recorded(id)) => out.discard = Some(id),
            Some(pending::Removed::Held(at)) => {
                composer.unhold(at);
                out.redraw = true;
            }
            None => {}
        }
        let locked = composer
            .sent
            .as_ref()
            .map_or(&[][..], |sent| &sent.chips[..]);
        out.chips = crate::chrome::chips::show(
            ui,
            &composer.attach,
            |id| !locked.contains(&id),
            &mut composer.thumbs,
            marks,
        );
    });
}

/// A compact field's application command and optional adjacent feed copy.
struct ComposerFieldHook<'a, F> {
    pick: Option<(usize, F)>,
    copy_feed: Option<&'a mut Vec<(usize, String)>>,
}

impl<F: FnOnce(&mut TextFieldState) -> bool> ev_ui::TextFieldHook for ComposerFieldHook<'_, F> {
    fn event(&mut self, at: usize, event: &Event, state: &mut TextFieldState) -> bool {
        if self.pick.as_ref().is_some_and(|(index, _)| *index == at)
            && matches!(event, Event::Key(_))
            && let Some((_, pick)) = self.pick.take()
        {
            return pick(state);
        }
        false
    }

    fn copy_when_empty(&mut self, order: usize) -> Option<String> {
        let candidates = self.copy_feed.as_mut()?;
        let index = candidates.iter().position(|(at, _)| *at == order)?;
        Some(candidates.swap_remove(index).1)
    }
}

/// Declares the composer and returns what the reader did.
// the panels of one frame, in order
#[allow(clippy::too_many_lines)]
pub(crate) fn show(
    ui: &mut Ui,
    styles: &Styles,
    composer: &mut Composer,
    view: &View,
    marks: &mut Vec<Mark>,
    draft_slot: Option<crate::draft_editor::Slot<'_>>,
    copy_feed: Option<&mut Vec<(usize, String)>>,
) -> Outcome {
    // an editor save can change the field outside the widget's edit handling
    if composer
        .shell_confirm
        .is_some_and(|revision| revision != composer.field.revision())
    {
        composer.shell_confirm = None;
        composer.confirm = None;
    }
    let editing = draft_slot.is_some() && composer.draft.is_some();
    pair_form(ui, composer, view.question, editing);
    let answer_focus = match (&composer.answered, view.question) {
        (Some(answered), None) => {
            let root = Id::within(
                Id::within(ui.scoped(Id::new("composer")), Id::new("column")),
                answer::panel_id(answered),
            );
            composer.answered = None;
            Some(ui.focused().is_none() || answer::owns_focus(ui, root))
        }
        // the next question's options take the keyboard themselves
        (Some(answered), Some(next)) if *answered != next.id => {
            composer.answered = None;
            None
        }
        _ => None,
    };
    composer.field_id = None;
    if (view.closed || view.question.is_some())
        && let Some(slot) = &draft_slot
        && let Some(draft) = &mut composer.draft
        && draft.suspend(ui, &mut composer.field, slot.frame) == crate::document::Step::Close
    {
        composer.draft = None;
        composer.focus();
        ui.request_frame();
    }
    let expanded = draft_slot.is_some() && composer.draft.is_some();
    let mut field_style = conversation_field(ui);
    if view.voice.is_some() {
        field_style.padding.right =
            VOICE_INSET + crate::voice_ops::ComposerVoice::WIDTH + space::S4;
    }
    // the session's own Plan mode takes over from the one asked for
    if composer.aim == Some(Aim::Plan) && view.mode == Mode::Plan {
        composer.aim = None;
    }
    let mode = view.mode.typed(composer.field.text(), composer.aim);
    if mode == Mode::Shell {
        field_style.text.font = styles.mono.font;
    }
    let accent = if view
        .voice
        .is_some_and(crate::voice_ops::ComposerVoice::tinted)
    {
        Some(role::MODE_VOICE)
    } else {
        mode.look().map(|(_, slot)| slot)
    };
    if let Some(slot) = accent {
        // the mode stays recognizable without focus: 30 and 55 percent
        let tint = |alpha: u8| Paint::Indexed {
            index: ev_draw::color::PaletteIndex(slot),
            alpha,
        };
        field_style.border = Some((1.0, tint(77)));
        field_style.focus_border = Some((controls::FOCUS_EDGE, tint(140)));
    }
    // no fill: the feed's ground shows behind the box; 12 above, 16 below.
    // The box is a box of the reading column: it hangs one reading bleed
    // outside the feed's column, so its text is on the column's edge
    let mut outer = conversation_frame(view.inset);
    if view.work_above {
        outer.padding.top = 0.0;
    }
    let mut out = Outcome::default();
    if view.closed {
        out.go_on = closed_line(ui, styles, &outer, view.goes_on);
        return out;
    }
    // a question that waits takes the box's place, unless the reader asked
    // for the message box
    if let Some(question) = view
        .question
        .filter(|_| expanded || !composer.form.message_mode)
    {
        if let Some(voice) = view.voice {
            ui.container(Id::new("voice-before-question"), &outer, |ui| {
                ui.container(Id::new("column"), &conversation_column(), |ui| {
                    out.voice = voice_fallback(ui, styles, marks, voice);
                });
            });
        }
        let height = draft_slot
            .as_ref()
            .map_or(ui.input().size.h, |slot| slot.pane_height);
        let width =
            (view.pane_width - outer.padding.left - outer.padding.right).clamp(0.0, size::MEASURE);
        out.answer = question_panel(
            ui,
            styles,
            composer,
            question,
            &outer,
            (width, height),
            !expanded,
        );
        return out;
    }
    ui.container(Id::new("composer"), &outer, |ui| {
        let column = conversation_column();
        ui.container(Id::new("column"), &column, |ui| {
            feedback(ui, styles, composer, view, mode, marks, &mut out);
            if let Some(slot) = draft_slot
                && let Some(draft) = composer.draft.as_mut()
            {
                if let Some(voice) = view.voice {
                    out.voice = voice_fallback(ui, styles, marks, voice);
                }
                if draft.show(
                    ui,
                    styles,
                    &mut composer.field,
                    &mut composer.focus,
                    slot,
                    answer_focus,
                ) == crate::document::Step::Close
                {
                    composer.draft = None;
                    composer.focus();
                    ui.request_frame();
                }
                return;
            }
            out.voice = view.voice.and_then(|voice| voice.recovery(ui, styles));
            // The placeholder also names the field for accessibility, even
            // while the draft hides it. A new /goal still asks for an objective.
            let active_goal =
                mode == Mode::Goal && view.mode == Mode::Goal && composer.aim.is_none();
            let placeholder = if slash::fork_prompt(composer.field.text()).is_some() {
                "Optional first prompt for the fork"
            } else if active_goal && view.shell_running {
                "Goal active · Shell command running; queue a message"
            } else if view.shell_running {
                "Shell command running; queue a message"
            } else if active_goal && view.running {
                "Goal active · Steer the running turn, or / for commands"
            } else if active_goal {
                "Goal active · Send a message, or / for commands"
            } else if let Some(asks) = mode.placeholder().filter(|_| {
                !view.running && (mode != Mode::Goal || composer.aim == Some(Aim::Goal))
            }) {
                asks
            } else if view.running {
                "Steer the running turn, or / for commands"
            } else {
                "Send a message, or / for commands"
            };
            let field_id = ui.scoped(Id::new("field"));
            composer.field_id = Some(field_id);
            // Backspace in an empty box leaves its mode, as deleting the
            // command would; a held key that emptied the box does not
            if matches!(mode, Mode::Plan | Mode::Goal)
                && composer.field.is_empty()
                && ui.events().any(|e| {
                    e.target == Some(field_id)
                        && !e.consumed()
                        && matches!(&e.event, Event::Key(k)
                            if k.key == ev_host::Key::Backspace
                                && k.state == ev_host::KeyState::Down
                                && !k.repeat)
                })
            {
                if composer.aim == Some(Aim::Goal) {
                    composer.set_aim(None);
                } else if view.mode == Mode::Plan && !composer.awaits_mode() {
                    out.leave_plan = true;
                }
                out.redraw = true;
            }
            // the clipboard's image is read at a paste only while this
            // field has the keyboard
            ui.accept_pasted_image(field_id);
            // the chips follow the text; their keys come before the
            // field's, which would take Enter for a send and Tab for focus
            composer.refresh_slash();
            // what the frame began with decides what the field's own keys
            // may do: Enter and Esc went to the chips, not to a send
            // When Ctrl-G shared a frame with text input, the compact field
            // still has to take that text, but must not execute a slash pick
            // or send before the new editor can take over.
            let edit_requested = ui.events().any(|e| {
                e.target == Some(field_id)
                    && !e.consumed()
                    && matches!(&e.event, Event::Key(key)
                        if view.keys.composer_action(key) == Some(ComposerAction::Edit))
            });
            if edit_requested {
                for event in ui.events().filter(|e| e.target == Some(field_id)) {
                    if matches!(&event.event, Event::Key(key)
                        if matches!(view.keys.composer_action(key),
                            Some(ComposerAction::Send | ComposerAction::Queue)))
                    {
                        event.consume();
                    }
                }
            }
            let slash_on = !edit_requested && composer.slash.items.is_some();
            let mut style = field_style;
            let goal_inset = style.padding.right;
            if active_goal && !composer.field.is_empty() {
                style.padding.right += 6.0 * ui.theme().caption.size;
            }
            style.wants_tabs = slash_on;
            style.submit = if slash_on || edit_requested {
                Submit::Never
            } else {
                Submit::Enter
            };
            let pressed = ui.events().any(|e| {
                e.target == Some(field_id)
                    && matches!(&e.event, Event::Key(k) if k.key == ev_host::Key::Escape)
            });
            if !pressed {
                composer.eaten = false;
            }
            let taken = if edit_requested {
                SlashKeys::default()
            } else {
                slash_keys(ui, field_id, view.keys, slash_on)
            };
            let mut keyboard_pick = taken.pick;
            if slash_on {
                let clear = clear_hint(view.keys);
                if taken.clear {
                    composer.clear_box();
                    composer.eaten = true;
                } else if keyboard_pick.is_none() {
                    composer.move_slash(taken.moved);
                }
                out.redraw |= taken.moved != 0 || taken.clear;
                composer.refresh_slash();
                if let Some(detail) = composer
                    .slash
                    .items
                    .as_ref()
                    .and_then(|items| items.get(composer.slash.at))
                {
                    // Remote model names can make one hint taller than a pane.
                    let hint = Style::column()
                        .padding(NOTICE)
                        .size(Sizing::GROW, Sizing::fit(0.0, ui.input().size.h * 0.25));
                    ui.scroll(Id::new("command-detail"), &hint, |ui| {
                        ui.label(Id::new("detail"), &detail.detail, &styles.label, true);
                    });
                }

                if let Some(at) = chips(ui, styles, composer, marks) {
                    if let Some(key) = keyboard_pick.take() {
                        ui.events().nth(key).expect("slash key").consume();
                    }
                    composer.slash.at = at;
                    if slash::fork_prompt(composer.field.text()).is_some() && at == 0 {
                        out.fork =
                            Some((composer.field.text().to_owned(), composer.field.revision()));
                    } else {
                        out.command = composer.pick_slash(at, clear);
                    }
                    out.redraw = true;
                    composer.refresh_slash();
                }
            }
            // a picked chip disappears in this frame, so restore its field now.
            if composer.focus && ui.focus_requests_allowed() {
                composer.focus = false;
                ui.focus(Id::new("field"));
            }
            let id = Id::new("field");
            composer.follow_field(ui, field_id);
            let mut picked = false;
            let mut shell = None;
            let mut revision = composer.field.revision();
            let field = if let Some(at) = keyboard_pick {
                let activation = ui.events().nth(at).and_then(|event| {
                    let Event::Key(key) = &event.event else {
                        return None;
                    };
                    match view.keys.composer_action(key) {
                        Some(ComposerAction::Send) => Some((false, key.repeat)),
                        Some(ComposerAction::Queue) => Some((true, key.repeat)),
                        _ => None,
                    }
                });
                // A later replacement range still refers to the pre-pick text.
                let replaces = ui.events().skip(at + 1).any(|e| {
                    e.target == Some(field_id)
                        && !e.consumed()
                        && matches!(
                            e.event,
                            Event::Text(
                                ev_host::TextEvent::CommitReplacing { .. }
                                    | ev_host::TextEvent::Compose {
                                        replacement: Some(_),
                                        ..
                                    },
                                _
                            )
                        )
                });
                let mut field = std::mem::take(&mut composer.field);
                let response = {
                    let mut hook = ComposerFieldHook {
                        copy_feed,
                        pick: Some((at, |field: &mut TextFieldState| {
                            if slash::fork_prompt(field.text()).is_some() {
                                picked = true;
                                if activation.is_some() && field.composition().is_none() {
                                    out.fork = Some((field.text().to_owned(), field.revision()));
                                }
                                return true;
                            }
                            if shell_source(field.text()).is_some() {
                                picked = true;
                                // A repeat is not a second confirmation, and an IME
                                // commit cannot implicitly run a shell command.
                                if !replaces
                                    && field.composition().is_none()
                                    && let Some((queue, false)) = activation
                                {
                                    shell = Some((field.revision(), queue));
                                }
                                return true;
                            }
                            // An editor command can arrive before its chips are shown.
                            if !slash_on && !slash::opens_editor(field.text()) {
                                return false;
                            }
                            picked = true;
                            if replaces || field.composition().is_some() {
                                return true;
                            }
                            std::mem::swap(field, &mut composer.field);
                            if composer.field.revision() != revision {
                                composer.confirm = None;
                                composer.dismiss();
                            }
                            composer.refresh_slash();
                            composer.move_slash(taken.moved);
                            out.command =
                                composer.pick_slash(composer.slash.at, clear_hint(view.keys));
                            revision = composer.field.revision();
                            std::mem::swap(field, &mut composer.field);
                            out.redraw = true;
                            true
                        })),
                    };
                    ui.text_field_with_hook(id, &mut field, placeholder, &style, &mut hook)
                };
                composer.field = field;
                response
            } else if copy_feed.is_some() {
                let mut hook = ComposerFieldHook::<fn(&mut TextFieldState) -> bool> {
                    pick: None,
                    copy_feed,
                };
                ui.text_field_with_hook(id, &mut composer.field, placeholder, &style, &mut hook)
            } else {
                ui.text_field(id, &mut composer.field, placeholder, &style)
            };
            // An answer panel that just left may return focus to the box.
            // A newer focus request (including Find opened in this build)
            // takes precedence over this restoration.
            if answer_focus == Some(true) {
                ui.restore_control(field_id, None);
            }
            if active_goal && !composer.field.is_empty() {
                let anchor = ev_ui::Anchor::Inside {
                    id,
                    x: Align::End,
                    y: Align::Center,
                    offset: ev_draw::geom::Point::new(-goal_inset, 0.0),
                };
                let caption = ui.theme().caption;
                ui.floating_decoration(Id::new("active-goal"), anchor, &Style::row(), |ui| {
                    ui.label(Id::new("goal"), "Goal active", &caption, false);
                });
            }
            // Room controls reserve text space but do not move or resize the field.
            if let Some(voice) = view.voice {
                let anchor = ev_ui::Anchor::Inside {
                    id,
                    x: Align::End,
                    y: Align::End,
                    offset: ev_draw::geom::Point::new(-VOICE_INSET, -VOICE_INSET),
                };
                let row = Style::row()
                    .gap(space::S2)
                    .align(Align::Center, Align::Center);
                ui.floating(Id::new("voice-controls"), anchor, &row, |ui| {
                    if let Some(action) = voice.controls(ui, marks, Some(field_id)) {
                        out.voice = Some(action);
                        if ui.focused() != Some(field_id) {
                            composer.focus();
                        }
                    }
                });
            }
            if field.changed
                && !picked
                && let Some(aim) = composer.take_aim()
            {
                out.aim = Some(aim);
                out.redraw = true;
                composer.refresh_slash();
            }
            // images alone are a message too
            let has_text = !composer.field.text().trim().is_empty() || !composer.attach.is_empty();
            let asked = asked_of(ui, field_id, view.keys);
            let send = field.submitted || asked.send;
            out.shell = shell.filter(|(at, _)| *at == composer.field.revision());
            if !edit_requested
                && !slash_on
                && !picked
                && !composer.shell_draft()
                && has_text
                && (send || asked.queue)
                && !slash::opens_editor(composer.field.text())
            {
                out.submitted = Some(!send);
            }
            out.pasted.extend(ui.drain_pasted_images_for(field_id));
            if composer.field.revision() != revision {
                composer.confirm = None;
                composer.dismiss();
                out.redraw = true;
            }
            if field.changed {
                composer.refresh_slash();
            }
            if field.escaped && !composer.eaten {
                if matches!(out.command, Some((Slashed::Draw, _))) {
                    out.command = None;
                } else if composer.shell_draft()
                    && composer.shell_confirm.take().is_some()
                    && composer.confirm.take().is_some()
                {
                    out.redraw = true;
                } else if !slash_on && !picked {
                    out.escape = true;
                }
            }
            out.edit = edit_requested;
        });
    });
    out
}

/// How the box says to clear it while commands show.
fn clear_hint(keys: &Keys) -> &'static str {
    keys.clear_hint()
}

/// What the keys asked of the chips in this frame.
#[derive(Default)]
struct SlashKeys {
    moved: isize,
    pick: Option<usize>,
    clear: bool,
}

/// The keys of the box while it holds a command: Up and Down move the
/// highlight, Enter, Cmd-Enter and Tab take it, Esc clears the box. They
/// are consumed. The field handles the first activation after it applies
/// the preceding edits. Later text edits belong to the resulting draft.
fn slash_keys(ui: &Ui, field: Id, keys: &Keys, slash_on: bool) -> SlashKeys {
    let mut taken = SlashKeys::default();
    for (at, e) in ui.events().enumerate() {
        if e.consumed() || e.target != Some(field) {
            continue;
        }
        let Event::Key(key) = &e.event else {
            continue;
        };
        if key.state != ev_host::KeyState::Down {
            continue;
        }
        let m = key.modifiers;
        let plain = !(m.ctrl() || m.alt() || m.meta() || m.shift());
        let action = keys.composer_action(key);
        if matches!(action, Some(ComposerAction::Send | ComposerAction::Queue))
            || (slash_on && plain && key.key == ev_host::Key::Tab)
        {
            if taken.clear || taken.pick.is_some() {
                e.consume();
            } else {
                taken.pick = Some(at);
            }
            if !slash_on {
                break;
            }
            continue;
        }
        if !slash_on || taken.pick.is_some() {
            continue;
        }
        match (key.key, action) {
            (ev_host::Key::Up, _) if plain => taken.moved -= 1,
            (ev_host::Key::Down, _) if plain => taken.moved += 1,
            (ev_host::Key::Escape, _) if plain => taken.clear = true,
            (_, Some(ComposerAction::Interrupt)) => taken.clear = true,
            _ => continue,
        }
        e.consume();
    }
    taken
}

/// What the row of chips remembers between frames.
#[derive(Default)]
struct ChipsView {
    /// The highlighted chip of the last frame.
    at: usize,
    /// Where the row is to scroll to in the next frame.
    to: Option<f32>,
}

/// The row of chips above the box; returns the one clicked. Each chip is
/// a ghost button whose label starts on the box's text edge; the one the
/// keys are on shows the pressed fill (`fill_2`), the current choice a
/// 12-point check. The row is a control tall, 4 above the box.
fn chips(
    ui: &mut Ui,
    styles: &Styles,
    composer: &Composer,
    marks: &mut Vec<Mark>,
) -> Option<usize> {
    let items = composer.slash.items.as_deref()?;
    let mut clicked = None;
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S4)
        .padding(Edges {
            left: 0.0,
            top: 0.0,
            right: 0.0,
            bottom: metrics::STACK_GAP,
        })
        .align(Align::Start, Align::Center)
        .clip();
    // more chips than fit: the row scrolls, and the highlighted chip is
    // brought into view when the highlight moves (the old viewer clipped
    // the row and left the rest out of reach)
    let view = ui.rect(Id::new("slash-chips"));
    let memory = ui.state::<ChipsView>(Id::new("chips-view"));
    let moved = memory.at != composer.slash.at;
    memory.at = composer.slash.at;
    // the offset worked out in the last frame is set before the row is
    // declared: a scroll container reads its offset when it opens
    if let Some(to) = memory.to.take() {
        ui.set_scroll_offset(Id::new("slash-chips"), to);
    }
    let mut bring = None;
    ui.scroll(Id::new("slash-chips"), &row, |ui| {
        if items.is_empty() {
            let none = Style::row()
                .size(Sizing::FIT, Sizing::Fixed(height::CONTROL))
                .padding(Edges::xy(bleed::READING, 0.0))
                .align(Align::Start, Align::Center);
            ui.container(Id::new("none"), &none, |ui| {
                ui.label(Id::new("l"), "No command matches", &styles.label, false);
            });
            return;
        }
        for (at, item) in items.iter().take(slash::MAX_CHIPS).enumerate() {
            let lit = at == composer.slash.at;
            let mut spec = Button::new(Kind::Ghost, &item.label).on(lit);
            if item.current {
                spec = spec.icon_after(Icon::Check).small_icon();
            }
            if button(
                ui,
                styles,
                Some(marks),
                Id::new("chip").with(at as u64),
                spec,
            ) {
                clicked = Some(at);
            }
            if let Some(field) = composer.field_id {
                ui.pointer_focus(Id::new("chip").with(at as u64), field);
            }
            if lit
                && moved
                && let (Some(view), Some(chip)) = (view, ui.rect(Id::new("chip").with(at as u64)))
            {
                // how far the row must move for the chip to be whole in it
                bring = Some(if chip.x < view.x {
                    chip.x - view.x
                } else {
                    ((chip.x + chip.w) - (view.x + view.w)).max(0.0)
                });
            }
        }
    });
    if moved {
        let offset = ui.scroll_offset_of(Id::new("slash-chips"));
        let to = if composer.slash.at == 0 {
            0.0
        } else {
            (offset + bring.unwrap_or(0.0)).max(0.0)
        };
        if (to - offset).abs() > f32::EPSILON {
            ui.state::<ChipsView>(Id::new("chips-view")).to = Some(to);
            ui.request_frame();
        }
    }
    clicked
}

/// What the box's keys asked in this frame.
// independent facts of one frame, not a state machine
#[allow(clippy::struct_excessive_bools)]
#[derive(Default)]
struct Asked {
    send: bool,
    queue: bool,
}

/// The commands the frame's key presses in the field ask for.
fn asked_of(ui: &Ui, field: Id, keys: &Keys) -> Asked {
    let mut asked = Asked::default();
    for e in ui.events() {
        if e.target != Some(field) {
            continue;
        }
        let Event::Key(key) = &e.event else {
            continue;
        };
        match keys.composer_action(key) {
            Some(ComposerAction::Send) => asked.send = true,
            Some(ComposerAction::Queue) => asked.queue = true,
            Some(ComposerAction::Edit | ComposerAction::Newline | ComposerAction::Interrupt)
            | None => {}
        }
    }
    asked
}

/// Keep the room stoppable when the inline draft is replaced.
fn voice_fallback(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    voice: crate::voice_ops::ComposerVoice<'_>,
) -> Option<crate::voice_ops::Act> {
    let mut action = voice.recovery(ui, styles);
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S2)
        .align(Align::End, Align::Center);
    ui.container(Id::new("voice-controls"), &row, |ui| {
        action = voice.controls(ui, marks, None).or(action);
    });
    action
}

/// The field: a box of the reading column, and Home's box too. The
/// raised fill (the only field that has it, with the floating surfaces),
/// the field's resting and focused edges, the floating radius, a reading
/// bleed of padding so its text is on the feed's column, the prose role,
/// the text ink for the caret (amber means only "waiting for you"), and
/// a placeholder in the second ink: it says what the box is for.
pub(crate) fn conversation_frame(inset: f32) -> Style {
    Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges {
            left: inset - bleed::READING,
            top: metrics::TOP,
            right: inset - bleed::READING,
            bottom: metrics::BOTTOM,
        })
        .align(Align::Center, Align::Start)
}

pub(crate) fn conversation_column() -> Style {
    Style::column().size(Sizing::grow_between(0.0, COLUMN), Sizing::FIT)
}

pub(crate) fn conversation_field(ui: &Ui) -> TextFieldStyle {
    let mut style = field_style(ui);
    // account for the resting border so the text aligns with the feed.
    style.padding = Edges::all(bleed::READING - controls::EDGE);
    style
}

pub fn field_style(ui: &Ui) -> TextFieldStyle {
    let t = ui.theme();
    let mut style = TextFieldStyle::from_theme(t);
    style.max_lines = MAX_LINES;
    style.radius = radius::FLOAT;
    // one reading bleed: the text of a row that draws the box's edge
    // itself (Home's) lands on the box's text edge
    style.padding = Edges::all(bleed::READING);
    style.fill = Some(Paint::indexed(role::BG_RAISED));
    controls::field_edge(&mut style);
    // the box has the keyboard nearly always, and its caret says so: the
    // edge steps one tone, not to the ink of a form's focused field
    style.border = Some((controls::EDGE, Paint::indexed(role::LINE)));
    style.focus_border = Some((controls::EDGE, Paint::indexed(role::LINE_STRONG)));
    let prose = TextStyle {
        size: Type::PROSE.size,
        line_height: Type::PROSE.line,
        paint: Paint::indexed(role::TEXT),
        ..t.body
    };
    style.text = prose;
    style.caret = Paint::indexed(role::TEXT);
    style.placeholder = prose.with_paint(Paint::indexed(role::TEXT_3));
    style
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_model_choices_build_the_qualified_list() {
        let mut c = Composer {
            models: Some(Arc::new(Models {
                providers: vec![ev_client::Provider {
                    name: "codex".into(),
                    models: (0..1000).map(|n| format!("model-{n}")).collect(),
                    ..Default::default()
                }],
                ..Default::default()
            })),
            ..Composer::default()
        };
        for text in ["/goal s", "/goal ship", "/effort l", "/effort low"] {
            c.set_box(text);
            c.refresh_slash();
        }
        assert_eq!(slash::MODEL_CHOICE_BUILDS.with(|n| n.replace(0)), 0);

        c.set_box("/model");
        c.refresh_slash();
        assert_eq!(slash::MODEL_CHOICE_BUILDS.with(|n| n.replace(0)), 0);
        assert!(
            c.slash_items().unwrap()[0]
                .detail
                .ends_with("1000 models, type to filter")
        );

        c.set_box("/model model-999");
        c.refresh_slash();
        assert_eq!(slash::MODEL_CHOICE_BUILDS.with(|n| n.replace(0)), 1);
        assert_eq!(c.slash_items().unwrap()[0].label, "codex / model-999");
    }

    #[test]
    fn model_chip_selection_survives_catalog_refreshes_until_the_draft_changes() {
        let catalog = |names: &[&str]| {
            Some(Arc::new(Models {
                providers: vec![ev_client::Provider {
                    name: "codex".into(),
                    models: names.iter().map(|&name| name.into()).collect(),
                    ..Default::default()
                }],
                ..Default::default()
            }))
        };
        let mut c = Composer {
            models: catalog(&["model-a", "model-b", "model-c"]),
            ..Composer::default()
        };
        c.set_box("/model ");
        c.refresh_slash();
        c.move_slash(2);
        assert_eq!(c.slash_at(), 2);

        c.models = catalog(&["model-d", "model-e", "model-f"]);
        c.refresh_slash();
        assert_eq!(c.slash_at(), 2, "a catalog refresh retains the index");
        assert_eq!(c.slash_items().unwrap()[2].label, "codex / model-f");

        c.models = catalog(&["model-d", "model-e"]);
        c.refresh_slash();
        assert_eq!(c.slash_items().unwrap().len(), 2);
        assert_eq!(c.slash_at(), 1, "a shorter catalog clamps the index");

        c.set_box("/model model-");
        c.refresh_slash();
        assert_eq!(c.slash_items().unwrap().len(), 2);
        assert_eq!(c.slash_at(), 0, "a draft edit resets the index");
    }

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
    fn words_go_to_another_box_only_when_they_mean_the_same_there() {
        let mut composer = Composer::default();
        assert!(composer.takes_words());
        composer.field.set_text("think about this");
        assert!(composer.only_words());
        composer.apply_pick(crate::chrome::picker::Out {
            effort: Some("high".into()),
            ..Default::default()
        });
        assert!(!composer.only_words(), "the effort would stay behind");

        let mut composer = Composer::default();
        composer.set_aim(Some(Aim::Goal));
        assert!(!composer.takes_words(), "they would become the goal");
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
    fn shell_mode_requires_the_literal_first_character() {
        for text in ["!", "!printf hi", "!  printf 'hi'\n", "!!true"] {
            assert_eq!(Mode::Compose.typed(text, None), Mode::Shell);
            assert_eq!(Mode::Plan.typed(text, None), Mode::Shell);
            assert_eq!(Mode::Compose.typed(text, Some(Aim::Goal)), Mode::Shell);
        }
        for text in [" !printf hi", "！printf hi", "hi!", "\n!ls"] {
            assert_eq!(Mode::Compose.typed(text, None), Mode::Compose);
        }
        assert_eq!(shell_source("!  printf 'hi'\n"), Some("  printf 'hi'\n"));
        assert_eq!(Mode::Plan.typed("ordinary text", None), Mode::Plan);
        assert_eq!(Mode::Goal.typed("ordinary text", None), Mode::Goal);
    }

    #[test]
    fn plan_and_goal_take_the_command_and_leave_its_words() {
        assert_eq!(Aim::parse("/plan "), Some((Aim::Plan, "")));
        assert_eq!(Aim::parse("/plan  fix it"), Some((Aim::Plan, "fix it")));
        assert_eq!(Aim::parse("/plan\nfix it"), Some((Aim::Plan, "fix it")));
        assert_eq!(Aim::parse("/goal ship"), Some((Aim::Goal, "ship")));
        // with no separator yet, a word typed key by key stays text
        for text in ["/plan", "/planner", "/plan/notes", "plan", " /plan", "/pla"] {
            assert_eq!(Aim::parse(text), None, "{text}");
        }
        // the session's own mode wins over the box's
        assert_eq!(
            Mode::GoalPaused.typed("x", Some(Aim::Plan)),
            Mode::GoalPaused
        );
        assert_eq!(Mode::Compose.typed("x", Some(Aim::Plan)), Mode::Plan);
        // a spent goal names itself, and a new plan or goal can still start
        let spent = Mode::of(false, Some(Stand::BudgetLimited));
        assert_eq!(spent, Mode::GoalSpent);
        assert_eq!(spent.look().and_then(|l| l.0), Some("Goal budget reached"));
        assert_eq!(spent.typed("x", None), Mode::GoalSpent);
        assert_eq!(spent.typed("x", Some(Aim::Goal)), Mode::Goal);
        assert_eq!(Mode::of(true, Some(Stand::BudgetLimited)), Mode::Plan);
    }

    #[test]
    fn an_accepted_send_leaves_the_space_just_typed() {
        // the next key would join two words
        assert_eq!(remainder("sent and ", "sent"), "and ");
        // a mode change sends none of the box's text
        assert_eq!(remainder("fix ", ""), "fix ");
        assert_eq!(remainder("sent \n", "sent"), "");
    }

    #[test]
    fn the_separator_goes_with_the_command_and_the_caret_stays_on_the_words() {
        let mut c = Composer::new("");
        c.field.set_text("/plan");
        assert_eq!(c.take_aim(), None);
        c.field.set_text("/plan ");
        assert_eq!(c.take_aim(), Some(Aim::Plan));
        assert_eq!(c.field.text(), "");
        c.field.set_text("/goal ab");
        c.field.select(7, 7);
        assert_eq!(c.take_aim(), Some(Aim::Goal));
        assert_eq!(c.field.text(), "ab");
        assert_eq!(c.field.selection(), (1, 1));
    }
}
