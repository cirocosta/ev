//! The terminal owns input and display. Blocking requests report back through a queue.
mod compact;
mod editor;
mod feed;
mod replay;
mod replies;
mod requests;
mod stream;
mod voice;
use editor::Draft;
pub(crate) use replay::{child_activity, unmark};
use requests::{Completion, Failure, Lane, Requests};
use std::fmt::Write as _;
use std::io::{self, IsTerminal, Write};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

use crossterm::{
    cursor,
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event as TerminalEvent, KeyCode,
        KeyEvent, KeyEventKind, KeyModifiers,
    },
    execute, queue,
    terminal::{disable_raw_mode, enable_raw_mode},
};
use ev_client::{Client, Create, SessionInfo, Signal};
use ev_protocol::{
    Answer, Approval, Change, Decision, Event, GoalChange, Input, Question, Reply, TYPE_APPROVAL,
    TYPE_CONTROL, TYPE_LIVE, TYPE_MESSAGE, TYPE_QUESTION, TYPE_SESSION, TYPE_SETTINGS,
    TYPE_TURN_END, TYPE_TURN_START,
};

use crate::{
    Error, Result,
    app::{App, Located},
    args::Args,
};

const HELP: &str = "Keys: Enter sends and steers; Tab queues; Ctrl-J inserts a newline; Esc interrupts; Up/Down recall input; Ctrl-C clears; Ctrl-D on an empty draft detaches; Ctrl-Z suspends.\nCommands: /new, /resume [ID], /close, /provider [NAME [MODEL]], /model [ID], /effort [LEVEL], /fork [PROMPT], /plan [on|off], /goal OBJECTIVE|pause|resume|clear, /voice [status|mute|unmute|off], /quit, /help\nOmit arguments to /provider, /model, or /effort to show the current setting.";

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
    Terminal(TerminalEvent),
    ReadFailed(io::Error),
    Follow(Signal),
    Finished(Completion),
    Located(Box<Located>),
    Print(String),
    Closed,
    Voice(Box<ev_client::VoiceSignal>),
    WatchVoice(Client),
    VoiceEnded,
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
/// The least time between paints for changes that leave the transcript
/// and the draft alone, such as streamed text; others paint at once.
const FRAME: Duration = Duration::from_millis(16);

/// What a handled update asks of the composer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Paint {
    Unchanged,
    Soon,
    Now,
}

/// Paces composer paints so fast streamed text paints once a frame.
#[derive(Default)]
struct Pacer {
    painted: Option<Instant>,
    due: Option<Instant>,
}
impl Pacer {
    /// How long the loop may wait for updates before a paint is due.
    fn wait(&self, now: Instant) -> Option<Duration> {
        self.due.map(|due| due.saturating_duration_since(now))
    }
    /// Reports whether to paint at `now` after `paint`.
    fn paint(&mut self, paint: Paint, now: Instant) -> bool {
        let due = match paint {
            Paint::Unchanged => match self.due {
                Some(due) => due,
                None => return false,
            },
            Paint::Soon => self
                .due
                .unwrap_or_else(|| self.painted.map_or(now, |painted| painted + FRAME)),
            Paint::Now => now,
        };
        if due > now {
            self.due = Some(due);
            return false;
        }
        self.painted = Some(now);
        self.due = None;
        true
    }
}
/// How long the terminal reader waits between checks that it should stop.
const READ_POLL: Duration = Duration::from_millis(40);

/// Reads terminal input on its own thread into the update queue, so the
/// loop wakes for whichever of input and updates arrives first.
struct Reader {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Reader {
    fn start(sender: mpsc::SyncSender<Envelope>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = std::thread::spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                let update = match event::poll(READ_POLL) {
                    Ok(false) => continue,
                    Ok(true) => event::read().map_or_else(Update::ReadFailed, Update::Terminal),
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

#[allow(clippy::struct_excessive_bools)] // independent display, lifecycle, and watcher state.
struct Ui<'a> {
    app: &'a App,
    client: Client,
    session: SessionInfo,
    args: Args,
    draft: Draft,
    history: Vec<String>,
    recalled: usize,
    saved_draft: String,
    approval: Option<Approval>,
    question: Option<Question>,
    replies: Vec<Reply>,
    turn: String,
    goal: String,
    planning: bool,
    settings: ev_protocol::Settings,
    streamed: ev_protocol::Streamed,
    last_message: u64,
    fork_attempt: Option<ForkAttempt>,
    initial: Option<String>,
    live: bool,
    done: bool,
    generation: u64,
    stream: stream::Stream,
    sender: mpsc::SyncSender<Envelope>,
    requests: Requests,
    current_generation: Arc<AtomicU64>,
    controller: String,
    state: ev_protocol::State,
    retry_input: Option<Input>,
    transition: bool,
    retry_decision: Option<RetryDraft>,
    retry_reply: Option<RetryDraft>,
    replay: replay::Replay,
    activity: String,
    voice: voice::View,
    voice_following: bool,
    voice_stop: Arc<AtomicBool>,
    output: io::Stdout,
    tty: bool,
    color: bool,
    // held open so each paint measures the width without reopening it.
    window: Option<std::fs::File>,
    // without a terminal crossterm asks tput, a process per question.
    fallback_columns: std::cell::OnceCell<u16>,
    composer: std::cell::RefCell<Option<editor::Footprint>>,
    tools: compact::Tools,
    grouping: std::cell::RefCell<feed::Grouping>,
    compact: bool,
}

/// A failed decision or reply, kept until its acknowledgement arrives.
struct RetryDraft {
    /// The approval or question it answers.
    target: String,
    draft: String,
}

#[derive(Clone)]
struct ForkAttempt {
    source: String,
    target: String,
    seq: u64,
    input: Input,
}

/// Where a session works: its directory, or for a pod session the pod,
/// since the directory there is a copy only the pod changes.
fn place(session: &SessionInfo) -> String {
    session
        .pod
        .as_ref()
        .map_or_else(|| session.cwd.clone(), ev_protocol::SessionPod::place)
}

pub fn run(
    app: &App,
    client: Client,
    session: SessionInfo,
    args: Args,
    prompt: String,
) -> Result<()> {
    client.claim(&session.id)?;
    let raw = Raw::enter()?;
    let (sender, receiver) = mpsc::sync_channel(64);
    let reader = Reader::start(sender.clone());
    let mut ui = Ui::new(app, client, session, args, prompt, sender);
    ui.print(&format!(
        "ev session {} | {}\n/help lists commands; Ctrl-D detaches",
        ui.session.id,
        place(&ui.session)
    ))?;
    ui.follow();
    if app.local_client(&ui.client) {
        ui.watch_voice(app.paths.client(&app.id));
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

    let _ = ui.print("");
    drop(receiver);
    drop(reader);
    drop(raw);
    result
}

impl<'a> Ui<'a> {
    fn new(
        app: &'a App,
        client: Client,
        session: SessionInfo,
        args: Args,
        prompt: String,
        sender: mpsc::SyncSender<Envelope>,
    ) -> Self {
        let current_generation = Arc::new(AtomicU64::new(0));
        let requests = Requests::new(sender.clone(), current_generation.clone());
        let stream = stream::Stream::new(sender.clone());
        let controller = client.id().to_owned();
        let tty = io::stdout().is_terminal();
        let compact = !args.has("compact") || args.flag("compact");
        Self {
            app,
            client,
            turn: session.turn.clone(),
            goal: session
                .goal
                .as_ref()
                .map_or(String::new(), |goal| goal.id.clone()),
            session,
            args,
            draft: Draft::default(),
            history: Vec::new(),
            recalled: 0,
            saved_draft: String::new(),
            approval: None,
            question: None,
            replies: Vec::new(),
            planning: false,
            settings: ev_protocol::Settings::default(),
            streamed: ev_protocol::Streamed::default(),
            last_message: 0,
            fork_attempt: None,
            initial: (!prompt.trim().is_empty()).then_some(prompt),
            live: false,
            done: false,
            generation: 0,
            stream,
            sender,
            requests,
            current_generation,
            controller,
            state: ev_protocol::State::default(),
            retry_input: None,
            transition: false,
            retry_decision: None,
            retry_reply: None,
            replay: replay::Replay::default(),
            activity: String::new(),
            voice: voice::View::default(),
            voice_following: false,
            voice_stop: Arc::new(AtomicBool::new(false)),
            output: io::stdout(),
            tty,
            color: feed::colors(
                tty,
                std::env::var_os("NO_COLOR").is_some(),
                std::env::var("TERM").ok().as_deref(),
            ),
            // the controlling terminal answers even when stdout is redirected.
            window: std::fs::File::open("/dev/tty").ok(),
            fallback_columns: std::cell::OnceCell::new(),
            composer: std::cell::RefCell::new(None),
            tools: compact::Tools::new(compact),
            grouping: std::cell::RefCell::new(feed::Grouping::default()),
            compact,
        }
    }

    fn color(&self) -> bool {
        self.color
    }

    /// The terminal width, as `crossterm::terminal::size` measures it.
    fn columns(&self) -> u16 {
        self.window
            .as_ref()
            .and_then(|window| rustix::termios::tcgetwinsize(window).ok())
            .map_or_else(
                || {
                    *self.fallback_columns.get_or_init(|| {
                        crossterm::terminal::size().map_or(80, |(columns, _)| columns)
                    })
                },
                |size| size.ws_col,
            )
    }

    fn print(&self, text: &str) -> Result<()> {
        self.print_block(&feed::Block::new(
            feed::Kind::Detail,
            feed::block(" ", text.trim_matches('\n')),
        ))
    }

    fn print_block(&self, block: &feed::Block) -> Result<()> {
        let text = self.grouping.borrow_mut().append(block, self.color());
        let mut out = self.output.lock();
        if self.tty {
            self.erase_composer(&mut out)?;
            write!(out, "{}\r\n", text.replace('\n', "\r\n"))?;
        } else {
            writeln!(out, "{text}")?;
        }
        out.flush()?;
        Ok(())
    }

    fn erase_composer(&self, out: &mut impl Write) -> io::Result<()> {
        if let Some(previous) = self.composer.take() {
            let up = previous.rows_above_cursor(usize::from(self.columns()));
            write!(out, "\r")?;
            if up > 0 {
                queue!(out, cursor::MoveUp(u16::try_from(up).unwrap_or(u16::MAX)))?;
            }
            // only the composer and its reflowed tail lie below this anchor.
            write!(out, "\x1b[J")?;
        }
        Ok(())
    }

    fn redraw(&self) -> Result<()> {
        let mut out = self.output.lock();
        let prompt = if self.approval.is_some() {
            "approve [y/N]> "
        } else if self.question.is_some() {
            "answer> "
        } else {
            "> "
        };
        let columns = self.columns();
        let mut preview = stream_preview(&self.streamed.text);
        if preview.is_empty() && self.voice.here(&self.session.id) && !self.voice.partial.is_empty()
        {
            preview = stream_preview(&self.voice.partial);
        }
        if preview.is_empty() {
            let mut parts = Vec::new();
            if self.controller != self.client.id() {
                parts.push("observing".to_owned());
            }
            if !self.activity.is_empty() && !self.turn.is_empty() {
                parts.push(self.activity.clone());
            }
            if !self.state.queue().is_empty() {
                parts.push(format!("{} queued", self.state.queue().len()));
            }
            let children = self
                .state
                .delegations
                .iter()
                .filter(|child| !child.paused && !child.terminal())
                .count();
            if children > 0 {
                parts.push(format!("{children} background children"));
            }
            if self.voice.here(&self.session.id) {
                parts.push(self.voice.status(&self.session.id));
            }
            if self.planning {
                parts.push("planning".into());
            }
            if let Some(goal) = &self.state.goal {
                parts.push(format!("goal {}", goal.status));
            }
            if !parts.is_empty() {
                preview = format!("[{}] ", display_text(&parts.join("; ")));
            }
        }
        if !self.tty {
            return Ok(());
        }
        self.erase_composer(&mut out)?;
        let layout = editor::Layout::new(&self.draft, prompt, &preview, usize::from(columns));
        if !layout.status.is_empty() {
            write!(
                out,
                "\r\n{}\r\n",
                feed::paint(&layout.status, "90", self.color()),
            )?;
        }
        write!(
            out,
            "\r\n{}{}",
            feed::paint(&layout.prompt, "36", self.color()),
            layout.draft,
        )?;
        if layout.after > 0 {
            queue!(
                out,
                cursor::MoveLeft(u16::try_from(layout.after).unwrap_or(u16::MAX))
            )?;
        }
        self.composer
            .replace(Some(layout.footprint(usize::from(columns))));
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
            .enqueue(self.generation, lane, failure, move || {
                let session = action(client.clone(), id)?;
                if let Some(session) = &session {
                    client.claim(&session.id)?;
                }
                Ok(session)
            })
    }
    fn action(
        &self,
        action: impl FnOnce(Client, String) -> Result<Option<SessionInfo>> + Send + 'static,
    ) {
        if self
            .schedule(Lane::Normal, Failure::Report, action)
            .is_err()
        {
            let _ = self.print("ev: request queue is full; wait for pending work");
        }
    }
    fn control(
        &self,
        action: impl FnOnce(Client, String) -> Result<Option<SessionInfo>> + Send + 'static,
    ) {
        if self
            .schedule(Lane::Urgent, Failure::Report, action)
            .is_err()
        {
            let _ = self.print("ev: control queue is full; wait for pending work");
        }
    }
    fn failed(&mut self, error: &Error, failure: Failure) -> Result<()> {
        self.print(&format!("ev: {error}"))?;
        if matches!(&error,Error::Client(error) if error.code()==Some("not_controller")) {
            self.controller.clear();
        }
        match failure {
            Failure::Transition => self.transition = false,
            Failure::Fork(refused) => {
                self.transition = false;
                // a later /fork may start anew: an earlier try's fork would
                // have been returned again, not refused.
                if refused.load(std::sync::atomic::Ordering::Acquire) {
                    self.fork_attempt = None;
                }
            }
            Failure::Input(input) if !self.state.seen(&input.id) => {
                if self.draft.is_empty() {
                    self.draft.set(&input.text);
                }
                self.retry_input = Some(*input);
            }
            Failure::Decision { approval, draft }
                if self
                    .approval
                    .as_ref()
                    .is_some_and(|pending| pending.id == approval) =>
            {
                if self.draft.is_empty() {
                    self.draft.set(&draft);
                }
                self.retry_decision = Some(RetryDraft {
                    target: approval,
                    draft,
                });
            }
            Failure::Reply { question, draft }
                if self
                    .question
                    .as_ref()
                    .is_some_and(|pending| pending.id == question) =>
            {
                self.replies.pop();
                if self.draft.is_empty() {
                    self.draft.set(&draft);
                }
                self.retry_reply = Some(RetryDraft {
                    target: question,
                    draft,
                });
                self.print_question()?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Handles `first` and the envelopes already queued behind it, at most
    /// `BATCH`, and reports what the composer needs.
    fn batch(&mut self, first: Envelope, queue: &mpsc::Receiver<Envelope>) -> Result<Paint> {
        let mut paint = self.receive(first)?;
        for _ in 1..BATCH {
            if self.done {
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

    fn update(&mut self, update: Update) -> Result<Paint> {
        match update {
            Update::Terminal(TerminalEvent::Key(key)) if key.kind != KeyEventKind::Release => {
                self.key(key)?;
                return Ok(Paint::Now);
            }
            Update::Terminal(TerminalEvent::Paste(text)) => {
                self.draft.insert(&text);
                return Ok(Paint::Now);
            }
            Update::Terminal(TerminalEvent::Resize(_, _)) => return Ok(Paint::Now),
            Update::Terminal(_) | Update::Follow(Signal::Connected | Signal::KeepAlive) => {
                return Ok(Paint::Unchanged);
            }
            Update::ReadFailed(error) => return Err(error.into()),
            Update::Print(text) => self.print(&text)?,
            Update::Closed => self.done = true,
            Update::WatchVoice(client) => self.watch_voice(client),
            Update::VoiceEnded => self.voice_following = false,
            Update::Voice(signal) => match *signal {
                ev_client::VoiceSignal::Frame(frame) => {
                    if let Some(line) = self.voice.apply(frame, &self.session.id) {
                        self.print(&format!("ev: {line}"))?;
                    }
                }
                ev_client::VoiceSignal::Lost(error) => {
                    self.print(&format!("ev: voice reconnecting: {error}"))?;
                }
            },
            Update::Finished(Completion {
                result: Err(error),
                failure,
            }) => self.failed(&error, failure)?,
            Update::Finished(Completion {
                result: Ok(Some(session)),
                ..
            }) => self.switch(*session)?,
            Update::Finished(Completion {
                result: Ok(None), ..
            }) => {}
            Update::Located(target) => {
                let Located {
                    client,
                    session,
                    machine,
                } = *target;
                self.client = client;
                self.args.set_remote(machine);
                self.switch(session)?;
            }
            Update::Follow(Signal::Event(event)) => self.event(*event)?,
            Update::Follow(Signal::Lost(error)) => {
                self.print(&format!("ev: disconnected; reconnecting: {error}"))?;
            }
            Update::Follow(Signal::Unreadable(seq, error)) => {
                self.state.skip(seq);
                self.print(&format!("ev: unreadable event {seq}: {error}"))?;
            }
            Update::Follow(Signal::Reset) => {
                self.live = false;
                self.last_message = 0;
                self.tools.clear();
                self.replay = replay::Replay::default();
                self.grouping.replace(feed::Grouping::default());
                self.state = ev_protocol::State::default();
                self.approval = None;
                self.question = None;
                self.replies.clear();
                self.print("ev: history cursor reset; replaying")?;
            }
        }
        Ok(Paint::Soon)
    }

    fn switch(&mut self, session: SessionInfo) -> Result<()> {
        if self
            .fork_attempt
            .as_ref()
            .is_some_and(|attempt| attempt.target == session.id)
        {
            self.fork_attempt = None;
        }
        self.transition = false;
        self.retry_decision = None;
        self.retry_reply = None;
        self.generation += 1;
        self.current_generation
            .store(self.generation, Ordering::Release);
        self.state = ev_protocol::State::default();
        self.replay = replay::Replay::default();
        self.grouping.replace(feed::Grouping::default());
        self.retry_input = None;
        self.controller = self.client.id().to_owned();
        self.turn.clone_from(&session.turn);
        self.goal = session
            .goal
            .as_ref()
            .map_or(String::new(), |goal| goal.id.clone());
        self.session = session;
        self.approval = None;
        self.question = None;
        self.replies.clear();
        self.last_message = 0;
        self.tools.clear();
        self.settings = ev_protocol::Settings::default();
        self.streamed = ev_protocol::Streamed::default();
        self.live = false;
        self.print(&format!(
            "ev session {} | {}",
            self.session.id,
            place(&self.session)
        ))?;
        self.follow();
        Ok(())
    }

    fn apply_history(&mut self, event: &Event) -> Result<()> {
        if event.persisted() {
            self.state
                .apply(event)
                .map_err(|error| Error::Message(format!("invalid session history: {error}")))?;
        }
        if event.kind == "input"
            && event.input.as_ref().is_some_and(|input| {
                self.retry_input
                    .as_ref()
                    .is_some_and(|retry| retry.id == input.id)
            })
        {
            if self
                .retry_input
                .as_ref()
                .is_some_and(|input| input.text == *self.draft)
            {
                self.draft.clear();
            }
            self.retry_input = None;
        }
        if event.kind == "decision"
            && event.decision.as_ref().is_some_and(|decision| {
                self.retry_decision
                    .as_ref()
                    .is_some_and(|retry| retry.target == decision.approval)
            })
            && let Some(retry) = self.retry_decision.take()
            && retry.draft == *self.draft
        {
            self.draft.clear();
        }
        if event.kind == "answer"
            && event.answer.as_ref().is_some_and(|answer| {
                self.retry_reply
                    .as_ref()
                    .is_some_and(|retry| retry.target == answer.question)
            })
            && let Some(retry) = self.retry_reply.take()
            && retry.draft == *self.draft
        {
            self.draft.clear();
        }
        self.streamed.apply(event);
        Ok(())
    }

    fn go_live(&mut self, live: Option<&ev_protocol::Live>) -> Result<()> {
        if let Some(live) = live {
            self.controller.clone_from(&live.controller);
            self.activity.clone_from(&live.status.activity);
        }
        // a stream sends a live frame after each replay; the first one
        // shows what waits for an answer, and later events show the rest.
        let first = !std::mem::replace(&mut self.live, true);
        for line in self.replay.take(&self.session.id) {
            self.print_block(&line)?;
        }
        if first {
            if let Some(approval) = &self.approval {
                self.print(&format!(
                    "{} requests approval: {}",
                    approval.tool, approval.effect
                ))?;
            }
            self.print_question()?;
        }
        if let Some(prompt) = self.initial.take() {
            self.submit(&prompt, "queue")?;
        }
        Ok(())
    }

    fn event(&mut self, event: Event) -> Result<()> {
        self.apply_history(&event)?;
        match event.kind.as_str() {
            TYPE_SESSION => {
                if let Some(session) = event.session {
                    self.settings = session.settings;
                }
            }
            TYPE_SETTINGS => {
                if let Some(change) = event.settings {
                    if !change.provider.is_empty() {
                        self.settings.provider = change.provider;
                    }
                    if !change.model.is_empty() {
                        self.settings.model = change.model;
                    }
                    if !change.effort.is_empty() {
                        self.settings.effort = change.effort;
                    }
                }
            }
            TYPE_LIVE => self.go_live(event.live.as_ref())?,
            TYPE_TURN_START => {
                if !self.live {
                    self.replay.turn();
                }
                if let Some(start) = event.turn_start {
                    self.turn = start.id;
                }
            }
            TYPE_TURN_END => self.turn_ended(event.turn_end)?,
            TYPE_MESSAGE => self.message(event.seq, event.message)?,
            ev_protocol::TYPE_CODEMODE_CALL | ev_protocol::TYPE_CODEMODE_RESULT => {
                self.nested(event)?;
            }
            TYPE_APPROVAL => {
                if let Some(approval) = event.approval {
                    if self.live {
                        self.print(&format!(
                            "{} requests approval: {}",
                            approval.tool, approval.effect
                        ))?;
                    }
                    self.approval = Some(*approval);
                }
            }
            "decision" => self.approval = None,
            TYPE_QUESTION => self.pending_question(event.question.map(|question| *question))?,
            "answer" => {
                self.question = None;
                self.replies.clear();
            }
            TYPE_CONTROL => {
                if let Some(control) = event.control {
                    self.controller = control.client;
                }
                if self.live && self.controller != self.client.id() {
                    self.print("ev: another client controls this session; Enter takes control and keeps the draft")?;
                }
            }
            ev_protocol::TYPE_CHILD_ACTIVITY => {
                if self.live
                    && let Some(activity) = event.child_activity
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
            }
            "status" => {
                if let Some(status) = event.status {
                    self.activity = status.activity;
                }
            }
            "planning" => {
                if let Some(planning) = event.planning {
                    self.planning = planning.enabled;
                }
            }
            "goal" => {
                if let Some(goal) = event.goal
                    && !goal.id.is_empty()
                {
                    self.goal = goal.id;
                }
            }
            "close" => {
                for line in self.replay.take(&self.session.id) {
                    self.print_block(&line)?;
                }
                self.print("ev: session closed")?;
                self.done = true;
            }
            _ => {}
        }
        Ok(())
    }

    fn pending_question(&mut self, question: Option<Question>) -> Result<()> {
        if let Some(question) = question {
            if question.questions.is_empty() {
                return self.print("ev: server sent an empty question");
            }
            self.question = Some(question);
            self.replies.clear();
            if self.live {
                self.print_question()?;
            }
        }
        Ok(())
    }

    fn turn_ended(&mut self, ended: Option<ev_protocol::TurnEnd>) -> Result<()> {
        self.turn.clear();
        self.approval = None;
        self.question = None;
        if let Some(end) = ended.filter(|end| end.status != "done") {
            self.emit(feed::block(
                " ",
                &format!(
                    "ev: turn {}{}",
                    end.status,
                    if end.error.is_empty() {
                        String::new()
                    } else {
                        format!(": {}", end.error)
                    }
                ),
            ))?;
        }
        Ok(())
    }

    fn emit(&mut self, text: String) -> Result<()> {
        self.emit_block(feed::Block::new(feed::Kind::Detail, text))
    }

    fn emit_block(&mut self, block: feed::Block) -> Result<()> {
        if block.text.is_empty() {
            return Ok(());
        }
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
            let mut text = self.tools.finish(
                &result.parent,
                compact::Outcome {
                    id: &result.call,
                    text: &result.text,
                    failed: result.failed,
                    interrupted: result.interrupted,
                    skipped: false,
                    facts: result.facts.as_deref(),
                    run: result.run.as_ref(),
                },
                width,
            );
            if !result.attachments.is_empty() {
                if !text.is_empty() {
                    text.push('\n');
                }
                let _ = write!(text, "[{} recorded attachments]", result.attachments.len());
            }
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
                (
                    feed::Kind::Detail,
                    self.tools.finish(
                        "",
                        compact::Outcome {
                            id: &message.tool_call_id,
                            text: &message.text,
                            failed: message.failed,
                            interrupted: message.interrupted,
                            skipped: message.skipped,
                            facts: message.facts.as_deref(),
                            run: message.run.as_ref(),
                        },
                        width,
                    ),
                )
            } else {
                // compact memory is typed context, even when its body is empty.
                // do not inspect or unmark the hidden notes.
                let receipt = message
                    .memory
                    .as_ref()
                    .filter(|_| self.compact)
                    .map(|recall| {
                        let mut receipt = format!("memory: {} recalled", recall.facts.len());
                        if !recall.forgotten.is_empty() {
                            let _ = write!(receipt, " | {} forgotten", recall.forgotten.len());
                        }
                        if recall.more > 0 {
                            let _ = write!(receipt, " | {} more available", recall.more);
                        }
                        receipt
                    });
                let text = receipt.unwrap_or_else(|| {
                    if !matches!(message.role.as_str(), "user" | "assistant")
                        || message.text.trim().is_empty()
                    {
                        String::new()
                    } else {
                        replay::clip(&replay::unmark(&message.text, &message.marks), 16 << 10)
                    }
                });
                let text = text.trim_matches('\n');
                let generated = message.memory.is_some()
                    || !message.mail.is_empty()
                    || !message.skill.is_empty()
                    || message.planning
                    || message.voice
                    || !message.delegation.is_empty();
                let (kind, symbol) = match message.role.as_str() {
                    "user" if generated => (
                        feed::Kind::Context,
                        if message.mail.is_empty() { "·" } else { "~" },
                    ),
                    "user" if !message.input.is_empty() => (feed::Kind::Submission, ">"),
                    "user" => (feed::Kind::User, ">"),
                    "assistant" => (feed::Kind::Assistant, " "),
                    _ => (feed::Kind::Detail, " "),
                };
                (
                    kind,
                    if text.trim().is_empty()
                        || !matches!(message.role.as_str(), "user" | "assistant")
                    {
                        String::new()
                    } else {
                        feed::block(symbol, text)
                    },
                )
            };
            if !message.attachments.is_empty() {
                if !rendered.is_empty() {
                    rendered.push('\n');
                }
                let _ = write!(
                    rendered,
                    "  [{} recorded attachments]",
                    message.attachments.len()
                );
            }
            self.emit_block(feed::Block::new(kind, rendered))?;
            for call in message.tool_calls {
                let rendered = self.tools.start("", &call, width);
                self.emit(rendered)?;
            }
        }
        Ok(())
    }

    fn print_question(&self) -> Result<()> {
        if let Some(question) = self
            .question
            .as_ref()
            .and_then(|question| question.questions.get(self.replies.len()))
        {
            self.print(&question.question)?;
            for (index, option) in question.options.iter().enumerate() {
                self.print(&format!(
                    "{}. {}{}",
                    index + 1,
                    option.title,
                    if option.recommended {
                        " (recommended)"
                    } else {
                        ""
                    }
                ))?;
            }
            if question.multiple {
                self.print(
                    "Enter option numbers separated by commas, or answer in your own words.",
                )?;
            }
        }
        Ok(())
    }

    fn key(&mut self, key: KeyEvent) -> Result<()> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('d') if ctrl && self.draft.is_empty() => self.done = true,
            KeyCode::Char('c') if ctrl => {
                if self.draft.is_empty() {
                    self.done = true;
                } else {
                    self.draft.clear();
                }
                self.recalled = self.history.len();
            }
            KeyCode::Char('z') if ctrl => {
                self.print("")?;
                // the shell would wrap pastes in markers while this is stopped.
                execute!(io::stdout(), DisableBracketedPaste)?;
                disable_raw_mode()?;
                rustix::process::kill_process(
                    rustix::process::getpid(),
                    rustix::process::Signal::TSTP,
                )
                .map_err(std::io::Error::from)?;
                enable_raw_mode()?;
                execute!(io::stdout(), EnableBracketedPaste)?;
            }
            KeyCode::Char('l') if ctrl => {}
            KeyCode::Esc => self.interrupt(),
            KeyCode::Up => {
                if self.recalled == self.history.len() {
                    self.saved_draft = self.draft.to_string();
                }
                if self.recalled > 0 {
                    self.recalled -= 1;
                    self.draft.set(&self.history[self.recalled]);
                }
            }
            KeyCode::Down => {
                if self.recalled < self.history.len() {
                    self.recalled += 1;
                    self.draft
                        .set(self.history.get(self.recalled).unwrap_or(&self.saved_draft));
                }
            }
            KeyCode::Enter
                if key
                    .modifiers
                    .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) =>
            {
                self.draft.edit(key);
            }
            KeyCode::Enter | KeyCode::Tab => {
                let text = self.draft.to_string();
                if !text.trim().is_empty() || self.approval.is_some() || self.question.is_some() {
                    self.send_line(
                        text,
                        if key.code == KeyCode::Tab {
                            "queue"
                        } else {
                            "steer"
                        },
                    )?;
                }
            }
            _ => {
                self.draft.edit(key);
            }
        }
        Ok(())
    }

    fn interrupt(&self) {
        if self.controller != self.client.id() {
            let _ = self.print("ev: another client controls this session; Enter takes control");
            return;
        }
        if let Some(approval) = &self.approval {
            let decision = Decision {
                approval: approval.id.clone(),
                approved: false,
                ..Decision::default()
            };
            self.control(move |client, id| {
                client.decide(&id, &decision)?;
                Ok(None)
            });
        } else if !self.turn.is_empty() || self.state.can_stop() {
            let turn = self.turn.clone();
            self.control(move |client, id| {
                client.interrupt(&id, &turn)?;
                Ok(None)
            });
        }
    }

    fn remember(&mut self, text: &str) {
        if !text.is_empty() && self.history.last().is_none_or(|last| last != text) {
            self.history.push(text.to_owned());
            if self.history.len() > 100 {
                self.history.remove(0);
            }
        }
        self.recalled = self.history.len();
    }

    fn submit(&mut self, text: &str, mode: &str) -> Result<()> {
        let input = match self.retry_input.as_ref().filter(|retry| retry.text == text) {
            Some(retry) => retry.clone(),
            None => Input {
                id: ev_client::new_input_id(),
                mode: mode.into(),
                text: text.to_owned(),
                ..Input::default()
            },
        };
        let request = input.clone();
        let failure = Failure::Input(Box::new(input));
        match self.schedule(Lane::Normal, failure, move |client, id| {
            client.submit(&id, &request)?;
            Ok(None)
        }) {
            Ok(()) => {
                self.draft.clear();
                self.remember(text);
            }
            Err(failure) => self.failed(
                &Error::Message("request queue is full; draft kept".into()),
                failure,
            )?,
        }
        Ok(())
    }

    fn send_line(&mut self, text: String, mode: &str) -> Result<()> {
        if self.transition {
            return self
                .print("ev: changing sessions; your draft is kept until the target is confirmed");
        }
        if !self.live {
            return self.print("ev: waiting for session replay; draft kept");
        }
        let mut words = text.split_whitespace();
        let command = words.next();
        let local_command = matches!(
            command,
            Some("/model" | "/provider" | "/effort" | "/help" | "/quit" | "/exit")
        ) && words.next().is_none();
        if command == Some("/fork")
            || local_command && self.approval.is_none() && self.question.is_none()
        {
            self.command(&text)?;
            self.draft.clear();
            self.remember(&text);
            return Ok(());
        }
        if self.controller != self.client.id() {
            self.control(move |client, id| {
                client.claim(&id)?;
                Ok(None)
            });
            return self.print("ev: taking control; press Enter again to send the draft");
        }
        if let Some(approval) = &self.approval {
            let Some(approved) = replies::approval(&text) else {
                return self.print("ev: answer approval with y or n; your draft is kept");
            };
            let decision = Decision {
                approval: approval.id.clone(),
                approved,
                ..Decision::default()
            };
            let failure = Failure::Decision {
                approval: decision.approval.clone(),
                draft: text,
            };
            match self.schedule(Lane::Urgent, failure, move |client, id| {
                client.decide(&id, &decision)?;
                Ok(None)
            }) {
                Ok(()) => self.draft.clear(),
                Err(failure) => self.failed(
                    &Error::Message("control queue is full; decision kept".into()),
                    failure,
                )?,
            }
            return Ok(());
        }
        if let Some(question) = &self.question {
            let Some(query) = question.questions.get(self.replies.len()) else {
                return self.print("ev: waiting for the answer acknowledgement; draft kept");
            };
            let reply = match replies::parse(query, &text) {
                Ok(reply) => reply,
                Err(error) => return self.print(&format!("ev: {error}; your draft is kept")),
            };
            let id = question.id.clone();
            let count = question.questions.len();
            self.replies.push(reply);
            self.draft.clear();
            if self.replies.len() < count {
                return self.print_question();
            }
            let answer = Answer {
                question: id.clone(),
                answers: self.replies.clone(),
                ..Answer::default()
            };
            if let Err(failure) = self.schedule(
                Lane::Urgent,
                Failure::Reply {
                    question: id,
                    draft: text,
                },
                move |client, id| {
                    client.answer(&id, &answer)?;
                    Ok(None)
                },
            ) {
                self.failed(
                    &Error::Message("control queue is full; reply kept".into()),
                    failure,
                )?;
            }
            return Ok(());
        }
        if text.starts_with('/') {
            self.command(&text)?;
            self.draft.clear();
            self.remember(&text);
            Ok(())
        } else {
            self.submit(&text, if self.turn.is_empty() { "queue" } else { mode })
        }
    }

    fn configure(&self, words: &[&str]) -> Result<()> {
        let change = match words {
            [command @ ("/model" | "/effort" | "/provider")] => {
                let (value, unset) = match *command {
                    "/model" => (&self.settings.model, "unknown (not yet known)"),
                    "/effort" => (&self.settings.effort, "provider default"),
                    // an empty recorded provider is the legacy Codex provider.
                    _ => (&self.settings.provider, "codex"),
                };
                let value = if value.is_empty() { unset } else { value };
                return self.print(&format!("ev: {}: {value}", &command[1..]));
            }
            ["/model", model] => Change {
                model: (*model).to_owned(),
                ..Change::default()
            },
            ["/effort", effort] => Change {
                effort: (*effort).to_owned(),
                ..Change::default()
            },
            ["/provider", provider] | ["/provider", provider, _] => Change {
                provider: (*provider).to_owned(),
                model: words.get(2).copied().unwrap_or_default().to_owned(),
                ..Change::default()
            },
            _ => {
                return self
                    .print("ev: usage: /model [ID], /effort [LEVEL], or /provider [NAME [MODEL]]");
            }
        };
        self.action(move |client, id| {
            client.configure(&id, &change)?;
            Ok(None)
        });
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

    fn voice(&self, action: &str) {
        if action == "start" && self.voice.here(&self.session.id)
            || action == "status" && self.voice_following
        {
            let _ = self.print(&format!("ev: {}", self.voice.status(&self.session.id)));
            return;
        }
        let paths = self.app.paths.clone();
        let client_id = self.app.id.clone();
        let machine = self.args.get("remote").to_owned();
        let session = self.session.id.clone();
        let action = action.to_owned();
        let sender = self.sender.clone();
        let generation = self.generation;
        self.action(move |_, _| {
            let local = paths.local(&client_id, true)?;
            let state: ev_client::VoiceState = match action.as_str() {
                "status" => {
                    serde_json::from_value(local.request_json("GET", "/v1/voice", None)?)?
                }
                "off" | "stop" => local.voice_action(&ev_client::VoiceAction::Stop)?,
                "mute" => local.voice_action(&ev_client::VoiceAction::Mute)?,
                "unmute" => local.voice_action(&ev_client::VoiceAction::Unmute)?,
                "start" => {
                    local.voice_action(&ev_client::VoiceAction::Start { machine, session })?
                }
                other => {
                    return Err(Error::Usage(format!("unknown voice action {other:?}")));
                }
            };
            let _ = sender.send(Envelope {
                generation,
                update: Update::Voice(Box::new(ev_client::VoiceSignal::Frame(
                    ev_client::VoiceFrame::State(state),
                ))),
            });
            let _ = sender.send(Envelope {
                generation,
                update: Update::WatchVoice(local),
            });
            Ok(None)
        });
    }

    fn change_goal(&self, text: &str) {
        let objective = text.trim_start_matches("/goal").trim();
        let change = if matches!(objective, "pause" | "resume" | "clear") {
            GoalChange {
                id: self.goal.clone(),
                action: objective.to_owned(),
                ..GoalChange::default()
            }
        } else {
            GoalChange {
                id: ev_client::new_input_id(),
                action: "set".into(),
                objective: objective.to_owned(),
                ..GoalChange::default()
            }
        };
        self.action(move |client, id| {
            client.goal(&id, &change)?;
            Ok(None)
        });
    }

    fn navigate(
        &mut self,
        action: impl FnOnce(Client, String) -> Result<Option<SessionInfo>> + Send + 'static,
    ) -> Result<()> {
        match self.schedule(Lane::Normal, Failure::Transition, action) {
            Ok(()) => {
                self.transition = true;
                Ok(())
            }
            Err(failure) => self.failed(
                &Error::Message("request queue is full; session unchanged".into()),
                failure,
            ),
        }
    }

    fn fork(&mut self, text: &str) -> Result<()> {
        if self.last_message == 0 {
            return self.print("ev: wait for a recorded message before creating a fork");
        }
        let seq = self.last_message;
        let text = text.trim_start_matches("/fork").trim().to_owned();
        let attempt = if let Some(attempt) = &self.fork_attempt {
            if attempt.source != self.session.id || attempt.input.text != text {
                return self.print(&format!(
                    "ev: unresolved fork {}: retry /fork with its original prompt from session {}",
                    attempt.target, attempt.source
                ));
            }
            attempt.clone()
        } else {
            ForkAttempt {
                source: self.session.id.clone(),
                target: ev_client::new_input_id(),
                seq,
                input: Input {
                    id: ev_client::new_input_id(),
                    text,
                    mode: ev_protocol::QUEUE.into(),
                    ..Default::default()
                },
            }
        };
        self.fork_attempt = Some(attempt.clone());
        self.transition = true;
        let refused = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = refused.clone();
        if self
            .schedule(Lane::Normal, Failure::Fork(refused), move |client, _| {
                let fork = client
                    .fork(&attempt.source, &attempt.target, attempt.seq)
                    .inspect_err(|error| {
                        if matches!(error.code(), Some("invalid" | "not_found" | "forbidden")) {
                            flag.store(true, std::sync::atomic::Ordering::Release);
                        }
                    })?;
                if !attempt.input.text.is_empty() {
                    client.claim(&fork.id)?;
                    client.submit(&fork.id, &attempt.input)?;
                }
                Ok(Some(fork))
            })
            .is_err()
        {
            self.transition = false;
            self.print("ev: request queue is full; fork identity retained for retry")?;
        }
        Ok(())
    }

    fn command(&mut self, text: &str) -> Result<()> {
        let words = text.split_whitespace().collect::<Vec<_>>();
        match words.as_slice() {
            ["/help"] => self.print(HELP)?,
            ["/quit" | "/exit"] => self.done = true,
            ["/close"] => {
                let sender = self.sender.clone();
                let generation = self.generation;
                self.navigate(move |client, id| {
                    client.close(&id, &ev_client::Close::default())?;
                    let _ = sender.send(Envelope {
                        generation,
                        update: Update::Closed,
                    });
                    Ok(None)
                })?;
            }
            ["/new"] => {
                let request = Create {
                    id: ev_client::new_input_id(),
                    cwd: self.session.cwd.clone(),
                    env: self.app.environment(&self.client),
                    provider: self.settings.provider.clone(),
                    model: self.settings.model.clone(),
                    effort: self.settings.effort.clone(),
                    permissions: self.settings.permissions.clone(),
                    ..Create::default()
                };
                self.navigate(move |client, _| Ok(Some(client.create(&request)?)))?;
            }
            ["/resume", prefix] => {
                let app = self.app.clone();
                let args = self.args.clone();
                let prefix = (*prefix).to_owned();
                let sender = self.sender.clone();
                let generation = self.generation;
                self.navigate(move |_, _| {
                    let located = app.locate(&args, &prefix)?;
                    located.client.claim(&located.session.id)?;
                    let _ = sender.send(Envelope {
                        generation,
                        update: Update::Located(Box::new(located)),
                    });
                    Ok(None)
                })?;
            }
            ["/resume"] => {
                let sender = self.sender.clone();
                let generation = self.generation;
                self.action(move |client, _| {
                    let lines = client
                        .list()?
                        .into_iter()
                        .map(|session| {
                            format!(
                                "{}  {}  {}",
                                session.id,
                                session.status,
                                session.display_title()
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    let _ = sender.send(Envelope {
                        generation,
                        update: Update::Print(lines),
                    });
                    Ok(None)
                });
            }
            ["/model" | "/effort" | "/provider", ..] => self.configure(&words)?,
            ["/plan"] | ["/plan", "on" | "off"] => {
                let enabled = words.get(1).map_or(!self.planning, |word| *word == "on");
                self.action(move |client, id| {
                    client.set_planning(&id, enabled)?;
                    Ok(None)
                });
            }
            ["/fork", ..] => self.fork(text)?,
            ["/goal", ..] if words.len() > 1 => self.change_goal(text),
            ["/voice"] | ["/voice", "status" | "mute" | "unmute" | "off" | "stop"] => {
                self.voice(words.get(1).copied().unwrap_or("start"));
            }
            _ => self.print("ev: invalid command; /help lists commands")?,
        }
        Ok(())
    }
}

fn stream_preview(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    // scan back at most 72 characters, however long the last line is.
    let start = text
        .char_indices()
        .rev()
        .take_while(|(_, character)| *character != '\n')
        .take(72)
        .last()
        .map_or(text.len(), |(index, _)| index);
    format!("[{}] ", display_text(&text[start..]))
}

fn display_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        if character.is_control() && !matches!(character, '\n' | '\t') {
            use std::fmt::Write as _;
            let _ = write!(out, "\\u{{{:x}}}", u32::from(character));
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
mod tests {
    use super::*;
    fn test_ui(app: &App) -> Ui<'_> {
        let (sender, _receiver) = mpsc::sync_channel(64);
        Ui::new(
            app,
            Client::new(
                ev_client::Endpoint::Socket("/no-test-server".into()),
                "test-client",
            ),
            serde_json::from_value(serde_json::json!({"id":"abc","cwd":"/tmp","status":"idle","updated":"2026-10-23T00:00:00Z"})).unwrap(),
            Args::default(),
            String::new(),
            sender,
        )
    }
    fn test_app() -> App {
        App {
            paths: crate::paths::Paths {
                state: "/unused".into(),
                config: "/unused".into(),
                codex: "/unused".into(),
            },
            id: "test-client".into(),
        }
    }
    fn accepted_input(ui: &mut Ui<'_>, text: &str) {
        let first:Event=serde_json::from_value(serde_json::json!({"seq":1,"time":"2026-10-23T00:00:00Z","type":"session","session":{"id":"abc","cwd":"/tmp","settings":{}}})).unwrap();
        if ui.state.last_seq == 0 {
            ui.apply_history(&first).unwrap();
        }
        let input:Event=serde_json::from_value(serde_json::json!({"seq":2,"time":"2026-10-23T00:00:00Z","type":"input","input":{"id":"stable","mode":"queue","text":text}})).unwrap();
        ui.apply_history(&input).unwrap();
    }
    fn recorded_turn_endings(ui: &mut Ui<'_>, endings: &[(&str, &str)]) {
        ui.event(
            serde_json::from_value(serde_json::json!({
                "seq":1,"time":"2026-10-23T00:00:00Z","type":TYPE_SESSION,
                "session":{"id":"abc","cwd":"/tmp","settings":{}}
            }))
            .unwrap(),
        )
        .unwrap();
        for (index, (status, error)) in endings.iter().enumerate() {
            let id = format!("turn{index}");
            ui.event(
                serde_json::from_value(serde_json::json!({
                    "seq":2+index*2,"time":"2026-10-23T00:00:00Z","type":TYPE_TURN_START,
                    "turn_start":{"id":id}
                }))
                .unwrap(),
            )
            .unwrap();
            assert_eq!(ui.turn, id);
            assert_eq!(ui.state.turn.as_deref(), Some(id.as_str()));
            ui.event(
                serde_json::from_value(serde_json::json!({
                    "seq":3+index*2,"time":"2026-10-23T00:00:00Z","type":TYPE_TURN_END,
                    "turn_end":{"id":id,"status":status,"error":error}
                }))
                .unwrap(),
            )
            .unwrap();
            assert_eq!(ui.turn, "");
            assert_eq!(ui.state.turn, None);
        }
    }

    #[test]
    fn exceptional_turn_notice_has_one_gutter_in_replay_and_live_rendering() {
        let app = test_app();
        let mut ui = test_ui(&app);
        recorded_turn_endings(&mut ui, &[("error", "first\n  indented \x1b[31m")]);
        let blocks = ui.replay.take("abc");
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].kind, feed::Kind::Detail);
        assert_eq!(
            blocks[0].text,
            "  ev: turn error: first\n    indented \x1b[31m"
        );
        let mut grouping = feed::Grouping::default();
        assert_eq!(
            grouping.append(&blocks[0], true),
            "  ev: turn error: first\n    indented \\u{1b}[31m"
        );
        assert_eq!(
            grouping.append(
                &feed::Block::new(feed::Kind::Detail, "  next notice".into()),
                true
            ),
            "  next notice"
        );
    }

    #[test]
    fn failed_child_activity_warning_keeps_yellow_marker_at_column_zero() {
        let activity = ev_protocol::ChildActivity {
            child: "child123".into(),
            machine: "local".into(),
            tool: "shell".into(),
            hint: "exit 1".into(),
            failed: true,
        };
        let block = feed::Block::new(
            feed::Kind::Detail,
            feed::block("!", &replay::child_activity(&activity)),
        );
        assert_eq!(
            block.text,
            "! subagent child123 on local: shell (failed) exit 1"
        );
        assert_eq!(
            feed::Grouping::default().append(&block, true),
            "\x1b[33m!\x1b[0m subagent child123 on local: shell (failed) exit 1"
        );
        assert_eq!(
            feed::Grouping::default().append(&block, false),
            "! subagent child123 on local: shell (failed) exit 1"
        );
    }

    #[test]
    fn replayed_turn_failure_keeps_error_once_and_raw_until_print() {
        let app = test_app();
        let mut ui = test_ui(&app);
        recorded_turn_endings(&mut ui, &[("error", "distinctive overload \x1b[31m")]);
        let lines = ui.replay.take_text("abc");
        assert_eq!(
            lines,
            vec!["  ev: turn error: distinctive overload \x1b[31m"]
        );
        assert_eq!(
            display_text(&lines[0]),
            "  ev: turn error: distinctive overload \\u{1b}[31m"
        );
        assert_eq!(ui.replay.take_text("abc"), Vec::<String>::new());
    }

    #[test]
    fn replayed_turn_interruption_without_error_has_no_colon() {
        let app = test_app();
        let mut ui = test_ui(&app);
        recorded_turn_endings(&mut ui, &[("interrupted", "")]);
        assert_eq!(ui.replay.take_text("abc"), vec!["  ev: turn interrupted"]);
    }

    #[test]
    fn replayed_turn_done_is_silent_even_with_error_text() {
        let app = test_app();
        let mut ui = test_ui(&app);
        recorded_turn_endings(&mut ui, &[("done", "not shown")]);
        assert_eq!(ui.replay.take_text("abc"), Vec::<String>::new());
    }

    #[test]
    fn replayed_turn_failure_survives_a_later_success() {
        let app = test_app();
        let mut ui = test_ui(&app);
        recorded_turn_endings(&mut ui, &[("error", "earlier overload"), ("done", "")]);
        assert_eq!(
            ui.replay.take_text("abc"),
            vec!["  ev: turn error: earlier overload"]
        );
    }

    #[test]
    fn replayed_turn_outcome_eviction_keeps_the_normal_omission_hint() {
        let app = test_app();
        let mut ui = test_ui(&app);
        recorded_turn_endings(
            &mut ui,
            &[
                ("error", "earlier overload"),
                ("done", ""),
                ("interrupted", ""),
            ],
        );
        assert_eq!(
            ui.replay.take_text("abc"),
            vec![
                "  [1 earlier transcript items not shown; ev view dump --live abc shows the full history]",
                "  ev: turn interrupted",
            ]
        );
    }

    #[test]
    fn live_turn_endings_do_not_enter_replay() {
        let app = test_app();
        let mut ui = test_ui(&app);
        ui.live = true;
        recorded_turn_endings(
            &mut ui,
            &[
                ("error", "live overload"),
                ("interrupted", ""),
                ("done", ""),
            ],
        );
        assert_eq!(ui.replay.take_text("abc"), Vec::<String>::new());
    }

    #[test]
    fn bare_information_commands_stay_local_while_observing() {
        let app = test_app();
        for text in ["/model", "/provider", "/effort", "/help", " /model \t"] {
            let mut ui = test_ui(&app);
            ui.live = true;
            ui.controller = "other".into();
            ui.draft.set(text);
            ui.send_line(text.into(), "queue").unwrap();
            assert_eq!(&*ui.draft, "", "{text}");
            assert_eq!(ui.history, vec![text], "{text}");
            assert_eq!(ui.controller, "other");
        }
    }

    #[test]
    fn observer_exit_commands_detach_locally() {
        let app = test_app();
        for text in ["/quit", "/exit", " /quit \t", " /exit \t"] {
            let mut ui = test_ui(&app);
            ui.live = true;
            ui.controller = "other".into();
            ui.draft.set(text);
            ui.send_line(text.into(), "queue").unwrap();
            assert!(ui.done, "{text} must detach locally");
            assert_eq!(&*ui.draft, "");
            assert_eq!(ui.history, vec![text]);
            assert_eq!(ui.controller, "other");
            assert!(!ui.transition);
        }
    }

    #[test]
    fn local_commands_preserve_replay_transition_and_attention_precedence() {
        let app = test_app();
        for text in ["/model", "/provider", "/effort", "/help", "/quit", "/exit"] {
            for observing in [false, true] {
                for guard in ["replay", "transition", "approval", "question"] {
                    let mut ui = test_ui(&app);
                    ui.live = guard != "replay";
                    ui.transition = guard == "transition";
                    if observing {
                        ui.controller = "other".into();
                    }
                    if guard == "approval" {
                        ui.approval = Some(Approval::default());
                    }
                    if guard == "question" {
                        ui.question = Some(Question::default());
                    }
                    ui.draft.set(text);
                    ui.send_line(text.into(), "queue").unwrap();
                    assert_eq!(&*ui.draft, text, "{guard}, observing={observing}");
                    assert!(ui.history.is_empty(), "{guard}, observing={observing}");
                    assert_eq!(ui.replies, Vec::<Reply>::new());
                    assert!(!ui.done, "{text}: {guard}, observing={observing}");
                }
            }
        }
    }

    #[test]
    fn local_command_text_can_still_answer_a_question() {
        let app = test_app();
        for text in ["/model", "/quit", "/exit"] {
            let mut ui = test_ui(&app);
            ui.live = true;
            ui.question = Some(Question {
                id: "question".into(),
                questions: vec![ev_protocol::Query::default(), ev_protocol::Query::default()],
                ..Question::default()
            });
            ui.draft.set(text);
            ui.send_line(text.into(), "queue").unwrap();
            assert_eq!(&*ui.draft, "");
            assert_eq!(ui.history, Vec::<String>::new());
            assert_eq!(ui.replies.len(), 1);
            assert_eq!(ui.replies[0].text, text);
            assert!(!ui.done);
        }
    }

    #[test]
    fn observing_keeps_prompts_and_mutating_commands_on_the_control_path() {
        let app = test_app();
        for text in [
            "ordinary prompt",
            "/model new-model",
            "/provider fixture",
            "/effort high",
            "/help extra",
            "/close",
            "/quit extra",
            "/exit extra",
        ] {
            let mut ui = test_ui(&app);
            ui.live = true;
            ui.controller = "other".into();
            ui.draft.set(text);
            ui.send_line(text.into(), "queue").unwrap();
            assert_eq!(&*ui.draft, text);
            assert_eq!(ui.history, Vec::<String>::new());
            assert_eq!(ui.controller, "other");
            assert!(!ui.done);
        }
    }

    #[test]
    fn exit_commands_with_extra_arguments_keep_controller_validation() {
        let app = test_app();
        for text in ["/quit extra", "/exit extra"] {
            let mut ui = test_ui(&app);
            ui.live = true;
            ui.draft.set(text);
            ui.send_line(text.into(), "queue").unwrap();
            assert!(!ui.done);
            assert_eq!(&*ui.draft, "");
            assert_eq!(ui.history, vec![text]);
        }
    }

    #[test]
    fn a_refused_fork_frees_the_next_fork_and_an_uncertain_one_keeps_it() {
        let app = test_app();
        let mut ui = test_ui(&app);
        let attempt = ForkAttempt {
            source: "abc".into(),
            target: "target".into(),
            seq: 1,
            input: Input::default(),
        };
        for (refused, kept) in [(false, true), (true, false)] {
            ui.fork_attempt = Some(attempt.clone());
            ui.failed(
                &Error::Message("fork failed".into()),
                Failure::Fork(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
                    refused,
                ))),
            )
            .unwrap();
            assert_eq!(ui.fork_attempt.is_some(), kept, "refused: {refused}");
        }
    }

    #[test]
    fn accepted_input_before_failure_does_not_restore_or_resend_the_input() {
        let app = test_app();
        let mut ui = test_ui(&app);
        accepted_input(&mut ui, "sent");
        ui.failed(
            &Error::Message("response lost".into()),
            Failure::Input(Box::new(Input {
                id: "stable".into(),
                text: "sent".into(),
                ..Input::default()
            })),
        )
        .unwrap();
        assert_eq!(&*ui.draft, "");
        assert!(ui.retry_input.is_none());
    }
    #[test]
    fn accepted_input_after_failure_clears_only_the_unchanged_recovered_draft() {
        for edited in [false, true] {
            let app = test_app();
            let mut ui = test_ui(&app);
            ui.failed(
                &Error::Message("response lost".into()),
                Failure::Input(Box::new(Input {
                    id: "stable".into(),
                    text: "sent".into(),
                    ..Input::default()
                })),
            )
            .unwrap();
            if edited {
                ui.draft.set("newer draft");
            }
            accepted_input(&mut ui, "sent");
            assert_eq!(&*ui.draft, if edited { "newer draft" } else { "" });
            assert!(ui.retry_input.is_none());
        }
    }
    #[test]
    fn pending_navigation_keeps_the_next_draft_out_of_the_old_session_queue() {
        let app = test_app();
        let mut ui = test_ui(&app);
        ui.live = true;
        ui.transition = true;
        ui.draft.set("next session input");
        ui.send_line("next session input".into(), "queue").unwrap();
        assert_eq!(&*ui.draft, "next session input");
        assert_eq!(ui.history, Vec::<String>::new());
        ui.failed(
            &Error::Message("create refused".into()),
            Failure::Transition,
        )
        .unwrap();
        assert!(!ui.transition);
    }
    #[test]
    fn matching_decision_after_failure_clears_only_unchanged_recovered_decision_text() {
        for edited in [false, true] {
            let app = test_app();
            let mut ui = test_ui(&app);
            ui.approval = Some(Approval {
                id: "approval".into(),
                ..Approval::default()
            });
            ui.failed(
                &Error::Message("response lost".into()),
                Failure::Decision {
                    approval: "approval".into(),
                    draft: "y".into(),
                },
            )
            .unwrap();
            if edited {
                ui.draft.set("new text");
            }
            let event:Event=serde_json::from_value(serde_json::json!({"type":"decision","time":"2026-10-23T00:00:00Z","decision":{"approval":"approval","approved":true}})).unwrap();
            ui.apply_history(&event).unwrap();
            assert_eq!(&*ui.draft, if edited { "new text" } else { "" });
            assert!(ui.retry_decision.is_none());
        }
    }
    #[test]
    fn matching_answer_after_failure_clears_only_unchanged_recovered_reply_text() {
        for edited in [false, true] {
            let app = test_app();
            let mut ui = test_ui(&app);
            ui.question = Some(Question {
                id: "question".into(),
                ..Question::default()
            });
            ui.replies = vec![Reply {
                text: "last reply".into(),
                ..Reply::default()
            }];
            ui.failed(
                &Error::Message("response lost".into()),
                Failure::Reply {
                    question: "question".into(),
                    draft: "last reply".into(),
                },
            )
            .unwrap();
            if edited {
                ui.draft.set("new text");
            }
            let event:Event=serde_json::from_value(serde_json::json!({"type":"answer","time":"2026-10-23T00:00:00Z","answer":{"question":"question","answers":[{"text":"last reply"}]}})).unwrap();
            ui.apply_history(&event).unwrap();
            assert_eq!(&*ui.draft, if edited { "new text" } else { "" });
            assert!(ui.retry_reply.is_none());
        }
    }
    #[test]
    fn old_decision_failure_cannot_restore_a_draft_into_a_new_approval() {
        let app = test_app();
        let mut ui = test_ui(&app);
        ui.approval = Some(Approval {
            id: "new".into(),
            ..Approval::default()
        });
        ui.failed(
            &Error::Message("response lost".into()),
            Failure::Decision {
                approval: "old".into(),
                draft: "y".into(),
            },
        )
        .unwrap();
        assert_eq!(&*ui.draft, "");
        assert_eq!(ui.approval.as_ref().unwrap().id, "new");
        ui.failed(
            &Error::Message("response lost".into()),
            Failure::Decision {
                approval: "new".into(),
                draft: "n".into(),
            },
        )
        .unwrap();
        assert_eq!(&*ui.draft, "n");
    }
    #[test]
    fn failed_submit_restores_draft_and_keeps_the_same_retry_identity() {
        let app = test_app();
        let mut ui = test_ui(&app);
        let input = Input {
            id: "stable".into(),
            text: "kept".into(),
            ..Input::default()
        };
        ui.failed(
            &Error::Message("response lost".into()),
            Failure::Input(Box::new(input.clone())),
        )
        .unwrap();
        assert_eq!(&*ui.draft, "kept");
        assert_eq!(ui.retry_input.as_ref().unwrap().id, "stable");
        ui.draft.set("newer user draft");
        ui.failed(
            &Error::Message("response lost".into()),
            Failure::Input(Box::new(input)),
        )
        .unwrap();
        assert_eq!(&*ui.draft, "newer user draft");
    }
    #[test]
    fn failed_last_answer_preserves_earlier_answers_and_restores_only_last_draft() {
        let app = test_app();
        let mut ui = test_ui(&app);
        ui.question = Some(Question {
            id: "q".into(),
            ..Question::default()
        });
        ui.replies = vec![
            Reply {
                text: "first".into(),
                ..Reply::default()
            },
            Reply {
                text: "second".into(),
                ..Reply::default()
            },
        ];
        ui.failed(
            &Error::Message("response lost".into()),
            Failure::Reply {
                question: "q".into(),
                draft: "second".into(),
            },
        )
        .unwrap();
        assert_eq!(ui.replies.len(), 1);
        assert_eq!(ui.replies[0].text, "first");
        assert_eq!(&*ui.draft, "second");
    }
    #[test]
    fn unrelated_approval_draft_stays_local_and_control_updates_do_not_change_it() {
        let app = test_app();
        let mut ui = test_ui(&app);
        ui.live = true;
        ui.approval = Some(Approval {
            id: "approval".into(),
            ..Approval::default()
        });
        ui.draft.set("unrelated notes");
        ui.send_line("unrelated notes".into(), "queue").unwrap();
        assert_eq!(&*ui.draft, "unrelated notes");
        ui.event(
            serde_json::from_value(
                serde_json::json!({"type":"control","time":"2026-10-23T00:00:00Z","control":{"client":"other"}}),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(ui.controller, "other");
        assert_eq!(&*ui.draft, "unrelated notes");
    }
    #[test]
    fn typed_memory_is_a_receipt_before_body_processing_including_empty_text() {
        let app = test_app();
        for text in [String::new(), "hidden memory body".repeat(100_000)] {
            let mut ui = test_ui(&app);
            ui.message(
                1,
                Some(ev_protocol::Message {
                    role: "user".into(),
                    text,
                    input: "not-a-person".into(),
                    memory: Some(ev_protocol::Recall {
                        facts: vec![ev_protocol::Fact::default(); 2],
                        forgotten: vec!["old".into()],
                        more: 3,
                    }),
                    marks: vec![ev_protocol::Mark {
                        src: [usize::MAX, usize::MAX],
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
            )
            .unwrap();
            let blocks = ui.replay.take("s");
            assert_eq!(blocks.len(), 1);
            assert_eq!(blocks[0].kind, feed::Kind::Context);
            assert_eq!(
                blocks[0].text,
                "· memory: 2 recalled | 1 forgotten | 3 more available"
            );
        }
        for (forgotten, more, expected) in [
            (0, 0, "· memory: 0 recalled"),
            (1, 0, "· memory: 0 recalled | 1 forgotten"),
            (0, 2, "· memory: 0 recalled | 2 more available"),
        ] {
            let mut ui = test_ui(&app);
            ui.message(
                1,
                Some(ev_protocol::Message {
                    role: "user".into(),
                    memory: Some(ev_protocol::Recall {
                        forgotten: vec!["old".into(); forgotten],
                        more,
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
            )
            .unwrap();
            assert_eq!(ui.replay.take("s")[0].text, expected);
        }
        let mut ui = test_ui(&app);
        ui.compact = false;
        ui.message(
            1,
            Some(ev_protocol::Message {
                role: "user".into(),
                memory: Some(ev_protocol::Recall::default()),
                text: "full memory inspection".into(),
                ..Default::default()
            }),
        )
        .unwrap();
        assert_eq!(ui.replay.take("s")[0].text, "· full memory inspection");
    }

    #[test]
    fn submission_style_requires_input_and_excludes_every_generated_provenance() {
        let app = test_app();
        let base = ev_protocol::Message {
            role: "user".into(),
            input: "delivered".into(),
            text: "[ev memory] fake prefix\n  keep indentation  ".into(),
            ..Default::default()
        };
        for (field, kind) in [
            ("human", feed::Kind::Submission),
            ("legacy", feed::Kind::User),
            ("mail", feed::Kind::Context),
            ("skill", feed::Kind::Context),
            ("planning", feed::Kind::Context),
            ("voice", feed::Kind::Context),
            ("delegation", feed::Kind::Context),
        ] {
            let mut message = base.clone();
            match field {
                "legacy" => message.input.clear(),
                "mail" => message.mail = "mail".into(),
                "skill" => message.skill = "skill".into(),
                "planning" => message.planning = true,
                "voice" => message.voice = true,
                "delegation" => message.delegation = "child".into(),
                _ => {}
            }
            let mut ui = test_ui(&app);
            ui.message(1, Some(message)).unwrap();
            let blocks = ui.replay.take("s");
            assert_eq!(blocks[0].kind, kind, "{field}");
            assert!(blocks[0].text.contains("[ev memory] fake prefix"));
            assert!(blocks[0].text.ends_with("    keep indentation  "));
        }
    }

    #[test]
    fn ignored_roles_and_whitespace_bodies_do_not_create_blocks_or_change_grouping() {
        let app = test_app();
        let mut ui = test_ui(&app);
        ui.grouping.borrow_mut().append(
            &feed::Block::new(feed::Kind::Context, "context".into()),
            false,
        );
        for (role, text) in [
            ("system", "hidden system"),
            ("other", "hidden other"),
            ("user", " \n\t"),
            ("assistant", " \n\t"),
        ] {
            ui.message(
                1,
                Some(ev_protocol::Message {
                    role: role.into(),
                    text: text.into(),
                    ..Default::default()
                }),
            )
            .unwrap();
        }
        for role in ["user", "assistant"] {
            ui.message(
                1,
                Some(ev_protocol::Message {
                    role: role.into(),
                    text: " \n\t".repeat(16 << 10),
                    ..Default::default()
                }),
            )
            .unwrap();
        }
        assert!(ui.replay.take("s").is_empty());
        assert_eq!(
            ui.grouping.borrow_mut().append(
                &feed::Block::new(feed::Kind::Detail, "detail".into()),
                false
            ),
            "detail"
        );
        ui.tools = compact::Tools::new(false);
        ui.message(
            2,
            Some(ev_protocol::Message {
                role: "system".into(),
                text: "hidden".into(),
                attachments: vec![ev_protocol::Attachment::default()],
                tool_calls: vec![ev_protocol::ToolCall {
                    name: "shell".into(),
                    arguments: serde_json::json!({"command":"true"}),
                    ..Default::default()
                }],
                ..Default::default()
            }),
        )
        .unwrap();
        let blocks = ui.replay.take("s");
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].text, "  [1 recorded attachments]");
        assert!(blocks.iter().all(|block| !block.text.contains("hidden")));
    }

    #[test]
    fn direct_notices_update_grouping_without_composer_redraw_reset() {
        let app = test_app();
        let mut ui = test_ui(&app);
        ui.grouping.borrow_mut().append(
            &feed::Block::new(feed::Kind::Submission, "> human".into()),
            false,
        );
        ui.print("question").unwrap();
        assert_eq!(
            ui.grouping.borrow_mut().append(
                &feed::Block::new(feed::Kind::Detail, "option".into()),
                false
            ),
            "option"
        );
        // ordinary draft changes and redraw bookkeeping do not touch grouping.
        ui.draft.set("draft");
        ui.composer.replace(None);
        assert_eq!(
            ui.grouping.borrow_mut().append(
                &feed::Block::new(feed::Kind::Assistant, "  answer".into()),
                false
            ),
            "\n  answer"
        );
        ui.update(Update::Follow(Signal::Reset)).unwrap();
        assert_eq!(
            ui.grouping
                .borrow_mut()
                .append(&feed::Block::new(feed::Kind::Detail, "next".into()), false),
            "next"
        );
    }

    #[test]
    fn peer_mail_is_not_shown_as_the_persons_input() {
        let app = test_app();
        let mut ui = test_ui(&app);
        ui.message(
            1,
            Some(ev_protocol::Message {
                role: "user".into(),
                mail: "m".into(),
                text: "[ev peer message m from session s on this machine]\nupdate".into(),
                ..ev_protocol::Message::default()
            }),
        )
        .unwrap();
        let replay = ui.replay.take_text("s");
        assert_eq!(replay.len(), 1);
        assert!(replay[0].starts_with("~ [ev peer message"), "{replay:?}");
    }

    #[test]
    fn expanded_replay_preserves_tool_payloads() {
        let app = test_app();
        let mut ui = test_ui(&app);
        ui.tools = compact::Tools::new(false);
        ui.message(
            1,
            Some(ev_protocol::Message {
                role: "assistant".into(),
                text: "A short explanation.\nNext line.".into(),
                tool_calls: vec![ev_protocol::ToolCall {
                    name: "shell".into(),
                    arguments: serde_json::json!({"action":"run","command":"cargo test"}),
                    ..ev_protocol::ToolCall::default()
                }],
                ..ev_protocol::Message::default()
            }),
        )
        .unwrap();
        ui.message(
            2,
            Some(ev_protocol::Message {
                role: "tool".into(),
                text: "test passed".into(),
                ..ev_protocol::Message::default()
            }),
        )
        .unwrap();
        assert_eq!(
            ui.replay.take_text("s"),
            vec![
                "  A short explanation.\n  Next line.",
                "$ cargo test",
                "  │ test passed"
            ]
        );
    }

    #[test]
    fn compact_replay_keeps_nested_results_attachments_and_attention() {
        let app = test_app();
        let mut ui = test_ui(&app);
        ui.message(
            1,
            Some(ev_protocol::Message {
                role: "assistant".into(),
                text: "Checking the file.".into(),
                tool_calls: vec![ev_protocol::ToolCall {
                    id: "direct".into(),
                    name: "read_file".into(),
                    arguments: serde_json::json!({"path":"sample.txt"}),
                }],
                ..ev_protocol::Message::default()
            }),
        )
        .unwrap();
        ui.message(
            2,
            Some(ev_protocol::Message {
                role: "tool".into(),
                tool_call_id: "direct".into(),
                text: "private payload".into(),
                attachments: vec![ev_protocol::Attachment::default()],
                ..ev_protocol::Message::default()
            }),
        )
        .unwrap();
        for value in [
            serde_json::json!({"type":"codemode.call","codemode_call":{"parent":"program","call":{"id":"nested","name":"read_file","arguments":{"path":"nested.txt"}}}}),
            serde_json::json!({"type":"codemode.result","codemode_result":{"parent":"program","call":"nested","text":"private nested payload","interrupted":true,"attachments":[{}]}}),
        ] {
            let mut value = value;
            value["time"] = serde_json::json!("2026-10-30T00:00:00Z");
            ui.nested(serde_json::from_value(value).unwrap()).unwrap();
        }
        let replay = ui.replay.take_text("s");
        assert_eq!(replay.len(), 3, "{replay:?}");
        assert_eq!(replay[0], "  Checking the file.");
        assert!(replay[1].contains("read") && replay[1].contains("sample.txt"));
        assert!(replay[1].ends_with("\n  [1 recorded attachments]"));
        assert!(replay[2].starts_with("  ! read"), "{replay:?}");
        assert!(replay[2].contains("interrupted; outcome unknown"));
        assert!(replay[2].ends_with("  [1 recorded attachments]"));
        assert!(!replay.join("\n").contains("private"));
        assert!(ui.approval.is_none() && ui.question.is_none());
    }

    #[test]
    fn action_arguments_are_sanitized_after_layout() {
        let call = ev_protocol::ToolCall {
            name: "shell".into(),
            arguments: serde_json::json!({"command":"echo hi\u{1b}[2J\rspoof"}),
            ..ev_protocol::ToolCall::default()
        };
        assert_eq!(
            display_text(&feed::action(&call)),
            "$ echo hi\\u{1b}[2J\\u{d}spoof"
        );
    }

    #[test]
    fn untrusted_output_cannot_insert_terminal_control_sequences() {
        assert_eq!(
            display_text("answer\x1b[2J\rnext\nline"),
            "answer\\u{1b}[2J\\u{d}next\nline"
        );
    }

    #[test]
    fn a_burst_of_updates_paints_once_and_a_flood_still_paints() {
        let app = test_app();
        let mut ui = test_ui(&app);
        let (sender, queue) = mpsc::sync_channel(4 * BATCH);
        let status = |generation| {
            Envelope {
            generation,
            update: Update::Follow(Signal::Event(Box::new(
                serde_json::from_value(serde_json::json!({"type":"status","time":"2026-10-23T00:00:00Z","status":{"activity":"reading"}}))
                    .unwrap(),
            ))),
        }
        };
        for _ in 0..2 * BATCH {
            sender.send(status(0)).unwrap();
        }
        assert_eq!(ui.batch(status(0), &queue).unwrap(), Paint::Soon);
        assert_eq!(ui.activity, "reading");
        assert_eq!(queue.try_iter().count(), BATCH + 1);
        // an earlier session's update changes nothing to paint.
        assert_eq!(ui.batch(status(7), &queue).unwrap(), Paint::Unchanged);
    }

    #[test]
    fn streamed_changes_paint_once_a_frame_and_input_paints_at_once() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        let mut pacer = Pacer::default();
        assert_eq!(pacer.wait(at(0)), None);
        assert!(pacer.paint(Paint::Soon, at(0)));
        // changes inside the frame wait for its end.
        assert!(!pacer.paint(Paint::Soon, at(5)));
        assert!(!pacer.paint(Paint::Soon, at(9)));
        assert_eq!(pacer.wait(at(10)), Some(Duration::from_millis(6)));
        assert!(!pacer.paint(Paint::Unchanged, at(15)));
        assert!(pacer.paint(Paint::Unchanged, at(16)));
        assert_eq!(pacer.wait(at(16)), None);
        assert!(!pacer.paint(Paint::Unchanged, at(40)));
        // input paints at once and starts a new frame.
        assert!(!pacer.paint(Paint::Soon, at(20)));
        assert!(pacer.paint(Paint::Now, at(21)));
        assert_eq!(pacer.wait(at(21)), None);
        assert!(!pacer.paint(Paint::Soon, at(30)));
        assert!(pacer.paint(Paint::Soon, at(37)));
    }

    #[test]
    fn the_terminal_reader_stops_while_the_queue_is_full() {
        let (sender, _queue) = mpsc::sync_channel(1);
        sender
            .send(Envelope {
                generation: 0,
                update: Update::Closed,
            })
            .unwrap();
        let reader = Reader::start(sender);
        std::thread::sleep(READ_POLL);
        let started = std::time::Instant::now();
        drop(reader);
        assert!(started.elapsed() < 10 * READ_POLL);
    }

    #[test]
    fn streamed_preview_is_bounded_by_characters_and_last_line() {
        assert_eq!(stream_preview("first\nsecond"), "[second] ");
        assert_eq!(stream_preview("first\n"), "[] ");
        assert_eq!(
            stream_preview(&"é".repeat(100)),
            format!("[{}] ", "é".repeat(72))
        );
    }
}
