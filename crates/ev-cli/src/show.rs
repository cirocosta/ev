//! `ev show`: a session's last answer, read from its events without
//! attaching: it claims no control and sends the session nothing.

use std::io::Write as _;
use std::ops::ControlFlow;

use ev_client::{Client, Signal};
use ev_protocol::{Entry, Event, Item, Note, TYPE_LIVE, TYPE_TURN_START, Transcript};
use serde::Serialize;

use crate::app::App;
use crate::{Error, Result, args::Args, turn::Outcome};

impl App {
    pub fn show(&self, input: &[String]) -> Result<()> {
        let args = Args::plain(input, &["remote"], &["answer", "json"])?;
        let reference = match args.words.as_slice() {
            [reference] => reference,
            [] => {
                return Err(Error::Usage(
                    "show requires one session ID or unique prefix".into(),
                ));
            }
            // as likely the start of a prompt as a mistaken command.
            words => {
                return Err(Error::Usage(format!(
                    "show takes one session ID or unique prefix; ev -- show {} sends it as a prompt",
                    words.join(" ")
                )));
            }
        };
        let (client, session, _) = self.locate(&args, reference)?;
        History::read(&client, &session.id)?.answer(args.flag("json"))
    }
}

/// A session's turns, as far as the server's replay of its events went.
struct History {
    session: String,
    transcript: Transcript,
    /// What `ev ask --json` gives for each turn that started, in order.
    outcomes: Vec<Outcome>,
}

/// The object of `ev show --json`: the one `ev ask --json` printed, and
/// whether the session has gone on since.
#[derive(Serialize)]
struct Answer<'a> {
    #[serde(flatten)]
    outcome: &'a Outcome,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    running: bool,
}

impl History {
    /// Reads the session's events from the first to the end of the replay:
    /// the server's `live` frame, or the close of a closed session. The
    /// stream itself never ends, and `follow` retries a lost one for good;
    /// a command that runs once fails at the first loss instead.
    fn read(client: &Client, session: &str) -> Result<Self> {
        let mut history = Self {
            session: session.to_owned(),
            transcript: Transcript::default(),
            outcomes: Vec::new(),
        };
        let mut failed = None;
        client.follow(session, 0, |signal| {
            let pushed = match signal {
                Signal::Connected | Signal::KeepAlive => return ControlFlow::Continue(()),
                Signal::Event(event) if event.kind == TYPE_LIVE => return ControlFlow::Break(()),
                Signal::Event(event) => history.push(event),
                Signal::Lost(why) => Err(format!("lost the session's events: {why}")),
                Signal::Reset => Err("the session's history was reset".into()),
                Signal::Unreadable(seq, why) => Err(format!("cannot read event {seq}: {why}")),
            };
            match pushed {
                Ok(()) => ControlFlow::Continue(()),
                Err(why) => {
                    failed = Some(why);
                    ControlFlow::Break(())
                }
            }
        })?;
        match failed {
            Some(why) => Err(Error::Message(why)),
            None => Ok(history),
        }
    }

    /// Folds in the next event, or says why the log does not take it.
    fn push(&mut self, event: Box<Event>) -> std::result::Result<(), String> {
        if !event.persisted() {
            return Ok(());
        }
        if event.kind == TYPE_TURN_START {
            self.outcomes.push(Outcome::new(&self.session));
        } else if self.transcript.state.turn.is_some()
            && let Some(outcome) = self.outcomes.last_mut()
        {
            outcome.record(&event);
        }
        let seq = event.seq;
        self.transcript.push_owned(event);
        // the fold keeps an event it refused as a note and goes on, as a
        // viewer must; an answer read past one could be another's.
        let note = match self.transcript.entries.last() {
            Some(Entry::Note(note)) => Some(note),
            Some(Entry::Turn(turn)) => match turn.items.last() {
                Some(Item::Note(note)) => Some(note),
                _ => None,
            },
            _ => None,
        };
        match note {
            Some(Note::Error(error)) if error.seq == seq => {
                Err(format!("cannot fold session history: {error}"))
            }
            _ => Ok(()),
        }
    }

    /// Whether the session still works: a turn runs, or a subagent's
    /// result is yet to start one. A closed session's work is over.
    fn running(&self) -> bool {
        let state = &self.transcript.state;
        !state.closed && state.can_stop()
    }

    /// Prints the answer of the last turn that ended as `ev ask` printed
    /// it, or as `ev ask --json` would, and fails as ask does unless that
    /// turn ended done.
    fn answer(&self, json: bool) -> Result<()> {
        let running = self.running();
        let Some(outcome) = self.outcomes.iter().rev().find(|outcome| outcome.ended()) else {
            let more = if running { "; one is running" } else { "" };
            return Err(Error::Message(format!(
                "session {} has no turn that ended{more}",
                self.session
            )));
        };
        if json {
            let mut object = serde_json::to_string(&Answer { outcome, running })?;
            object.push('\n');
            std::io::stdout().write_all(object.as_bytes())?;
        } else {
            if let Some(text) = outcome.printed() {
                writeln!(std::io::stdout(), "{text}")?;
            }
            if running {
                say!(
                    "ev: the session is still working; this is the answer of its last turn that ended"
                );
            }
        }
        match outcome.error() {
            "" => Ok(()),
            error => Err(Error::Message(error.to_owned())),
        }
    }
}
