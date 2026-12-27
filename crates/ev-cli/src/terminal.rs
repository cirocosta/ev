//! The terminal owns input and display. Blocking requests report back through a queue.
mod background;
mod commands;
mod compact;
mod composer;
mod editor;
mod external;
mod feed;
mod file_picker;
mod files;
mod history;
mod images;
mod markdown;
mod output;
mod queue;
mod replay;
mod replies;
mod requests;
mod sessions;
mod shell;
mod skills;
mod stream;
mod transcript;
mod voice;
use composer::{Pacer, Paint, PaintedPrompt};
use editor::{Draft, Recovery};
pub(crate) use replay::{child_activity, turn_outcome, unmark};
use requests::{Completion, Failure, Lane, PendingReply, Requests};
pub(crate) use sessions::SessionRows;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::io::{self, IsTerminal, Write};
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};
pub(crate) use transcript::TerminalTranscript;

use crossterm::{
    cursor,
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event as TerminalEvent, KeyEventKind,
    },
    execute,
    terminal::{disable_raw_mode, enable_raw_mode},
};
use ev_client::{Client, SessionInfo, Signal};
use ev_protocol::{
    Approval, Event, Input, Question, Reply, TYPE_APPROVAL, TYPE_CONTROL, TYPE_LIVE, TYPE_MESSAGE,
    TYPE_QUESTION, TYPE_SETTINGS, TYPE_TURN_END, TYPE_TURN_START,
};

use crate::app::{
    App, Located, claim, release, release_soon, require_session_inputs, session_incarnation,
};
use crate::{Error, Result, args::Args};

// the server will repeat a refusal, so retrying the same input cannot help.
fn definitive_refusal(error: &Error) -> bool {
    matches!(
        error.write_refusal_code(),
        Some("conflict" | "invalid" | "not_controller")
    )
}

/// A queued command must not inherit a new connection's capabilities.
struct SetupFence(Arc<AtomicU64>, u64);

struct RecoveredInput {
    text: String,
    images: Vec<ev_protocol::Attachment>,
}
impl SetupFence {
    fn check(&self) -> Result<()> {
        if self.0.load(Ordering::Acquire) != self.1 {
            return Err(Error::Message(
                "session connection changed; command not sent".into(),
            ));
        }
        Ok(())
    }
}

fn submit_input(
    client: &Client,
    session: &str,
    input: &Input,
    guard: &str,
    plan: Option<(&str, bool)>,
) -> Result<Option<SessionInfo>> {
    client
        .submit(
            session,
            input,
            ev_client::SubmitOptions {
                expected_incarnation: Some(guard),
                plan_lineage: plan.map(|(lineage, _)| lineage),
                expected_planning: plan.map(|(_, expected)| expected),
                take_control: false,
            },
        )
        .map(|_| None)
        .map_err(|failure| {
            if failure.uncertain {
                Error::Message(failure.to_string())
            } else {
                Error::Client(failure.error)
            }
        })
}

struct Raw;
impl Raw {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        if let Err(error) = execute!(io::stdout(), EnableBracketedPaste, cursor::Show) {
            let _ = disable_raw_mode();
            return Err(error);
        }
        Ok(Self)
    }
}
impl Drop for Raw {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), DisableBracketedPaste, cursor::Show);
        let _ = disable_raw_mode();
    }
}

enum Update {
    Terminal(TerminalEvent, u64),
    ReadFailed(io::Error),
    Follow(Signal),
    PlanningAccepted(ev_protocol::command::Accepted, bool),
    Finished(Completion),
    Located(Box<Located>),
    Print(String),
    Patch(String),
    PlanPreview(ev_protocol::FileContent),
    Sessions(sessions::Listing),
    FileMatches(std::sync::Weak<()>, Result<files::FileMatches>),
    SettingsAccepted {
        history: u64,
        notice: SettingsNotice,
    },
    ImplementationAttempt(Box<Input>, String),
    InputCapabilities(u64, Result<()>),
    Closed,
    Voice(Box<ev_client::VoiceSignal>),
    WatchVoice(Client),
    VoiceEnded,
    ImagePasted(std::sync::Weak<()>, Result<ev_protocol::Attachment>),
}
struct SettingsNotice {
    seq: u64,
    change: ev_protocol::command::Configure,
    applies: String,
}

impl SettingsNotice {
    fn message(&self, settings: &ev_protocol::Settings) -> &str {
        let current = [
            (&self.change.provider, &settings.provider),
            (&self.change.model, &settings.model),
            (&self.change.effort, &settings.effort),
        ]
        .into_iter()
        .all(|(requested, actual)| requested.is_empty() || requested == actual);
        if current {
            &self.applies
        } else {
            "ev: settings change accepted and superseded by newer settings"
        }
    }
}

struct Envelope {
    generation: u64,
    update: Update,
}
/// Marks an envelope that applies whichever session is current.
const ANY_GENERATION: u64 = u64::MAX;

/// Updates handled before the composer is painted again, so a burst
/// paints once and a flood still paints.
const BATCH: usize = 64;

/// How long the terminal reader waits between checks that it should stop.
const READ_POLL: Duration = Duration::from_millis(40);

/// Reads terminal input on its own thread into the update queue, so the
/// loop wakes for whichever of input and updates arrives first.
struct Reader {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Reader {
    fn start(sender: mpsc::SyncSender<Envelope>, painted: Arc<AtomicU64>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = std::thread::spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                let update = match event::poll(READ_POLL) {
                    Ok(false) => continue,
                    Ok(true) => {
                        // a full queue can hold this event past a change of prompt.
                        let token = painted.load(Ordering::Acquire);
                        event::read()
                            .map_or_else(Update::ReadFailed, |event| Update::Terminal(event, token))
                    }
                    Err(error) => Update::ReadFailed(error),
                };
                let failed = matches!(update, Update::ReadFailed(_));
                let mut envelope = Envelope {
                    generation: ANY_GENERATION,
                    update,
                };
                // a full queue must not keep the reader from stopping.
                loop {
                    match sender.try_send(envelope) {
                        Ok(()) => break,
                        Err(mpsc::TrySendError::Disconnected(_)) => return,
                        Err(mpsc::TrySendError::Full(pending)) => envelope = pending,
                    }
                    if stopped.load(Ordering::Acquire) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                if failed {
                    return;
                }
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }
}
impl Drop for Reader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Taking control needs a draft: a stray Enter would strand the client
/// driving the turn, as a script that could no longer stop it.
const OBSERVING: &str =
    "ev: another client controls this session; Enter on a draft takes control and keeps the draft";

/// An interrupted follow is current again only after its next live frame.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reconnect {
    None,
    Disconnected,
    Replaying,
}

#[allow(clippy::struct_excessive_bools)] // independent display, lifecycle, and watcher state.
struct Ui<'a> {
    app: &'a App,
    client: Client,
    session: SessionInfo,
    args: Args,
    draft: Draft,
    goal_confirmation: Option<history::Entry>,
    last_cut: String,
    history: Vec<history::Entry>,
    search: Option<history::Search>,
    file_picker: Option<file_picker::Picker>,
    recalled: usize,
    // what each history line, or the draft past the newest, held when left.
    edits: HashMap<usize, Draft>,
    approval: Option<Approval>,
    question: Option<Question>,
    replies: Vec<Reply>,
    turn: String,
    planning: bool,
    lineage: Option<String>,
    planning_waiting: bool,
    planning_unconfirmed: bool,
    planning_send: Option<String>,
    retry_plan_input: Option<(String, String, bool)>,
    planning_receipt: Option<(ev_protocol::command::Accepted, bool)>,
    // a /provider not yet back as an event: the /model after it goes with it.
    sent_provider: Option<String>,
    // command replies can arrive ahead of the records they acknowledge.
    settings_notices: VecDeque<SettingsNotice>,
    settings_history: u64,
    streamed: ev_protocol::Streamed,
    last_message: u64,
    fork_attempt: Option<ForkAttempt>,
    initial: Option<String>,
    live: bool,
    done: bool,
    closed: bool,
    reconnect: Reconnect,
    voice_disconnected: bool,
    generation: u64,
    stream: stream::Stream,
    sender: mpsc::SyncSender<Envelope>,
    requests: Requests,
    plan_preview: std::sync::Weak<()>,
    current_generation: Arc<AtomicU64>,
    passive: bool,
    passive_hint_shown: bool,
    controller: String,
    state: ev_protocol::State,
    retry_input: Option<Input>,
    input_capability_ready: bool,
    input_capability_epoch: Arc<AtomicU64>,
    input_guards: HashMap<String, String>,
    retry_input_uncertain: bool,
    shell: Option<shell::Attempt>,
    recorded_output: output::Output,
    recent_output: output::Recent,
    background_shells: background::Shells,
    editor_requested: bool,
    images: images::Images,
    shell_control: bool,
    /// Lines sent this run, by input id, until the session records them;
    /// a detach names any left, as they may not have arrived.
    unconfirmed: Vec<(String, String)>,
    /// Input sent by this terminal in the current journal, until settled.
    queued_here: HashSet<String>,
    queue_edit: Option<queue::Edit>,
    withdrawn_edit: Option<(String, RecoveredInput)>,
    recover_after_replay: Option<RecoveredInput>,
    implementation_pending: bool,
    implementation_forget_confirm: bool,
    transition: bool,
    deciding: Option<String>,
    decision_attempt: u64,
    retry_decision: Option<ev_protocol::Decision>,
    pending_reply: Option<PendingReply>,
    replay: replay::Replay,
    display_history: replay::DisplayHistory,
    activity: String,
    voice: voice::View,
    voice_following: bool,
    voice_stop: Arc<AtomicBool>,
    output: io::Stdout,
    tty: bool,
    color: bool,
    // held open so each paint measures the window without reopening it.
    window: Option<std::fs::File>,
    // without a terminal crossterm asks tput, a process per question.
    fallback_size: std::cell::OnceCell<(u16, u16)>,
    composer: std::cell::RefCell<Option<editor::Footprint>>,
    painted_prompt: PaintedPrompt,
    tools: compact::Tools,
    grouping: std::cell::RefCell<feed::Grouping>,
    compact: bool,
}

#[derive(Clone)]
struct ForkAttempt {
    source: String,
    source_incarnation: String,
    target: String,
    seq: u64,
    prompt: String,
    guard: Arc<OnceLock<String>>,
    uncertain: Arc<AtomicBool>,
}

/// What compact mode shows of context ev wrote for the model, even when its
/// body is empty. Do not inspect or unmark the hidden notes.
fn context_receipt(
    message: &ev_protocol::Message,
    catalog: &[ev_protocol::Skill],
) -> Option<String> {
    // The live event still has the server's wrapper; replayed Item::User
    // text has already been normalized by the transcript.
    let text = match message.from {
        ev_protocol::WorkInput::Schedule => ev_protocol::scheduled_instruction(&message.text),
        _ => &message.text,
    };
    if let Some(label) = generated_work_input(message.from, text) {
        return Some(label);
    }
    if message.planning {
        return Some("plan mode context".to_owned());
    }
    if message.skill.is_empty() {
        return None;
    }
    if let Some(skill) = catalog.iter().find(|s| s.path == message.skill) {
        return Some(format!("skill: {}", skills::field(&skill.name, 256)));
    }
    // older histories can contain a location without a catalog.
    let name = message.skill.rsplit('/').nth(1);
    let name = name.filter(|name| !name.is_empty());
    Some(format!("skill: {}", name.unwrap_or(&message.skill)))
}

/// The line for an input nobody typed just then. A schedule's text is the
/// person's own, so it follows; ev's own always reads alike. Pass the
/// instruction itself, not the wire message with its schedule wrapper.
fn generated_work_input(from: ev_protocol::WorkInput, text: &str) -> Option<String> {
    let label = from.label()?.to_lowercase();
    Some(match from {
        ev_protocol::WorkInput::Schedule => format!("{label}: {text}"),
        _ => label,
    })
}

/// Where a session works: its recorded directory.
fn place(session: &SessionInfo) -> String {
    session.cwd.clone()
}

pub fn run(
    app: &App,
    client: Client,
    session: SessionInfo,
    args: Args,
    prompt: String,
) -> Result<()> {
    if !args.flag("observe") {
        claim(&client, &session.id, session_incarnation(&session)?)?;
    }
    let mut raw = Some(Raw::enter()?);
    let (sender, receiver) = mpsc::sync_channel(64);
    let mut ui = Ui::new(app, client, session, args, prompt, sender.clone());
    let mut reader = Some(Reader::start(sender, ui.painted_prompt.token.clone()));
    ui.banner()?;
    ui.follow();
    if app.local_client(&ui.client) {
        ui.watch_voice(app.paths.client(&app.client_id));
    }
    ui.redraw()?;
    let mut pacer = Pacer::default();
    let result = (|| {
        while !ui.done {
            // the ui holds a sender, so the queue stays open.
            let first = match pacer.wait(Instant::now()) {
                Some(wait) => match receiver.recv_timeout(wait) {
                    Ok(envelope) => Some(envelope),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                },
                None => match receiver.recv() {
                    Ok(envelope) => Some(envelope),
                    Err(mpsc::RecvError) => break,
                },
            };
            let mut paint = match first {
                Some(first) => ui.batch(first, &receiver)?,
                None => Paint::Unchanged,
            };
            if std::mem::take(&mut ui.editor_requested) {
                ui.edit_in_terminal(&mut reader, &mut raw)?;
                continue;
            }
            // a print erased the composer, which returns with the text.
            if ui.composer.borrow().is_none() {
                paint = Paint::Now;
            }
            if pacer.paint(paint, Instant::now()) {
                ui.redraw()?;
            }
        }
        Ok(())
    })();

    let _ = ui.print(&ui.departure());
    if ui.controls() {
        release(&ui.client, &ui.session);
    }
    drop(receiver);
    drop(reader);
    drop(raw);
    result
}

// measure the terminal receiving output, even for a PTY with no controlling
// terminal. redirected output can still use the controlling terminal.
fn terminal_window(stdout_is_terminal: bool) -> Option<std::fs::File> {
    if stdout_is_terminal {
        std::os::fd::AsFd::as_fd(&io::stdout())
            .try_clone_to_owned()
            .ok()
            .map(std::fs::File::from)
    } else {
        std::fs::File::open("/dev/tty").ok()
    }
}

fn terminal_colors(tty: bool) -> bool {
    feed::colors(
        tty,
        std::env::var_os("NO_COLOR").is_some(),
        std::env::var("TERM").ok().as_deref(),
    )
}

impl<'a> Ui<'a> {
    #[allow(clippy::too_many_lines)] // most lines initialize session-scoped fields
    fn new(
        app: &'a App,
        client: Client,
        session: SessionInfo,
        args: Args,
        prompt: String,
        sender: mpsc::SyncSender<Envelope>,
    ) -> Self {
        let current_generation = Arc::new(AtomicU64::new(0));
        let passive = args.flag("observe");
        let controller = if passive {
            session.controller.clone()
        } else {
            client.id().to_owned()
        };
        let tty = io::stdout().is_terminal();
        let compact = !args.has("compact") || args.flag("compact");
        let initial = (!prompt.trim().is_empty()).then_some(prompt);
        let history: Vec<_> = initial
            .iter()
            .map(|text| history::Entry::plain(commands::message_spelling(text).into_owned()))
            .collect();
        Self {
            app,
            client,
            turn: session.turn.clone(),
            session,
            args,
            draft: Draft::default(),
            goal_confirmation: None,
            last_cut: String::new(),
            recalled: history.len(),
            history,
            search: None,
            file_picker: None,
            edits: HashMap::new(),
            approval: None,
            question: None,
            replies: Vec::new(),
            planning: false,
            lineage: None,
            planning_waiting: false,
            planning_unconfirmed: false,
            planning_send: None,
            retry_plan_input: None,
            planning_receipt: None,
            sent_provider: None,
            settings_notices: VecDeque::new(),
            settings_history: 0,
            streamed: ev_protocol::Streamed::default(),
            last_message: 0,
            fork_attempt: None,
            initial,
            live: false,
            done: false,
            closed: false,
            reconnect: Reconnect::None,
            voice_disconnected: false,
            generation: 0,
            stream: stream::Stream::new(sender.clone()),
            sender: sender.clone(),
            requests: Requests::new(sender, current_generation.clone()),
            plan_preview: std::sync::Weak::new(),
            current_generation,
            passive,
            passive_hint_shown: false,
            controller,
            state: ev_protocol::State::default(),
            retry_input: None,
            input_capability_ready: !passive,
            input_capability_epoch: Arc::default(),
            input_guards: HashMap::new(),
            retry_input_uncertain: false,
            shell: None,
            recorded_output: output::Output::default(),
            recent_output: output::Recent::default(),
            background_shells: background::Shells::default(),
            editor_requested: false,
            images: images::Images::default(),
            shell_control: !passive,
            unconfirmed: Vec::new(),
            queued_here: HashSet::new(),
            queue_edit: None,
            withdrawn_edit: None,
            recover_after_replay: None,
            implementation_pending: false,
            implementation_forget_confirm: false,
            transition: false,
            deciding: None,
            decision_attempt: 0,
            retry_decision: None,
            pending_reply: None,
            replay: replay::Replay::default(),
            display_history: replay::DisplayHistory::default(),
            activity: String::new(),
            voice: voice::View::default(),
            voice_following: false,
            voice_stop: Arc::new(AtomicBool::new(false)),
            output: io::stdout(),
            tty,
            color: terminal_colors(tty),
            window: terminal_window(tty),
            fallback_size: std::cell::OnceCell::new(),
            composer: std::cell::RefCell::new(None),
            painted_prompt: PaintedPrompt::default(),
            tools: compact::Tools::new(compact),
            grouping: std::cell::RefCell::new(feed::Grouping::default()),
            compact,
        }
    }

    /// Leave the resume command on a line of its own for copying.
    fn departure(&self) -> String {
        if self.closed {
            // scrollback is all that can hold a draft once its session is gone.
            let unsent = self.unsent();
            return if unsent.is_empty() {
                String::new()
            } else {
                format!("ev: your unsent draft:\n{}", unsent.join("\n\n"))
            };
        }
        let resume = crate::app::resume_command(&self.args, &self.session.id);
        let notice = if self.reconnect == Reconnect::Disconnected {
            // what was running is unknown: recovery ends a turn the server lost.
            "ev: detached. Server unreachable."
        } else if !self.live || self.reconnect != Reconnect::None {
            "ev: detached"
        } else if self.approval.is_some() {
            "ev: detached. Waiting for approval."
        } else if self.question.is_some() {
            "ev: detached. Waiting for an answer."
        } else if !self.turn.is_empty() || self.state.can_stop() || !self.state.queue().is_empty() {
            if self.passive {
                "ev: detached. Work keeps running."
            } else {
                "ev: detached. Work keeps running.\nResume and press Esc to interrupt."
            }
        } else {
            "ev: detached"
        };
        format!("{notice}\n{resume}{}", self.unconfirmed_note())
    }

    /// Lines sent but not yet recorded by the session. On a slow link one may
    /// still land, so resending it unchecked could send it twice.
    fn unconfirmed_note(&self) -> String {
        if self.initial.is_some() {
            return "\nev: the initial prompt was not sent".into();
        }
        let lines: Vec<&str> = self
            .unconfirmed
            .iter()
            .filter(|(id, _)| !self.input_seen(id))
            .map(|(_, text)| text.as_str())
            .collect();
        if lines.is_empty() {
            return String::new();
        }
        let noun = if lines.len() == 1 {
            "line was"
        } else {
            "lines were"
        };
        format!(
            "\nev: {} sent {noun} not yet confirmed and may not have arrived; check after you return, before resending:\n{}",
            lines.len(),
            lines.join("\n")
        )
    }

    /// What the composer holds that no send carried: each line's text where
    /// it differs from history, ending with the draft past the newest.
    fn unsent(&self) -> Vec<&str> {
        self.initial
            .as_deref()
            .into_iter()
            .chain((0..=self.history.len()).filter_map(|line| {
                let text = if line == self.recalled {
                    &*self.draft
                } else {
                    self.edits.get(&line)?
                };
                let sent = self.history.get(line).is_some_and(|sent| sent.text == text);
                (!sent && !text.trim().is_empty()).then_some(text)
            }))
            .collect()
    }

    fn banner(&self) -> Result<()> {
        use unicode_width::UnicodeWidthStr as _;

        let session = &self.session;
        let model = match (session.model.as_str(), session.effort.as_str()) {
            ("", _) => "unknown".to_owned(),
            (model, "") => model.to_owned(),
            (model, effort) => format!("{model}#{effort}"),
        };
        let access = if session.permissions.is_empty() {
            "access unknown"
        } else {
            &session.permissions
        };
        let field = |s: &str| display_text(&crate::selection::single_line(s));
        let mode = if self.passive {
            "ev  ·  observing"
        } else {
            "ev"
        };
        let width = usize::from(self.columns()).saturating_sub(3);
        let mut title = format!("{mode}  ·  {}", field(access));
        let model = format!("model: {}", field(&model));
        title.push_str(if title.width() + 5 + model.width() <= width {
            "  ·  "
        } else {
            "\n  "
        });
        title.push_str(&model);
        let shortcuts = "/help commands  ·  Ctrl-R history  ·  Ctrl-T files  ·  Ctrl-D detach";
        let compact = "/help lists commands; Ctrl-D detaches";
        let keys = if !self.passive && shortcuts.width() <= width {
            shortcuts
        } else if compact.width() <= width {
            compact
        } else {
            "/help  ·  Ctrl-D detach"
        };
        self.print_block(&feed::Block::new(
            feed::Kind::Banner,
            format!(
                "  {title}\n  cwd: {}\n  session: {}\n  {keys}",
                field(&place(session)),
                field(&session.id)
            ),
        ))
    }

    fn print(&self, text: &str) -> Result<()> {
        self.print_block(&feed::Block::new(
            feed::Kind::Detail,
            feed::block(" ", text.trim_matches('\n')),
        ))
    }

    fn print_block(&self, block: &feed::Block) -> Result<()> {
        let columns = self.tty.then(|| usize::from(self.columns()));
        let text = self
            .grouping
            .borrow_mut()
            .append_at(block, self.color, columns);
        let mut out = self.output.lock();
        if let Some(columns) = columns {
            self.erase_composer(&mut out, columns)?;
            write!(out, "{}\r\n", text.replace('\n', "\r\n"))?;
        } else {
            writeln!(out, "{text}")?;
        }
        out.flush()?;
        Ok(())
    }

    fn follow(&mut self) {
        self.stream.set(
            self.client.clone(),
            self.session.id.clone(),
            self.generation,
        );
    }

    fn schedule(
        &self,
        lane: Lane,
        failure: Failure,
        action: impl FnOnce(Client, String) -> Result<Option<SessionInfo>> + Send + 'static,
    ) -> std::result::Result<(), Failure> {
        let client = self.client.clone();
        let id = self.session.id.clone();
        self.requests
            .enqueue(self.generation, lane, failure, move || action(client, id))
    }
    fn action(
        &self,
        lane: Lane,
        action: impl FnOnce(Client, String) -> Result<Option<SessionInfo>> + Send + 'static,
    ) {
        if self.schedule(lane, Failure::Report, action).is_err() {
            let _ = self.print(match lane {
                Lane::Normal => "ev: request queue is full; wait for pending work",
                Lane::Urgent => "ev: control queue is full; wait for pending work",
            });
        }
    }
    fn finish_request(&mut self, completion: Completion) -> Result<()> {
        if let Failure::Shell(ticket) = &completion.failure {
            return self.shell_finished(ticket, completion.result.as_ref().err());
        }
        match completion.result {
            Ok(Some(session)) => {
                // Only the fork request can authorize its first prompt. Opening
                // the same target later is a chance to inspect it.
                let initial = match completion.failure {
                    Failure::Fork(_) => self.fork_attempt.take_if(|attempt| {
                        attempt.target == session.id
                            && !attempt.uncertain.load(Ordering::Acquire)
                            && attempt
                                .guard
                                .get()
                                .is_some_and(|guard| session.incarnation.as_ref() == Some(guard))
                    }),
                    _ => None,
                };
                self.leave(&session);
                self.switch(*session)?;
                self.initial = initial
                    .map(|fork| fork.prompt)
                    .filter(|text| !text.is_empty());
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(error) => match completion.failure {
                Failure::QueueEdit(ticket) => self.queue_edit_failed(&ticket, &error),
                Failure::Goal(entry) => self.goal_failed(entry, &error),
                other => self.failed(&error, other),
            },
        }
    }

    fn failed(&mut self, error: &Error, failure: Failure) -> Result<()> {
        if let Failure::Decision(decision) = failure {
            return self.decision_failed(error, decision);
        }
        if let Failure::Reply(answer) = &failure
            && self
                .pending_reply
                .as_ref()
                .is_none_or(|p| !Arc::ptr_eq(&p.answer, answer))
        {
            // the journal already settled this request, or a newer attempt replaced it.
            return Ok(());
        }
        self.print(&format!("ev: {error}"))?;
        if error.write_refusal_code() == Some("not_controller") {
            self.observe_controller("");
        }
        let (failure, plan) = match failure {
            Failure::PlanInput(input, lineage, expected) => {
                (Failure::Input(input), Some((lineage, expected)))
            }
            failure => (failure, None),
        };
        match failure {
            Failure::Planning => {
                self.planning_waiting = false;
                self.planning_unconfirmed |= !definitive_refusal(error);
                self.planning_send = None;
            }
            Failure::Implementation => {
                if !std::mem::replace(&mut self.implementation_pending, false)
                    && self.retry_input.is_none()
                {
                    // replay already confirmed the input, or the queue refused the job.
                    return Ok(());
                }
                if self
                    .retry_input
                    .as_ref()
                    .is_none_or(|input| input.implementation.is_none())
                {
                    self.print("ev: implementation was not submitted; review the saved plan before /plan implement")?;
                } else if definitive_refusal(error) && !self.retry_input_uncertain {
                    if let Some(input) = self.retry_input.take() {
                        self.input_guards.remove(&input.id);
                    }
                    self.print("ev: implementation refused; review the saved plan and present it again before retrying")?;
                } else {
                    self.retry_input_uncertain = true;
                    self.print("ev: implementation is unconfirmed; /plan implement retries the exact snapshot. /plan implement forget asks to abandon that retry")?;
                }
            }
            Failure::Transition => self.transition = false,
            Failure::Fork(refused) => {
                self.transition = false;
                // a later /fork may start anew: an earlier try's fork would
                // have been returned again, not refused.
                if refused.load(std::sync::atomic::Ordering::Acquire) {
                    self.fork_attempt = None;
                } else if let Some(attempt) = &self.fork_attempt {
                    let target = attempt.target.clone();
                    let spelling = format!("/fork {}", attempt.prompt);
                    if self.draft.is_empty() {
                        self.recover_draft(&spelling);
                    }
                    self.print(&format!("ev: fork {target} is unconfirmed; retry the original /fork, use /resume {target} to review it, or /fork --forget to start another"))?;
                }
            }
            Failure::Input(input) if !self.input_seen(&input.id) => {
                self.input_failed(*input, plan.as_ref(), error)?;
            }
            Failure::Reply(answer) => {
                if let Some(draft) = self.pending_reply.as_mut().and_then(|p| p.draft.take()) {
                    self.replies.pop();
                    if self.draft.is_empty() {
                        self.recover_draft(&draft);
                        self.draft.recovery = Some(Recovery::Reply(Arc::downgrade(&answer)));
                    }
                    self.print_question()?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn decision_failed(&mut self, error: &Error, decision: ev_protocol::Decision) -> Result<()> {
        if self
            .deciding
            .take_if(|id| *id == decision.approval)
            .is_none()
        {
            return Ok(());
        }
        let refusal = error.write_refusal_code();
        if refusal == Some("not_controller") {
            self.observe_controller("");
            return self.print(&format!("ev: {error}"));
        }
        if !self.live
            || self
                .approval
                .as_ref()
                .is_some_and(|a| a.id == decision.approval)
        {
            if !matches!(refusal, Some("closed" | "not_found")) {
                self.retry_decision = Some(decision);
            }
            let outcome = if refusal.is_some() {
                "refused"
            } else {
                "unconfirmed"
            };
            return self.print(&format!("ev: decision {outcome}: {error}"));
        }
        Ok(())
    }

    fn input_failed(
        &mut self,
        input: Input,
        plan: Option<&(String, bool)>,
        error: &Error,
    ) -> Result<()> {
        let prior_uncertain = self.retry_input_uncertain
            && self
                .retry_input
                .as_ref()
                .is_some_and(|retry| retry.id == input.id);
        let attempt_refused = definitive_refusal(error);
        let input_refused = attempt_refused && !prior_uncertain;
        let uncertain = prior_uncertain
            || (!attempt_refused && self.unconfirmed.iter().any(|(id, _)| *id == input.id));
        if prior_uncertain && attempt_refused {
            self.print(
                "ev: the earlier input is still unconfirmed; retry the original or check the feed",
            )?;
        }
        // a first definitive refusal says the line did not arrive.
        if input_refused {
            self.unconfirmed.retain(|(id, _)| *id != input.id);
            self.queued_here.remove(&input.id);
        }
        let spelling = if input.turn.is_some() {
            std::borrow::Cow::Owned(format!("/steer {}", input.text))
        } else {
            commands::message_spelling(&input.text)
        };
        if self.draft.is_empty() && !self.has_images() {
            self.recover_draft(&spelling);
            self.draft.attachments.clone_from(&input.attachments);
            self.draft.recovery = Some(Recovery::Input(input.id.clone()));
        } else if *self.draft != *spelling {
            // a full queue leaves the text in the draft and out of history.
            // no clip: its notice would say the session holds this text.
            let end = input.text.floor_char_boundary(240);
            let more = if end < input.text.len() { "..." } else { "" };
            let text = &input.text[..end];
            self.emit(feed::block(
                " ",
                &format!("ev: not confirmed, and Up recalls it: {text:?}{more}"),
            ))?;
        }
        self.retry_input_uncertain = uncertain;
        self.retry_plan_input = plan
            .as_ref()
            .filter(|_| !input_refused)
            .map(|(lineage, expected)| (input.id.clone(), lineage.clone(), *expected));
        self.retry_input = (plan.is_none() || !input_refused).then_some(input);
        self.prune_input_guards();
        Ok(())
    }

    /// Handles `first` and the envelopes already queued behind it, at most
    /// `BATCH`, and reports what the composer needs.
    fn batch(&mut self, first: Envelope, queue: &mpsc::Receiver<Envelope>) -> Result<Paint> {
        let mut paint = self.receive(first)?;
        for _ in 1..BATCH {
            if self.done || self.editor_requested {
                break;
            }
            let Ok(envelope) = queue.try_recv() else {
                break;
            };
            paint = paint.max(self.receive(envelope)?);
        }
        Ok(paint)
    }

    /// Handles `envelope` unless it belongs to an earlier session, and
    /// reports what the composer needs.
    fn receive(&mut self, envelope: Envelope) -> Result<Paint> {
        if envelope.generation == self.generation || envelope.generation == ANY_GENERATION {
            self.update(envelope.update)
        } else {
            Ok(Paint::Unchanged)
        }
    }

    fn voice_signal(&mut self, signal: ev_client::VoiceSignal) -> Result<()> {
        match signal {
            ev_client::VoiceSignal::Frame(frame) => {
                self.voice_disconnected = false;
                if let Some(line) = self.voice.apply(frame, &self.session.id, self.passive) {
                    self.print(&format!("ev: {line}"))?;
                }
            }
            // the same server's loss is said once already; voice has
            // more to add only for someone using it here.
            ev_client::VoiceSignal::Lost(error) => {
                if self.voice.here(&self.session.id)
                    && !std::mem::replace(&mut self.voice_disconnected, true)
                {
                    self.print(&format!("ev: voice reconnecting: {error}"))?;
                }
            }
        }
        Ok(())
    }

    fn update(&mut self, update: Update) -> Result<Paint> {
        match update {
            Update::Terminal(TerminalEvent::Key(key), token)
                if key.kind != KeyEventKind::Release =>
            {
                self.key_read(key, token)?;
                return Ok(Paint::Now);
            }
            Update::Terminal(TerminalEvent::Paste(text), token) => {
                if self.painted_prompt.accepts_text(token) {
                    self.paste(&text);
                }
                return Ok(Paint::Now);
            }
            Update::Terminal(TerminalEvent::Resize(_, _), _) => return Ok(Paint::Now),
            Update::Terminal(_, _) => return Ok(Paint::Unchanged),
            Update::Follow(signal) => {
                if self.follow_update(signal)? == Paint::Unchanged {
                    return Ok(Paint::Unchanged);
                }
            }
            Update::ReadFailed(error) => return Err(error.into()),
            Update::Print(text) => self.print(&text)?,
            Update::Patch(text) => self.print_block(&feed::Block::new(feed::Kind::Patch, text))?,
            Update::PlanPreview(file) => self.print_plan(&file)?,
            Update::FileMatches(ticket, result) => self.file_matches(&ticket, result),
            Update::Sessions(listing) => self.print(&listing.render(self.columns()))?,
            Update::SettingsAccepted { history, notice } => {
                self.settings_accepted(history, notice)?;
            }
            Update::Closed => {
                self.closed = true;
                self.done = true;
            }
            Update::WatchVoice(client) => self.watch_voice(client),
            Update::VoiceEnded => self.voice_following = false,
            Update::ImagePasted(ticket, result) => self.image_pasted(&ticket, result)?,
            Update::Voice(signal) => self.voice_signal(*signal)?,
            Update::Finished(completion) => self.finish_request(completion)?,
            Update::PlanningAccepted(receipt, enabled) => {
                self.planning_waiting = false;
                self.planning_unconfirmed = false;
                self.planning_receipt = Some((receipt, enabled));
            }
            Update::Located(target) => {
                let (client, session, machine) = *target;
                self.input_capability_ready = !self.passive;
                self.input_capability_epoch.fetch_add(1, Ordering::AcqRel);
                if client.endpoint() != self.client.endpoint() {
                    self.forget_shell();
                }
                self.leave(&session);
                self.client = client;
                self.args.set_remote(machine);
                self.switch(session)?;
            }
            Update::InputCapabilities(epoch, result) => {
                if epoch == self.input_capability_epoch.load(Ordering::Acquire) {
                    self.input_capability_ready = result.is_ok();
                    if let Err(error) = result {
                        self.print(&format!("ev: input capability check failed: {error}"))?;
                    }
                }
            }
            Update::ImplementationAttempt(input, guard) => {
                if !self.input_seen(&input.id) {
                    self.input_guards.insert(input.id.clone(), guard);
                    self.retry_input = Some(*input);
                }
            }
        }
        self.release_planning_send()?;
        if self.file_picker.is_some() && self.search_blocked().is_some() {
            self.cancel_file_picker();
        }
        Ok(Paint::Soon)
    }

    fn follow_update(&mut self, signal: Signal) -> Result<Paint> {
        match signal {
            Signal::Connected if self.reconnect == Reconnect::Disconnected => {
                self.reconnect = Reconnect::Replaying;
                if !self.passive {
                    self.refresh_input_capabilities();
                }
                self.print("ev: reconnected")?;
            }
            Signal::Connected | Signal::KeepAlive => return Ok(Paint::Unchanged),
            Signal::Lineage(id) => {
                self.lineage = Some(id);
                self.settle_planning_receipt();
            }
            Signal::Event(event) => {
                self.event(*event)?;
                self.acknowledge_settings()?;
            }
            Signal::Lost(error) => {
                if self.reconnect != Reconnect::Disconnected {
                    self.shell_control(false);
                    self.disconnect();
                    let resume = crate::app::resume_command(&self.args, &self.session.id);
                    self.print(&format!(
                        "ev: disconnected: {error}\nRetrying. Restart the server or resume in another terminal.\n{resume}"
                    ))?;
                }
            }
            Signal::Unreadable(seq, error) => {
                self.display_history.unreadable();
                self.unreadable_history(seq)?;
                self.print(&format!("ev: unreadable event {seq}: {error}"))?;
            }
            Signal::Reset => {
                // A replaced journal can reset the cursor without a preceding Lost.
                self.disconnect();
                self.invalidate_settings_notices()?;
                self.display_history.reset(self.live);
                self.clear_session_images()?;
                self.forget_history();
                self.print("ev: history cursor reset; replaying")?;
            }
        }
        Ok(Paint::Soon)
    }

    fn disconnect(&mut self) {
        self.input_capability_ready = false;
        self.input_capability_epoch.fetch_add(1, Ordering::AcqRel);
        self.reconnect = Reconnect::Disconnected;
    }

    fn acknowledge_settings(&mut self) -> Result<()> {
        while self
            .settings_notices
            .front()
            .is_some_and(|notice| notice.seq <= self.state.last_seq)
        {
            let notice = self.settings_notices.pop_front().expect("front checked");
            self.print(notice.message(&self.state.session.settings))?;
        }
        Ok(())
    }

    fn settings_accepted(&mut self, history: u64, notice: SettingsNotice) -> Result<()> {
        if history != self.settings_history || notice.seq == 0 {
            self.print("ev: settings change accepted; check the current settings after replay")
        } else {
            self.settings_notices.push_back(notice);
            self.acknowledge_settings()
        }
    }

    fn goal_failed(&mut self, entry: history::Entry, error: &Error) -> Result<()> {
        self.failed(error, Failure::Report)?;
        if definitive_refusal(error) {
            if self.draft.is_empty() {
                self.recover_draft(&entry.text);
                self.draft.goal_target = entry.goal_target;
            }
            Ok(())
        } else {
            self.print("ev: goal change unconfirmed; check /goal before retrying")
        }
    }

    fn invalidate_settings_notices(&mut self) -> Result<()> {
        self.settings_history += 1;
        if !self.settings_notices.is_empty() {
            self.settings_notices.clear();
            self.print(
                "ev: settings change accepted; history could not confirm the current value",
            )?;
        }
        Ok(())
    }

    fn unreadable_history(&mut self, seq: u64) -> Result<()> {
        self.state.skip(seq);
        self.tools.clear();
        self.recorded_output.unreadable();
        self.recent_output = output::Recent::default();
        self.background_shells = background::Shells::default();
        self.invalidate_settings_notices()
    }

    /// Drops what was folded from the event stream, which replays from the start.
    fn forget_history(&mut self) {
        self.cancel_file_picker();
        // a full replay cannot prove which journal accepted an earlier request.
        self.reset_shell_proof();
        self.recorded_output = output::Output::default();
        self.recent_output = output::Recent::default();
        self.images = images::Images::default();
        self.background_shells = background::Shells::default();
        self.queued_here.clear();
        self.queue_edit = None;
        self.withdrawn_edit = None;
        self.painted_prompt.queue_changed();
        self.recover_after_replay = None;
        self.live = false;
        self.last_message = 0;
        self.tools.clear();
        self.replay = replay::Replay::default();
        self.grouping.replace(feed::Grouping::default());
        self.state = ev_protocol::State::default();
        self.lineage = None;
        self.sent_provider = None;
        self.approval = None;
        self.question = None;
        self.replies.clear();
    }

    /// Gives up control of the session shown as ev moves on to `next`.
    fn leave(&self, next: &SessionInfo) {
        if self.controls() && self.session.id != next.id {
            release_soon(&self.client, &self.session);
        }
    }

    fn switch(&mut self, session: SessionInfo) -> Result<()> {
        self.goal_confirmation = None;
        let fork = self
            .fork_attempt
            .take_if(|attempt| attempt.target == session.id);
        self.transition = false;
        self.clear_session_images()?;
        self.planning_waiting = false;
        self.planning_unconfirmed = false;
        self.planning_receipt = None;
        self.planning_send = None;
        self.retry_plan_input = None;
        self.search = None;
        self.reconnect = Reconnect::None;
        self.deciding = None;
        self.retry_decision = None;
        self.pending_reply = None;
        self.generation += 1;
        self.current_generation
            .store(self.generation, Ordering::Release);
        // the next session never records the last one's lines.
        let note = self.unconfirmed_note();
        self.unconfirmed.clear();
        let pending_initial = self.initial.take();
        if !note.is_empty() {
            let _ = self.print(note.trim_start());
        }
        if session.id != self.session.id {
            self.forget_shell();
        }
        self.forget_history();
        self.display_history = replay::DisplayHistory::default();
        self.shell_control(true);
        self.retry_input = None;
        self.input_guards.clear();
        self.retry_input_uncertain = false;
        self.implementation_pending = false;
        self.implementation_forget_confirm = false;
        self.controller = if self.passive {
            session.controller.clone()
        } else {
            self.client.id().to_owned()
        };
        self.turn.clone_from(&session.turn);
        self.session = session;
        if let Some(prompt) = pending_initial {
            self.keep_initial_prompt(&prompt);
        }
        if let Some(attempt) = fork.filter(|attempt| !attempt.prompt.is_empty()) {
            self.keep_initial_prompt(&attempt.prompt);
            self.print("ev: fork prompt kept for review in the draft or history")?;
        }
        self.settings_notices.clear();
        self.streamed = ev_protocol::Streamed::default();
        self.banner()?;
        self.follow();
        Ok(())
    }

    fn setup_fence(&self) -> SetupFence {
        SetupFence(
            self.input_capability_epoch.clone(),
            self.input_capability_epoch.load(Ordering::Acquire),
        )
    }

    fn prune_input_guards(&mut self) {
        let retry = self.retry_input.as_ref().map(|input| input.id.as_str());
        self.input_guards.retain(|id, _| {
            retry == Some(id.as_str()) || self.unconfirmed.iter().any(|(pending, _)| pending == id)
        });
    }

    fn input_seen(&self, id: &str) -> bool {
        self.state.seen(id)
            && self
                .input_guards
                .get(id)
                .is_none_or(|guard| self.state.session.incarnation.as_ref() == Some(guard))
    }

    fn refresh_input_capabilities(&self) {
        let epoch = self.input_capability_epoch.load(Ordering::Acquire);
        let report = self.reporter();
        self.action(Lane::Normal, move |client, _| {
            report(Update::InputCapabilities(
                epoch,
                require_session_inputs(&client),
            ));
            Ok(None)
        });
    }

    fn input_guard(&self, input: Option<&Input>) -> Result<String> {
        if !self.input_capability_ready {
            return Err(Error::Message(
                "input capability is not confirmed after reconnect. Resume the session to retry"
                    .into(),
            ));
        }
        if let Some(guard) = input.and_then(|input| self.input_guards.get(&input.id)) {
            return Ok(guard.clone());
        }
        session_incarnation(&self.session).map(str::to_owned)
    }

    fn input_recorded(&mut self, input: &Input) {
        if self
            .input_guards
            .get(&input.id)
            .is_some_and(|guard| self.state.session.incarnation.as_ref() != Some(guard))
        {
            return;
        }
        self.input_guards.remove(&input.id);
        self.retry_plan_input.take_if(|(id, _, _)| id == &input.id);
        self.unconfirmed.retain(|(id, _)| id != &input.id);
        if input.implementation.is_some() {
            self.implementation_pending = false;
            self.implementation_forget_confirm = false;
        } else if self.queued_here.contains(&input.id) {
            self.painted_prompt.queue_changed();
        } else {
            // a full replay cannot confirm ownership of the earlier request.
            return;
        }
        let retry = self.retry_input.take_if(|retry| retry.id == input.id);
        if retry.is_some() {
            self.retry_input_uncertain = false;
        }
        if input.implementation.is_some() {
            if retry.is_some_and(|retry| retry.implementation.is_some())
                && matches!(&*self.draft, "/plan implement" | "/plan implement goal")
            {
                self.recover_draft("");
            }
        } else if self.images.blocked()
            && matches!(&self.draft.recovery, Some(Recovery::Input(id)) if id == &input.id)
        {
            // only a successful attachment changes the recovered payload.
            self.images.deferred_ack = Some(input.id.clone());
        } else {
            self.settle_recovery(
                |source| matches!(source, Recovery::Input(id) if id == &input.id),
                true,
            );
        }
    }

    fn fold_record(&mut self, event: &Event) -> Result<()> {
        // accepting a plan as a goal can also replace the current goal.
        let changes_goal = event.kind == ev_protocol::TYPE_GOAL
            || event.kind == ev_protocol::TYPE_INPUT
                && event
                    .input
                    .as_ref()
                    .and_then(|input| input.implementation.as_ref())
                    .is_some_and(|plan| plan.goal);
        let target = |ui: &Self| {
            ui.current_goal()
                .map_or(ev_protocol::command::ExpectGoal::Absent {}, Into::into)
        };
        let previous_goal = changes_goal.then(|| target(self));
        self.state
            .apply(event)
            .map_err(|error| Error::Message(format!("invalid session history: {error}")))?;
        if previous_goal.is_some_and(|shown| shown != target(self)) {
            self.painted_prompt.goal_changed();
        }
        Ok(())
    }

    fn apply_history(&mut self, event: &Event) -> Result<()> {
        // the fold forgets a discarded input, and the feed never showed it.
        let discard = event
            .discard
            .as_deref()
            .filter(|_| event.persisted() && event.kind == ev_protocol::TYPE_DISCARD);
        let discarded = discard
            .and_then(|discard| {
                let mut queue = self.state.queue().iter();
                queue
                    .find(|input| input.id == discard.input)
                    .filter(|input| {
                        input.from != ev_protocol::INPUT_FROM_HUMAN_SHELL
                            || discard.reason != ev_protocol::HUMAN_SHELL_CONSUMED
                    })
            })
            .map(|input| {
                (
                    RecoveredInput {
                        text: input.text.clone(),
                        images: input.attachments.clone(),
                    },
                    input.compact,
                )
            });
        if event.persisted() {
            self.fold_record(event)?;
            self.shell_event(event);
            self.recorded_output.record(event);
        }
        self.planning = self.state.planning_enabled();
        self.settle_planning_receipt();
        match event.kind.as_str() {
            ev_protocol::TYPE_INPUT if event.persisted() => {
                if let Some(input) = &event.input {
                    self.input_recorded(input);
                }
            }
            "decision" => {
                if let Some(decision) = &event.decision {
                    self.deciding.take_if(|id| *id == decision.approval);
                    self.retry_decision
                        .take_if(|retry| retry.approval == decision.approval);
                }
            }
            _ => {}
        }
        self.streamed.apply(event);
        if event.persisted()
            && event.kind == TYPE_MESSAGE
            && let Some(message) = &event.message
        {
            if self.queued_here.remove(&message.input) {
                self.painted_prompt.queue_changed();
            }
            if self
                .queue_edit
                .take_if(|edit| *edit.id == *message.input)
                .is_some()
            {
                self.print("ev: the queued message was already delivered")?;
            }
        }
        let edited = discard.is_some_and(|d| {
            self.queue_edit
                .take_if(|edit| *edit.id == *d.input)
                .is_some()
        });
        let sent_here = discard.is_some_and(|d| self.queued_here.remove(&d.input));
        if sent_here {
            self.painted_prompt.queue_changed();
        }
        match (discard, discarded) {
            // its turn retires a compaction request as it starts compacting;
            // any other reason means it never ran.
            (Some(discard), Some((_, true)))
                if discard.reason == ev_protocol::COMPACT_REQUESTED =>
            {
                self.emit(feed::block(
                    " ",
                    "ev: compacting earlier messages for the model",
                ))?;
            }
            (Some(discard), Some((_, true))) => {
                let text = ev_protocol::COMPACT_LABEL;
                self.emit(feed::block(
                    " ",
                    &format!("ev: discarded {text:?}: {}", discard.reason),
                ))?;
            }
            (Some(discard), Some((text, false))) => {
                self.input_discarded(text, discard, sent_here, edited)?;
            }
            _ => {}
        }
        if event.kind == ev_protocol::TYPE_COMPACT {
            self.emit(feed::block(
                " ",
                "ev: earlier messages compacted for the model",
            ))?;
        }
        Ok(())
    }

    fn controls(&self) -> bool {
        !self.passive && self.controller == self.client.id()
    }

    fn refuse_passive_action(&mut self) -> Result<()> {
        if !std::mem::replace(&mut self.passive_hint_shown, true) {
            self.print(
                "ev: draft kept. To take control, detach and run ev resume without --observe.",
            )?;
        }
        Ok(())
    }

    fn observe_controller(&mut self, client: &str) {
        if self.live && self.reconnect == Reconnect::None {
            self.shell_control(client == self.client.id());
        }
        if client != self.controller {
            self.goal_confirmation = None;
            self.cancel_file_picker();
        }
        if client != self.client.id() {
            self.queue_edit = None;
        }
        client.clone_into(&mut self.controller);
    }

    fn go_live(&mut self, live: Option<&ev_protocol::Live>) -> Result<()> {
        self.display_history.live();
        self.reconnect = Reconnect::None;
        if let Some(live) = live {
            // a restarted server names no controller and takes anyone's action,
            // so an observer stays one, and does not act for whoever held control.
            if !live.controller.is_empty() {
                self.shell_control(live.controller == self.client.id());
                self.observe_controller(&live.controller);
            }
            self.activity.clone_from(&live.status.activity);
        }
        // a stream sends a live frame after each replay; the first one
        // shows what waits for an answer, and later events show the rest.
        let first = !std::mem::replace(&mut self.live, true);
        for line in self.replay.take(&self.session.id, &self.args) {
            self.print_block(&line)?;
        }
        if first {
            let question = self.question.as_ref().map(|q| &q.id);
            self.pending_reply
                .take_if(|p| Some(&p.answer.question) != question);
            let pending = self.approval.as_ref().map(|approval| &approval.id);
            self.deciding.take_if(|id| Some(&*id) != pending);
            self.retry_decision
                .take_if(|retry| Some(&retry.approval) != pending);
            if let Some(approval) = &self.approval {
                self.print_approval(approval)?;
            }
            self.print_question()?;
        }
        if let Some(input) = self.recover_after_replay.take()
            && self.controls()
            && self.can_restore_input()
        {
            self.restore_input(input);
        }
        if let Some(prompt) = self.initial.take() {
            let lineage = self.lineage.clone();
            let same = session_incarnation(&self.session).is_ok_and(|incarnation| {
                self.state.session.incarnation.as_deref() == Some(incarnation)
            });
            let ready = self.display_history.complete()
                && same
                && self.state.session.id == self.session.id
                && self.controls();
            let sent = if let (true, Some(lineage)) = (ready, lineage) {
                self.queue_message(
                    &prompt,
                    commands::Delivery::PlanQueue {
                        lineage,
                        expected_planning: self.state.planning_selected(),
                    },
                )?
            } else {
                false
            };
            if !sent {
                self.keep_initial_prompt(&prompt);
                self.print("ev: initial prompt was not sent; review it in the draft or history after checking the session and Plan mode")?;
            }
        }
        Ok(())
    }

    fn event(&mut self, event: Event) -> Result<()> {
        self.display_history.event(&event);
        self.apply_event(event)?;
        if self.display_history.finish() && !self.live {
            self.replay = replay::Replay::default();
        }
        Ok(())
    }

    fn apply_event(&mut self, event: Event) -> Result<()> {
        let previous_planning = self.planning;
        let previous_pending = self.state.planning_pending;
        self.apply_history(&event)?;
        match event.kind.as_str() {
            ev_protocol::TYPE_WORKSPACE_READY if event.persisted() => {
                if let Some(ready) = event.workspace_ready {
                    self.state.session.skills = ready.skills;
                }
            }
            TYPE_SETTINGS => {
                self.sent_provider = None;
            }
            ev_protocol::TYPE_GOAL if self.live && event.persisted() => {
                self.goal_changed(event.goal.as_deref())?;
            }
            TYPE_LIVE => self.go_live(event.live.as_deref())?,
            TYPE_TURN_START => {
                if !self.live {
                    self.replay.turn();
                }
                if let Some(start) = event.turn_start {
                    self.activity.clear();
                    self.turn = start.id;
                }
            }
            TYPE_TURN_END => self.turn_ended(event.turn_end.map(|end| *end))?,
            ev_protocol::TYPE_SHELL_LIFECYCLE => self.background_lifecycle(&event)?,
            TYPE_MESSAGE if event.persisted() => self.message(event.seq, event.message)?,
            ev_protocol::TYPE_CODEMODE_CALL | ev_protocol::TYPE_CODEMODE_RESULT
                if event.persisted() =>
            {
                self.nested(event)?;
            }
            TYPE_APPROVAL => {
                if let Some(approval) = event.approval {
                    if self.live {
                        self.deciding.take_if(|id| *id != approval.id);
                        self.retry_decision
                            .take_if(|retry| retry.approval != approval.id);
                        self.print_approval(&approval)?;
                    }
                    self.approval = Some(*approval);
                }
            }
            "decision" => {
                if let Some(approval) = self.approval.take()
                    && event.persisted()
                    && let Some(decision) = event.decision
                {
                    self.tools.decision(&approval, &decision);
                }
            }
            TYPE_QUESTION => self.pending_question(event.question.map(|question| *question))?,
            "answer" => {
                if let Some(answer) = &event.answer {
                    self.settle_reply(answer);
                }
                self.question = None;
                self.replies.clear();
            }
            TYPE_CONTROL => {
                if let Some(control) = event.control {
                    self.observe_controller(&control.client);
                }
                if self.live && !self.passive && self.controller != self.client.id() {
                    self.print(OBSERVING)?;
                }
            }
            ev_protocol::TYPE_CHILD_ACTIVITY => {
                self.child_event(event.child_activity.map(|activity| *activity))?;
            }
            "status" => {
                if let Some(status) = event.status {
                    self.activity = status.activity;
                }
            }
            "close" => {
                for line in self.replay.take(&self.session.id, &self.args) {
                    self.print_block(&line)?;
                }
                self.print("ev: session closed")?;
                self.closed = true;
                self.done = true;
            }
            _ => {}
        }
        if self.live && previous_planning != self.planning {
            self.print(if self.planning {
                "ev: plan mode on"
            } else {
                "ev: plan mode off"
            })?;
        } else if self.live && previous_pending != self.state.planning_pending {
            self.print(match self.state.planning_pending {
                Some(true) => "ev: Plan mode starts next turn",
                Some(false) => "ev: Plan mode ends after this turn",
                None => "ev: pending Plan mode change cancelled",
            })?;
        }
        Ok(())
    }

    fn child_event(&mut self, activity: Option<ev_protocol::ChildActivity>) -> Result<()> {
        if self.live
            && let Some(activity) = activity
        {
            if activity.failed {
                self.print_block(&feed::Block::new(
                    feed::Kind::Detail,
                    feed::block("!", &replay::child_activity(&activity)),
                ))?;
            } else {
                self.activity = replay::child_activity(&activity);
            }
        }
        Ok(())
    }

    fn release_planning_send(&mut self) -> Result<()> {
        self.settle_planning_receipt();
        if self.live
            && self.reconnect == Reconnect::None
            && !self.planning_waiting
            && let Some((receipt, enabled)) = &self.planning_receipt
            && let Some(text) = self.planning_send.take()
            && let Some(lineage) = receipt
                .lineage
                .clone()
                .filter(|id| self.lineage.as_ref() == Some(id))
            && self.controls()
            && !self.transition
            && self.approval.is_none()
            && self.question.is_none()
            && *self.draft == text
            && !self.has_images()
        {
            self.submit(
                &text,
                commands::Delivery::PlanQueue {
                    lineage,
                    expected_planning: *enabled,
                },
            )?;
        }
        self.settle_planning_receipt();
        Ok(())
    }

    fn settle_planning_receipt(&mut self) {
        if self
            .planning_receipt
            .as_ref()
            .is_some_and(|(receipt, _)| self.lineage.is_some() && receipt.lineage != self.lineage)
        {
            self.planning_receipt = None;
            self.planning_unconfirmed = true;
            self.planning_send = None;
        }
        if self.planning_send.is_none()
            && self.planning_receipt.as_ref().is_some_and(|(receipt, _)| {
                self.lineage.is_some()
                    && receipt.lineage == self.lineage
                    && self.state.last_seq >= receipt.seq
            })
        {
            self.planning_receipt = None;
        }
    }

    fn can_restore_input(&self) -> bool {
        !self.transition
            && self.draft.is_empty()
            && !self.has_images()
            && self.approval.is_none()
            && self.question.is_none()
    }

    fn restore_input(&mut self, input: RecoveredInput) {
        self.recover_draft(&commands::message_spelling(&input.text));
        self.draft.attachments = input.images;
    }

    fn input_discarded(
        &mut self,
        input: RecoveredInput,
        discard: &ev_protocol::Discard,
        sent_here: bool,
        edited: bool,
    ) -> Result<()> {
        let preview = replay::clip(&input.text, 16 << 10);
        self.emit(feed::block(
            " ",
            &format!("ev: discarded {preview:?}: {}", discard.reason),
        ))?;
        if !sent_here || !self.live {
            return Ok(());
        }
        if edited && (!self.can_restore_input() || self.reconnect != Reconnect::None) {
            self.withdrawn_edit = Some((discard.input.clone(), input));
            return self.print(&format!(
                "ev: draft kept; /queue edit {} restores the withdrawn message in this session",
                discard.input
            ));
        }
        if self.reconnect != Reconnect::None && !self.transition && self.draft.is_empty() {
            // the live frame identifies who controls the session after a gap.
            self.recover_after_replay.get_or_insert(input);
        } else if self.controls() && self.can_restore_input() {
            self.restore_input(input);
        }
        Ok(())
    }

    fn print_plan(&self, file: &ev_protocol::FileContent) -> Result<()> {
        let status = match self.state.planning.as_ref().filter(|p| p.enabled) {
            _ if file.content.len() > ev_protocol::MAX_GOAL_OBJECTIVE_BYTES => {
                "Plan preview shortened · shorten the saved plan to 16 KiB and present it again"
            }
            Some(plan) => match plan.proposal.as_ref() {
                Some(proposal) if proposal.version == file.version => {
                    "Presented plan · /plan implement"
                }
                Some(_) => "Plan changed since presentation · ask the model to present it again",
                None => "Draft plan · ask the model to present it when ready",
            },
            None => "Saved plan (Plan mode off)",
        };
        let path = crate::selection::single_line(&file.path);
        self.print_block(&feed::Block::new(
            feed::Kind::Report,
            format!("Plan file\n  {path}"),
        ))?;
        let (kind, body) = feed::assistant(&file.content, false);
        if body.is_empty() {
            return self.print("ev: the saved plan is empty");
        }
        self.print_block(&feed::Block::new(kind, body))?;
        // leave the saved revision's state visible after longer previews.
        self.print(status)
    }

    fn goal_changed(&self, change: Option<&ev_protocol::GoalChange>) -> Result<()> {
        let notice = match change.map(|change| change.action.as_str()) {
            Some(ev_protocol::GOAL_SET) => "goal started",
            Some(ev_protocol::GOAL_EDIT) => "goal updated",
            Some(ev_protocol::GOAL_PAUSE) => "goal paused",
            Some(ev_protocol::GOAL_RESUME) => "goal resumed",
            Some(ev_protocol::GOAL_CLEAR) => "goal cleared",
            Some(ev_protocol::GOAL_COMPLETE) => "goal complete",
            Some(ev_protocol::GOAL_BLOCK) => "goal blocked",
            Some(ev_protocol::GOAL_LIMIT) => "goal budget reached",
            Some(ev_protocol::GOAL_MILESTONE) => "goal milestone recorded",
            _ => return Ok(()),
        };
        self.print(&format!("ev: {notice}"))
    }

    fn pending_question(&mut self, question: Option<Question>) -> Result<()> {
        if let Some(question) = question {
            if question.questions.is_empty() {
                return self.print("ev: server sent an empty question");
            }
            if let Some(pending) = self
                .pending_reply
                .as_ref()
                .filter(|p| p.answer.question == question.id)
            {
                // a cursor reset can replay this question while its answer is unresolved.
                self.replies.clone_from(&pending.answer.answers);
                if pending.draft.is_none() {
                    self.replies.pop();
                }
            } else {
                self.replies.clear();
            }
            self.question = Some(question);
            if self.live {
                self.print_question()?;
            }
        }
        Ok(())
    }

    fn turn_ended(&mut self, ended: Option<ev_protocol::TurnEnd>) -> Result<()> {
        self.turn.clear();
        self.tools.clear();
        if self.live {
            self.deciding = None;
            self.retry_decision = None;
            self.pending_reply = None;
        }
        self.approval = None;
        self.question = None;
        if let Some(end) = ended.filter(|end| end.status != "done") {
            self.emit(feed::block(
                " ",
                &format!("ev: {}", replay::turn_outcome(&end)),
            ))?;
            if self.live && end.status == "interrupted" {
                self.report_shells();
            }
        }
        Ok(())
    }

    /// Says which shells an interrupt left running. The list only informs:
    /// the turn has ended whether or not it answers.
    fn report_shells(&self) {
        let report = self.reporter();
        self.action(Lane::Normal, move |client, id| {
            let shells = client.session(&id).map_or(0, |session| session.shells);
            if let Some(line) = crate::app::shells_left(shells, "/close") {
                report(Update::Print(line));
            }
            Ok(None)
        });
    }

    fn emit(&mut self, text: String) -> Result<()> {
        self.emit_block(feed::Block::new(feed::Kind::Detail, text))
    }

    fn emit_block(&mut self, block: feed::Block) -> Result<()> {
        if block.text.is_empty() {
            return Ok(());
        }
        self.display_history.block(&block);
        if self.live {
            self.print_block(&block)
        } else {
            self.replay.push_block(block);
            Ok(())
        }
    }

    /// Prints a code-mode program's nested call or result under its program.
    fn nested(&mut self, event: Event) -> Result<()> {
        let width = usize::from(self.columns()).saturating_sub(2);
        let text = if let Some(nested) = event.codemode_call {
            self.tools.start(&nested.parent, &nested.call, width)
        } else if let Some(result) = event.codemode_result {
            let mut outcome = compact::Outcome {
                id: &result.call,
                text: &result.text,
                failed: result.failed,
                interrupted: result.interrupted,
                skipped: false,
                facts: result.facts.as_deref(),
                run: result.run.as_ref(),
                ..Default::default()
            };
            let mut text = self.render_tool_result(&result.parent, &mut outcome, width, false);
            feed::attachments(&mut text, "", result.attachments.len());
            text
        } else {
            return Ok(());
        };
        self.emit(feed::nested(&text))
    }

    fn message(&mut self, seq: u64, message: Option<ev_protocol::Message>) -> Result<()> {
        self.last_message = seq;
        if let Some(message) = message {
            let width = usize::from(self.columns());
            let (kind, mut rendered) = if message.role == "tool" {
                let mut result = compact::Outcome {
                    id: &message.tool_call_id,
                    text: &message.text,
                    failed: message.failed,
                    interrupted: message.interrupted,
                    skipped: message.skipped,
                    facts: message.facts.as_deref(),
                    run: message.run.as_ref(),
                    ..Default::default()
                };
                if seq != 0 && message.human_shell {
                    self.recorded_output.result(&result);
                }
                (
                    feed::Kind::Detail,
                    self.render_tool_result("", &mut result, width, message.human_shell),
                )
            } else if message.role == "assistant" {
                feed::assistant(
                    &replay::unmark(&message.text, &message.marks),
                    message.phase == "commentary" && !message.interrupted && !message.human_shell,
                )
            } else {
                let receipt = self
                    .compact
                    .then(|| context_receipt(&message, &self.state.session.skills))
                    .flatten();
                let text = receipt.unwrap_or_else(|| {
                    if message.role != "user" || message.text.trim().is_empty() {
                        String::new()
                    } else {
                        replay::clip(&replay::unmark(&message.text, &message.marks), 16 << 10)
                    }
                });
                let text = text.trim_matches('\n');
                let generated = !message.mail.is_empty()
                    || !message.skill.is_empty()
                    || message.planning
                    || message.voice
                    || message.from.label().is_some()
                    || !message.delegation.is_empty();
                let (kind, symbol) = match message.role.as_str() {
                    "user" if generated => (
                        feed::Kind::Context,
                        if message.mail.is_empty() { "·" } else { "~" },
                    ),
                    "user" if !message.input.is_empty() => (feed::Kind::Submission, ">"),
                    "user" => (feed::Kind::User, ">"),
                    _ => (feed::Kind::Detail, " "),
                };
                (
                    kind,
                    if text.trim().is_empty() || message.role != "user" {
                        String::new()
                    } else {
                        feed::block(symbol, text)
                    },
                )
            };
            feed::attachments(&mut rendered, "  ", message.attachments.len());
            self.emit_block(feed::Block::new(kind, rendered))?;
            for call in message.tool_calls {
                let rendered = self.tools.start("", &call, width);
                self.emit(rendered)?;
            }
        }
        Ok(())
    }

    fn attention(&self, text: &str) -> Result<()> {
        self.print_block(&feed::Block::new(feed::Kind::Attention, text.to_owned()))
    }

    fn print_approval(&self, approval: &Approval) -> Result<()> {
        let mut text = format!("{} requests approval: {}", approval.tool, approval.effect);
        if self.tty && self.controls() {
            self.tools
                .append_proposal(&mut text, approval, usize::from(self.columns()));
        }
        self.attention(&text)
    }

    fn print_question(&self) -> Result<()> {
        let Some(question) = &self.question else {
            return Ok(());
        };
        if self.passive && question.questions.len() > 1 {
            let mut text = String::new();
            for (part, query) in question.questions.iter().enumerate() {
                let _ = writeln!(text, "{}. {}", part + 1, query.question);
            }
            self.attention(&text)?;
        } else if let Some(query) = question.questions.get(self.replies.len()) {
            self.attention(&replies::prompt(query, !self.passive, self.columns()))?;
        }
        Ok(())
    }

    fn watch_voice(&mut self, client: Client) {
        if self.voice_following {
            return;
        }
        self.voice_following = true;
        let sender = self.sender.clone();
        let stop = self.voice_stop.clone();
        std::thread::spawn(move || {
            let _ = client.follow_voice_until(&stop, |signal| {
                if matches!(
                    &signal,
                    ev_client::VoiceSignal::Frame(ev_client::VoiceFrame::Level { .. })
                ) {
                    return std::ops::ControlFlow::Continue(());
                }
                if sender
                    .send(Envelope {
                        generation: ANY_GENERATION,
                        update: Update::Voice(Box::new(signal)),
                    })
                    .is_err()
                {
                    std::ops::ControlFlow::Break(())
                } else {
                    std::ops::ControlFlow::Continue(())
                }
            });
            let _ = sender.send(Envelope {
                generation: ANY_GENERATION,
                update: Update::VoiceEnded,
            });
        });
    }
}

fn stdout_style(stdout: &io::StdoutLock<'_>) -> (usize, bool) {
    let columns = rustix::termios::tcgetwinsize(stdout)
        .ok()
        .map(|size| usize::from(size.ws_col))
        .filter(|width| *width != 0)
        .unwrap_or(80);
    let color = feed::colors(
        true,
        std::env::var_os("NO_COLOR").is_some(),
        std::env::var("TERM").ok().as_deref(),
    );
    (columns, color)
}

fn layout_control(ch: char) -> bool {
    matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn display_text(text: &str) -> String {
    display_text_with(text, |_| false)
}

fn display_text_with(text: &str, extra_control: impl Fn(char) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        if (character.is_control() && !matches!(character, '\n' | '\t'))
            || layout_control(character)
            || extra_control(character)
        {
            out.extend(character.escape_unicode());
        } else {
            out.push(character);
        }
    }
    out
}

impl Drop for Ui<'_> {
    fn drop(&mut self) {
        self.voice_stop.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests;
