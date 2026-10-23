//! The terminal owns input and display. Blocking requests report back through a queue.
use std::io::{self, Write};
use std::ops::ControlFlow;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;

use crossterm::{
    cursor,
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event as TerminalEvent, KeyCode,
        KeyEvent, KeyEventKind, KeyModifiers,
    },
    execute,
    terminal::{disable_raw_mode, enable_raw_mode},
};
use ev_client::{Client, Create, SessionInfo, Signal};
use ev_protocol::{
    Answer, Approval, Change, Decision, Event, GoalChange, Input, Question, Reply, TYPE_APPROVAL,
    TYPE_CONTROL, TYPE_LIVE, TYPE_MESSAGE, TYPE_QUESTION, TYPE_SESSION, TYPE_SETTINGS,
    TYPE_TURN_END, TYPE_TURN_START,
};

use crate::{
    Result,
    app::{App, resolve},
    args::Args,
};

const HELP: &str = "Keys: Enter sends and steers; Tab queues; Ctrl-J inserts a newline; Esc interrupts; Up/Down recall input; Ctrl-C clears; Ctrl-D on an empty draft detaches; Ctrl-Z suspends.\nCommands: /new, /resume [ID], /close, /provider NAME [MODEL], /model ID, /effort LEVEL, /btw QUESTION, /plan [on|off], /goal OBJECTIVE|pause|resume|clear, /voice [status|mute|unmute|off], /quit, /help";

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
    Follow(Signal),
    Finished(std::result::Result<Option<Box<SessionInfo>>, String>),
    Print(String),
    Closed,
}
struct Envelope {
    generation: u64,
    update: Update,
}

struct Ui<'a> {
    app: &'a App,
    client: Client,
    session: SessionInfo,
    args: Args,
    draft: String,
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
    initial: Option<String>,
    live: bool,
    done: bool,
    generation: u64,
    following: Arc<AtomicBool>,
    sender: mpsc::Sender<Envelope>,
    output: io::Stdout,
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
    let (sender, receiver) = mpsc::channel();
    let mut ui = Ui {
        app,
        client,
        turn: session.turn.clone(),
        goal: session
            .goal
            .as_ref()
            .map_or(String::new(), |goal| goal.id.clone()),
        session,
        args,
        draft: String::new(),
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
        initial: (!prompt.trim().is_empty()).then_some(prompt),
        live: false,
        done: false,
        generation: 0,
        following: Arc::new(AtomicBool::new(false)),
        sender,
        output: io::stdout(),
    };
    ui.print(&format!(
        "ev session {} | {}\n/help lists commands; Ctrl-D detaches",
        ui.session.id, ui.session.cwd
    ))?;
    ui.follow();
    ui.redraw()?;
    let result = (|| {
        while !ui.done {
            while let Ok(envelope) = receiver.try_recv() {
                if envelope.generation == ui.generation {
                    ui.update(envelope.update)?;
                }
            }
            if event::poll(Duration::from_millis(40))? {
                match event::read()? {
                    TerminalEvent::Key(key) if key.kind != KeyEventKind::Release => ui.key(key)?,
                    TerminalEvent::Paste(text) => {
                        ui.draft.push_str(&text);
                        ui.redraw()?;
                    }
                    TerminalEvent::Resize(_, _) => ui.redraw()?,
                    _ => {}
                }
            }
        }
        Ok(())
    })();
    ui.following.store(true, Ordering::Release);
    print!("\r\x1b[2K\r\n");
    drop(raw);
    result
}

impl Ui<'_> {
    fn print(&self, text: &str) -> Result<()> {
        let mut out = self.output.lock();
        write!(
            out,
            "\r\x1b[2K{}\r\n",
            display_text(text).replace('\n', "\r\n")
        )?;
        out.flush()?;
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
        let preview = stream_preview(&self.streamed.text);
        write!(
            out,
            "\r\x1b[2K{preview}{prompt}{}",
            display_text(&self.draft.replace('\n', "\\n"))
        )?;
        out.flush()?;
        Ok(())
    }

    fn follow(&mut self) {
        let client = self.client.clone();
        let session = self.session.id.clone();
        let sender = self.sender.clone();
        let stop = self.following.clone();
        let generation = self.generation;
        std::thread::spawn(move || {
            let result = client.follow(&session, 0, |signal| {
                if stop.load(Ordering::Acquire)
                    || sender
                        .send(Envelope {
                            generation,
                            update: Update::Follow(signal),
                        })
                        .is_err()
                {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            });
            if let Err(error) = result {
                let _ = sender.send(Envelope {
                    generation,
                    update: Update::Finished(Err(error.to_string())),
                });
            }
        });
    }

    fn action(
        &self,
        action: impl FnOnce(Client, String) -> Result<Option<SessionInfo>> + Send + 'static,
    ) {
        let client = self.client.clone();
        let id = self.session.id.clone();
        let sender = self.sender.clone();
        let generation = self.generation;
        std::thread::spawn(move || {
            let result = action(client.clone(), id)
                .and_then(|session| {
                    if let Some(session) = &session {
                        client.claim(&session.id)?;
                    }
                    Ok(session)
                })
                .map(|session| session.map(Box::new))
                .map_err(|error| error.to_string());
            let _ = sender.send(Envelope {
                generation,
                update: Update::Finished(result),
            });
        });
    }

    fn update(&mut self, update: Update) -> Result<()> {
        match update {
            Update::Print(text) => self.print(&text)?,
            Update::Closed => self.done = true,
            Update::Finished(Err(error)) => {
                self.print(&format!("ev: {error}"))?;
                if self
                    .question
                    .as_ref()
                    .is_some_and(|question| self.replies.len() == question.questions.len())
                {
                    self.replies.clear();
                    self.print_question()?;
                }
            }
            Update::Finished(Ok(Some(session))) => self.switch(*session)?,
            Update::Finished(Ok(None)) => {}
            Update::Follow(Signal::Event(event)) => self.event(*event)?,
            Update::Follow(Signal::Lost(error)) => {
                self.print(&format!("ev: disconnected; reconnecting: {error}"))?;
            }
            Update::Follow(Signal::Unreadable(seq, error)) => {
                self.print(&format!("ev: unreadable event {seq}: {error}"))?;
            }
            Update::Follow(Signal::Reset) => {
                self.live = false;
                self.last_message = 0;
                self.print("ev: history cursor reset; replaying")?;
            }
            Update::Follow(Signal::Connected | Signal::KeepAlive) => return Ok(()),
        }
        self.redraw()
    }

    fn switch(&mut self, session: SessionInfo) -> Result<()> {
        self.following.store(true, Ordering::Release);
        self.following = Arc::new(AtomicBool::new(false));
        self.generation += 1;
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
        self.settings = ev_protocol::Settings::default();
        self.streamed = ev_protocol::Streamed::default();
        self.live = false;
        self.print(&format!(
            "ev session {} | {}",
            self.session.id, self.session.cwd
        ))?;
        self.follow();
        Ok(())
    }

    fn event(&mut self, event: Event) -> Result<()> {
        self.streamed.apply(&event);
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
            TYPE_LIVE => {
                self.live = true;
                if let Some(prompt) = self.initial.take() {
                    self.submit(prompt, "queue");
                }
            }
            TYPE_TURN_START => {
                if let Some(start) = event.turn_start {
                    self.turn = start.id;
                }
            }
            TYPE_TURN_END => self.turn_ended(event.turn_end)?,
            TYPE_MESSAGE => self.message(event.seq, event.message)?,
            TYPE_APPROVAL => {
                if let Some(approval) = event.approval {
                    self.print(&format!(
                        "{} requests approval: {}",
                        approval.tool, approval.effect
                    ))?;
                    self.approval = Some(*approval);
                }
            }
            "decision" => self.approval = None,
            TYPE_QUESTION => {
                if let Some(question) = event.question {
                    if question.questions.is_empty() {
                        return self.print("ev: server sent an empty question");
                    }
                    self.question = Some(*question);
                    self.replies.clear();
                    self.print_question()?;
                }
            }
            "answer" => {
                self.question = None;
                self.replies.clear();
            }
            TYPE_CONTROL if self.live => {
                if event
                    .control
                    .is_some_and(|control| control.client != self.client.id())
                {
                    self.print("ev: another client now controls this session")?;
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
                self.print("ev: session closed")?;
                self.done = true;
            }
            _ => {}
        }
        Ok(())
    }

    fn turn_ended(&mut self, ended: Option<ev_protocol::TurnEnd>) -> Result<()> {
        self.turn.clear();
        self.approval = None;
        self.question = None;
        if self.live
            && let Some(end) = ended.filter(|end| end.status != "done")
        {
            self.print(&format!(
                "ev: turn {}{}",
                end.status,
                if end.error.is_empty() {
                    String::new()
                } else {
                    format!(": {}", end.error)
                }
            ))?;
        }
        Ok(())
    }

    fn message(&mut self, seq: u64, message: Option<ev_protocol::Message>) -> Result<()> {
        self.last_message = seq;
        if let Some(message) = message {
            if !message.text.trim().is_empty() {
                match message.role.as_str() {
                    "user" => self.print(&format!("you: {}", message.text))?,
                    "assistant" => self.print(&message.text)?,
                    "tool" if message.failed => {
                        self.print(&format!("tool failed: {}", message.text))?;
                    }
                    _ => {}
                }
            }
            if self.live {
                for call in message.tool_calls {
                    self.print(&format!("tool: {}", call.name))?;
                }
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
                self.draft.clear();
                self.recalled = self.history.len();
            }
            KeyCode::Char('j') if ctrl => self.draft.push('\n'),
            KeyCode::Char('z') if ctrl => {
                disable_raw_mode()?;
                rustix::process::kill_process(
                    rustix::process::getpid(),
                    rustix::process::Signal::TSTP,
                )
                .map_err(std::io::Error::from)?;
                enable_raw_mode()?;
            }
            KeyCode::Esc if !self.turn.is_empty() => {
                let turn = self.turn.clone();
                self.action(move |client, id| {
                    client.interrupt(&id, &turn)?;
                    Ok(None)
                });
            }
            KeyCode::Up => {
                if self.recalled == self.history.len() {
                    self.saved_draft.clone_from(&self.draft);
                }
                if self.recalled > 0 {
                    self.recalled -= 1;
                    self.draft.clone_from(&self.history[self.recalled]);
                }
            }
            KeyCode::Down => {
                if self.recalled < self.history.len() {
                    self.recalled += 1;
                    self.draft = self
                        .history
                        .get(self.recalled)
                        .cloned()
                        .unwrap_or_else(|| self.saved_draft.clone());
                }
            }
            KeyCode::Enter | KeyCode::Tab => {
                let text = std::mem::take(&mut self.draft);
                if !text.trim().is_empty() {
                    self.history.push(text.clone());
                    self.recalled = self.history.len();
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
            KeyCode::Backspace => {
                self.draft.pop();
            }
            KeyCode::Char(character) if !ctrl => self.draft.push(character),
            _ => {}
        }
        self.redraw()
    }

    fn submit(&self, text: String, mode: &str) {
        let input = Input {
            id: ev_client::new_input_id(),
            mode: mode.to_owned(),
            text,
            ..Input::default()
        };
        self.action(move |client, id| {
            client.submit(&id, &input)?;
            Ok(None)
        });
    }

    fn send_line(&mut self, text: String, mode: &str) -> Result<()> {
        if let Some(approval) = &self.approval {
            let approved = matches!(
                text.trim().to_ascii_lowercase().as_str(),
                "y" | "yes" | "approve"
            );
            let decision = Decision {
                approval: approval.id.clone(),
                approved,
                reason: if approved { String::new() } else { text },
            };
            self.action(move |client, id| {
                client.decide(&id, &decision)?;
                Ok(None)
            });
            return Ok(());
        }
        if let Some(question) = &self.question {
            let Some(query) = question.questions.get(self.replies.len()) else {
                return self.print("ev: waiting for the answer acknowledgement");
            };
            let indexes = text
                .split(',')
                .map(|word| {
                    word.trim()
                        .parse::<usize>()
                        .ok()
                        .and_then(|index| index.checked_sub(1))
                })
                .collect::<Option<Vec<_>>>();
            let reply = if let Some(indexes) = indexes.filter(|indexes| {
                !indexes.is_empty()
                    && indexes.iter().all(|index| *index < query.options.len())
                    && (query.multiple || indexes.len() == 1)
            }) {
                Reply {
                    options: indexes,
                    text: String::new(),
                }
            } else {
                Reply {
                    options: Vec::new(),
                    text,
                }
            };
            self.replies.push(reply);
            if self.replies.len() < question.questions.len() {
                self.print_question()?;
            } else {
                let answer = Answer {
                    question: question.id.clone(),
                    answers: self.replies.clone(),
                    ..Answer::default()
                };
                self.action(move |client, id| {
                    client.answer(&id, &answer)?;
                    Ok(None)
                });
            }
            return Ok(());
        }
        if text.starts_with('/') {
            self.command(&text)
        } else {
            self.submit(text, mode);
            Ok(())
        }
    }

    fn configure(&self, words: &[&str]) -> Result<()> {
        let change = match words {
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
                    .print("ev: usage: /model ID, /effort LEVEL, or /provider NAME [MODEL]");
            }
        };
        self.action(move |client, id| {
            client.configure(&id, &change)?;
            Ok(None)
        });
        Ok(())
    }

    fn voice(&self, action: &str) {
        let paths = self.app.paths.clone();
        let client_id = self.app.id.clone();
        let machine = self.args.get("remote").to_owned();
        let session = self.session.id.clone();
        let action = action.to_owned();
        let sender = self.sender.clone();
        let generation = self.generation;
        self.action(move |_, _| {
            let local = paths.local(&client_id, true)?;
            let state = if action == "status" { local.request_json("GET", "/v1/voice", None)? }
                else { local.request_json("POST", "/v1/voice", Some(&serde_json::json!({"action":if action == "off" { "stop" } else { &action }, "machine":machine, "session":session})))? };
            let _ = sender.send(Envelope { generation, update: Update::Print(state.to_string()) });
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

    fn command(&mut self, text: &str) -> Result<()> {
        let words = text.split_whitespace().collect::<Vec<_>>();
        match words.as_slice() {
            ["/help"] => self.print(HELP)?,
            ["/quit" | "/exit"] => self.done = true,
            ["/close"] => {
                let sender = self.sender.clone();
                let generation = self.generation;
                self.action(move |client, id| {
                    client.close(&id)?;
                    let _ = sender.send(Envelope {
                        generation,
                        update: Update::Closed,
                    });
                    Ok(None)
                });
            }
            ["/new"] => {
                let request = Create {
                    id: ev_client::new_input_id(),
                    cwd: self.session.cwd.clone(),
                    provider: self.settings.provider.clone(),
                    model: self.settings.model.clone(),
                    effort: self.settings.effort.clone(),
                    permissions: self.settings.permissions.clone(),
                    ..Create::default()
                };
                self.action(move |client, _| Ok(Some(client.create(&request)?)));
            }
            ["/resume", prefix] => {
                let prefix = (*prefix).to_owned();
                self.action(move |client, _| Ok(Some(resolve(&client, &prefix)?)));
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
            ["/btw", ..] if words.len() > 1 => {
                if self.last_message == 0 {
                    return self.print("ev: wait for a recorded message before creating an aside");
                }
                let seq = self.last_message;
                let text = text.trim_start_matches("/btw").trim().to_owned();
                self.action(move |client, id| {
                    Ok(Some(client.aside(
                        &id,
                        &ev_client::new_input_id(),
                        seq,
                        &ev_client::new_input_id(),
                        &text,
                    )?))
                });
            }
            ["/goal", ..] if words.len() > 1 => self.change_goal(text),
            ["/voice"] | ["/voice", "status" | "mute" | "unmute" | "off"] => {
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
    let mut tail = text
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .chars()
        .rev()
        .take(72)
        .collect::<Vec<_>>();
    tail.reverse();
    format!("[{}] ", display_text(&tail.into_iter().collect::<String>()))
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn untrusted_output_cannot_insert_terminal_control_sequences() {
        assert_eq!(
            display_text("answer\x1b[2J\rnext\nline"),
            "answer\\u{1b}[2J\\u{d}next\nline"
        );
    }

    #[test]
    fn streamed_preview_is_bounded_by_characters_and_last_line() {
        assert_eq!(stream_preview("first\nsecond"), "[second] ");
        assert_eq!(
            stream_preview(&"é".repeat(100)),
            format!("[{}] ", "é".repeat(72))
        );
    }
}
