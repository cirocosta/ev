use std::fmt::Write as _;

use sha2::{Digest, Sha256};

use crate::event::{
    Answer, Approval, Decision, Event, Facts, Plan, Question, ROLE_ASSISTANT, ROLE_TOOL, ROLE_USER,
    TYPE_ANSWER, TYPE_APPROVAL, TYPE_CLOSE, TYPE_COMPACT, TYPE_DECISION, TYPE_DISCARD,
    TYPE_MESSAGE, TYPE_QUESTION, TYPE_TURN_END, TYPE_TURN_START, Time, ToolCall, TurnEnd,
};
use crate::state::{FoldError, State};

/// What the viewer draws: the log grouped into turns, with each tool call
/// next to its result. It is built one event at a time, so a live session
/// only appends.
#[derive(Debug, Clone, Default)]
pub struct Transcript {
    pub state: State,
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    Turn(Turn),
    /// Something that happened between turns.
    Note(Note),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    pub id: String,
    pub start: Time,
    /// The time and contents of `turn.end`, `None` while the turn runs.
    pub end: Option<(Time, TurnEnd)>,
    pub items: Vec<Item>,
}

impl Turn {
    /// The plan as this turn last recorded it, `None` when the turn made
    /// no successful `plan` call.
    pub fn plan(&self) -> Option<&Plan> {
        self.items.iter().rev().find_map(|item| match item {
            Item::Tool(tool) if tool.is_plan() => tool
                .result
                .as_ref()
                .filter(|r| !r.failed)
                .and_then(|r| r.facts.as_ref()?.plan.as_ref()),
            _ => None,
        })
    }

    /// The time from the start to the end, or to `now` while it runs.
    pub fn duration(&self, now: Time) -> chrono::Duration {
        self.end.as_ref().map_or(now, |(time, _)| *time) - self.start
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    User {
        time: Time,
        text: String,
        /// The input this message delivers, empty for one from the server.
        input: String,
    },
    Assistant {
        time: Time,
        text: String,
        interrupted: bool,
    },
    Tool(ToolCallItem),
    Approval {
        time: Time,
        approval: Approval,
        decision: Option<Decision>,
    },
    /// Questions an `ask` call put to the reader, with the answer once it
    /// came or the question was withdrawn.
    Question {
        time: Time,
        question: Question,
        answer: Option<Answer>,
    },
    Note(Note),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCallItem {
    pub time: Time,
    pub call: ToolCall,
    pub result: Option<ToolResult>,
    /// The session a `subagent` call runs in.
    pub child: Option<Child>,
}

impl ToolCallItem {
    /// Whether this call records the session's plan, which the viewer
    /// shows as the turn's plan rather than as a call.
    pub fn is_plan(&self) -> bool {
        self.call.name == PLAN_TOOL
    }
}

/// The tool that records a session's plan.
pub const PLAN_TOOL: &str = "plan";

#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    pub time: Time,
    pub text: String,
    pub failed: bool,
    pub interrupted: bool,
    /// What the call did, `None` in logs from older servers; boxed to
    /// keep items small.
    pub facts: Option<Box<Facts>>,
}

/// A subagent session. `session` is a full id, or the id prefix a call
/// named when it continued an earlier child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Child {
    pub session: String,
    pub machine: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Note {
    Discard {
        time: Time,
        text: String,
        reason: String,
        /// The id of the input that will not run.
        input: String,
    },
    Compact {
        time: Time,
        summary: String,
    },
    Close {
        time: Time,
    },
    /// An event this viewer does not know or that broke the fold. The rest
    /// of the log is still shown.
    Error(FoldError),
}

impl Transcript {
    /// Builds the transcript of a whole log.
    pub fn from_events<'a>(events: impl IntoIterator<Item = &'a Event>) -> Self {
        let mut transcript = Self::default();
        for e in events {
            transcript.push(e);
        }
        transcript
    }

    /// Adds the next event. Live frames are ignored; an event the fold
    /// refuses becomes an error note.
    pub fn push(&mut self, e: &Event) {
        if !e.persisted() {
            return;
        }
        // the discarded input leaves the queue when it is applied, so read
        // its text first.
        let discarded = e.discard.as_ref().and_then(|d| {
            let input = self.state.queue().iter().find(|i| i.id == d.input)?;
            Some(input.text.clone())
        });
        if let Err(err) = self.state.apply(e) {
            // step over an event that the fold refused, such as a type from
            // a newer server, so the rest still shows.
            self.state.skip(e.seq);
            self.note(Note::Error(err));
            return;
        }
        match e.kind.as_str() {
            TYPE_TURN_START => self.start_turn(e),
            TYPE_MESSAGE => self.message(e),
            TYPE_APPROVAL => self.approval(e),
            TYPE_DECISION => self.decision(e),
            TYPE_QUESTION => self.question(e),
            TYPE_ANSWER => self.answer(e),
            TYPE_TURN_END => self.end_turn(e),
            TYPE_DISCARD => {
                let d = e.discard.clone().unwrap_or_default();
                self.note(Note::Discard {
                    time: e.time,
                    text: discarded.unwrap_or_default(),
                    reason: d.reason,
                    input: d.input,
                });
            }
            TYPE_COMPACT => self.note(Note::Compact {
                time: e.time,
                summary: e.compact.clone().unwrap_or_default().summary,
            }),
            TYPE_CLOSE => self.note(Note::Close { time: e.time }),
            _ => {}
        }
    }

    /// Records an event that could not even be decoded, and steps over it.
    pub fn unreadable(&mut self, seq: u64, message: String) {
        self.state.skip(seq);
        self.note(Note::Error(FoldError { seq, message }));
    }

    /// The turns, oldest first.
    pub fn turns(&self) -> impl Iterator<Item = &Turn> {
        self.entries.iter().filter_map(|entry| match entry {
            Entry::Turn(turn) => Some(turn),
            Entry::Note(_) => None,
        })
    }

    fn open_turn(&mut self) -> Option<&mut Turn> {
        match self.entries.last_mut() {
            Some(Entry::Turn(turn)) if turn.end.is_none() => Some(turn),
            _ => None,
        }
    }

    fn note(&mut self, note: Note) {
        match self.open_turn() {
            Some(turn) => turn.items.push(Item::Note(note)),
            None => self.entries.push(Entry::Note(note)),
        }
    }

    fn start_turn(&mut self, e: &Event) {
        let id = e
            .turn_start
            .as_ref()
            .map(|t| t.id.clone())
            .unwrap_or_default();
        self.entries.push(Entry::Turn(Turn {
            id,
            start: e.time,
            end: None,
            items: Vec::new(),
        }));
    }

    fn message(&mut self, e: &Event) {
        let Some(m) = &e.message else { return };
        let parent = self.state.session.id.clone();
        let Some(turn) = self.open_turn() else { return };
        match m.role.as_str() {
            ROLE_USER => turn.items.push(Item::User {
                time: e.time,
                text: m.text.clone(),
                input: m.input.clone(),
            }),
            ROLE_TOOL => attach_result(turn, e.time, m),
            ROLE_ASSISTANT => {
                if !m.text.is_empty() {
                    turn.items.push(Item::Assistant {
                        time: e.time,
                        text: m.text.clone(),
                        interrupted: m.interrupted,
                    });
                }
                for call in &m.tool_calls {
                    turn.items.push(Item::Tool(ToolCallItem {
                        time: e.time,
                        child: child(&parent, call),
                        call: call.clone(),
                        result: None,
                    }));
                }
            }
            _ => {}
        }
    }

    fn approval(&mut self, e: &Event) {
        let Some(approval) = e.approval.clone() else {
            return;
        };
        if let Some(turn) = self.open_turn() {
            turn.items.push(Item::Approval {
                time: e.time,
                approval,
                decision: None,
            });
        }
    }

    fn decision(&mut self, e: &Event) {
        let Some(decision) = e.decision.clone() else {
            return;
        };
        let Some(turn) = self.open_turn() else { return };
        for item in turn.items.iter_mut().rev() {
            if let Item::Approval {
                approval,
                decision: slot,
                ..
            } = item
                && approval.id == decision.approval
            {
                *slot = Some(decision);
                return;
            }
        }
    }

    fn question(&mut self, e: &Event) {
        let Some(question) = e.question.clone() else {
            return;
        };
        if let Some(turn) = self.open_turn() {
            turn.items.push(Item::Question {
                time: e.time,
                question,
                answer: None,
            });
        }
    }

    fn answer(&mut self, e: &Event) {
        let Some(answer) = e.answer.clone() else {
            return;
        };
        let Some(turn) = self.open_turn() else { return };
        for item in turn.items.iter_mut().rev() {
            if let Item::Question {
                question,
                answer: slot,
                ..
            } = item
                && question.id == answer.question
            {
                *slot = Some(answer);
                return;
            }
        }
    }

    fn end_turn(&mut self, e: &Event) {
        let Some(end) = e.turn_end.clone() else {
            return;
        };
        if let Some(turn) = self.open_turn() {
            turn.end = Some((e.time, end));
        }
    }
}

fn attach_result(turn: &mut Turn, time: Time, m: &crate::event::Message) {
    let result = ToolResult {
        time,
        text: m.text.clone(),
        failed: m.failed,
        interrupted: m.interrupted,
        facts: m.facts.clone().map(Box::new),
    };
    for item in turn.items.iter_mut().rev() {
        if let Item::Tool(tool) = item
            && tool.call.id == m.tool_call_id
            && tool.result.is_none()
        {
            tool.result = Some(result);
            return;
        }
    }
}

/// The session a subagent call runs in: the one it names when it
/// continues an earlier child, else the id derived from the call.
fn child(parent: &str, call: &ToolCall) -> Option<Child> {
    if call.name != "subagent" {
        return None;
    }
    let argument = |key: &str| {
        call.arguments
            .get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let named = argument("session");
    // a call that names a session waits on that child again, as
    // subagent.Run does, whatever its task says.
    let session = if named.is_empty() {
        child_id(parent, &call.id)
    } else {
        named
    };
    Some(Child {
        session,
        machine: argument("machine"),
    })
}

/// The id of the session that the parent's tool call starts, as
/// `event.ChildID` derives it.
pub fn child_id(parent: &str, call: &str) -> String {
    let sum = Sha256::digest(format!("{parent}/{call}"));
    let mut id = String::with_capacity(32);
    for b in &sum[..16] {
        let _ = write!(id, "{b:02x}");
    }
    id
}
