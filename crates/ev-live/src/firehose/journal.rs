//! A deterministic, valid session journal, one event at a time.
//!
//! Shape: a `session` event, then turns of `input`, `turn.start`, the
//! user's message, rounds of (assistant message with a tool call, tool
//! result), a closing assistant message and `turn.end`. Persisted
//! sequence numbers rise by one. With frames on, streamed `text` frames
//! (seq 0) come before each assistant message, as a live stream has
//! them. A journal can also ask for approvals and answers: the call is
//! followed by an `approval` (or, for an `ask` call, a `question`), and
//! once live the journal waits there until [`Journal::handle`] gets the
//! decision or the answer; a replay decides at once, as history would.
//! `handle` also takes a submitted input, an interrupt, and a claim. Events are typed values cloned from templates built once, so
//! generating one costs a few string copies, not a JSON parse.

use std::fmt::Write as _;

use ev_protocol::{Event, Reply, Time};
use serde_json::{Value, json};

use crate::request::{Command, GoalCommand, SubmitMode};
use crate::source::Signal;

/// xorshift64*, seeded: the same seed gives the same journal.
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        // splitmix64 once, so nearby seeds diverge and zero is not stuck.
        let mut z = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        Self((z ^ (z >> 31)) | 1)
    }

    pub(crate) fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// A value below `n` (at least 1).
    pub(crate) fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n.max(1) as u64).unwrap_or(0)
    }

    pub(crate) fn hex(&mut self) -> String {
        format!("{:016x}{:016x}", self.next(), self.next())
    }
}

const WORDS: &[&str] = &[
    "the", "session", "journal", "record", "server", "stream", "replay", "state", "turn", "tool",
    "result", "message", "with", "and", "is", "to", "of", "when", "build", "test", "fix", "read",
    "write", "file", "change", "review", "plan", "run", "check", "diff",
];

const LINES: &[&str] = &[
    "crates/ev-session/src/lib.rs:1134:    fn broadcast(&self, owner: &mut Inner, event: Event) {",
    "    let bytes = serde_json::to_vec(&event)?;",
    "    assert_eq!(journal.records.len(), 3, \"records\");",
    "warning: unused variable: `x` --> src/main.rs:12:9",
    "test journal::tests::writer_lock_excludes_another_session ... ok",
    "-rw-------  1 user  staff  3555310 Oct 25 16:08 e55d41e8.jsonl",
    "   Compiling ev-session v0.1.0 (/work/crates/ev-session)",
    "+    let replay = owner.journal.replay_bytes(after)?;",
    "error[E0502]: cannot borrow `owner` as mutable because it is also borrowed",
    "src/transcript.rs:88: pub fn fold_owned(&mut self, e: Box<Event>) -> Box<Event>",
];

fn words(rng: &mut Rng, out: &mut String, bytes: usize) {
    while out.len() < bytes {
        out.push_str(WORDS[rng.below(WORDS.len())]);
        out.push(if rng.below(12) == 0 { '.' } else { ' ' });
    }
}

/// What the generator does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Session,
    Input,
    TurnStart,
    Prompt,
    Call,
    /// The approval a call waits for.
    Approval,
    /// Its decision: the wait, once live.
    Decision,
    /// The question an `ask` call puts.
    Ask,
    /// Its answer: the wait, once live.
    Reply,
    Result,
    Answer,
    TurnEnd,
}

/// Which waits a journal makes: every `approval_every`th tool round asks
/// for an approval and every `question_every`th asks a question (an
/// approval wins when both are due). Zero is never.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Waits {
    pub(crate) approval_every: u32,
    pub(crate) question_every: u32,
}

/// What a wait was resolved with.
enum Resolution {
    Decision { approved: bool, reason: String },
    Reply(Vec<Reply>),
}

struct Templates {
    session: Event,
    input: Event,
    turn_start: Event,
    message: Event,
    call: Event,
    result: Event,
    turn_end: Event,
    text: Event,
}

fn template(value: Value) -> Event {
    // a literal in this file; a failure is a bug in the template.
    serde_json::from_value(value).unwrap_or_else(|e| panic!("firehose template: {e}"))
}

impl Templates {
    fn new() -> Self {
        let when = "2026-10-18T12:00:00+02:00";
        Self {
            session: template(json!({"seq": 1, "time": when, "type": "session",
                "session": {"id": "", "cwd": "", "instructions": "", "instruction_sources": [],
                    "skills": [], "parent": null,
                    "settings": {"provider": "codex", "model": "gpt-5.5",
                        "permissions": "full-access", "effort": "high"}}})),
            input: template(json!({"seq": 1, "time": when, "type": "input",
                "input": {"id": "", "mode": "queue", "text": ""}})),
            turn_start: template(json!({"seq": 1, "time": when, "type": "turn.start",
                "turn_start": {"id": ""}})),
            message: template(json!({"seq": 1, "time": when, "type": "message",
                "message": {"role": "user", "text": "", "input": ""}})),
            call: template(json!({"seq": 1, "time": when, "type": "message",
                "message": {"role": "assistant", "tool_calls": [
                    {"id": "", "name": "shell", "arguments": {"command": ""}}]}})),
            result: template(json!({"seq": 1, "time": when, "type": "message",
                "message": {"role": "tool", "tool_call_id": "", "text": ""}})),
            turn_end: template(json!({"seq": 1, "time": when, "type": "turn.end",
                "turn_end": {"id": "", "status": "done", "error": "", "reason": "",
                    "usage": {"input_tokens": 1000, "output_tokens": 100}}})),
            text: template(json!({"seq": 0, "time": when, "type": "text",
                "text": {"turn": "", "offset": 0, "delta": ""}})),
        }
    }
}

/// The generator of one session's journal.
#[allow(clippy::struct_excessive_bools)] // independent switches of the generator
pub(crate) struct Journal {
    rng: Rng,
    templates: Templates,
    id: String,
    cwd: String,
    step: Step,
    seq: u64,
    start: Time,
    input_id: String,
    turn_id: String,
    call_id: String,
    rounds_left: u32,
    /// Rounds per turn and most output lines per result, when a case
    /// wants long turns instead of the usual few.
    shape: Option<(u32, usize)>,
    waits: Waits,
    /// Tool rounds made, to place the waits.
    rounds_made: u64,
    /// The next call is an `ask`.
    asking: bool,
    /// Rich journals answer in Markdown, give shell results their facts,
    /// and edit files with diffs.
    rich: bool,
    /// The next result is that of an `edit_file` call.
    editing: bool,
    /// Once live, a wait blocks until it is resolved; before, history
    /// resolves it at once.
    live: bool,
    /// The id of the approval or question the journal waits on.
    waiting_on: String,
    resolution: Option<Resolution>,
    /// An input a client submitted for the next turn: its id, text and
    /// mode.
    next_input: Option<(String, String, SubmitMode)>,
    /// Inputs queued while a turn ran, recorded at once (an `input`
    /// event), oldest first; each starts a turn of its own, or goes when
    /// a client discards it.
    queued: std::collections::VecDeque<(String, String)>,
    /// The provider, model and effort a client configured.
    settings: (String, String, String),
    /// The goal a client set, for expectation checks.
    goal: Option<ev_protocol::Goal>,
    /// The text of the turn's prompt.
    prompt: String,
    /// The last call's approval was denied: its result says so.
    denied: bool,
    /// The text streamed since the last assistant message.
    streamed: String,
    /// Persisted events whose turn has started, for tests.
    pub(crate) turns: u64,
    pub(crate) calls: u64,
}

impl Journal {
    pub(crate) fn new(seed: u64, id: &str, cwd: &str) -> Self {
        Self {
            rng: Rng::new(seed),
            templates: Templates::new(),
            id: id.to_owned(),
            cwd: cwd.to_owned(),
            step: Step::Session,
            seq: 0,
            start: Time::parse_from_rfc3339("2026-10-18T12:00:00+02:00")
                .unwrap_or_else(|_| Time::default()),
            input_id: String::new(),
            turn_id: String::new(),
            call_id: String::new(),
            rounds_left: 0,
            shape: None,
            waits: Waits::default(),
            rounds_made: 0,
            asking: false,
            rich: false,
            editing: false,
            live: false,
            waiting_on: String::new(),
            resolution: None,
            next_input: None,
            queued: std::collections::VecDeque::new(),
            settings: (String::new(), "synthetic".into(), String::new()),
            goal: None,
            prompt: String::new(),
            denied: false,
            streamed: String::new(),
            turns: 0,
            calls: 0,
        }
    }

    /// Makes every turn `rounds` rounds long, with results of at most
    /// `lines` lines.
    #[cfg(feature = "perf")]
    pub(crate) fn shaped(mut self, rounds: u32, lines: usize) -> Self {
        self.shape = Some((rounds.max(1), lines.max(1)));
        self
    }

    /// Makes the journal write what a real session does: Markdown
    /// answers, shell results with facts, and edits with diffs. Off, the
    /// journal is byte for byte what it was, so perf cases keep their
    /// load.
    pub(crate) fn rich(mut self, on: bool) -> Self {
        self.rich = on;
        self
    }

    /// Makes the journal ask for approvals and answers.
    pub(crate) fn with_waits(mut self, waits: Waits) -> Self {
        self.waits = waits;
        self
    }

    /// Ends the replay: from now a wait blocks for its resolution.
    pub(crate) fn go_live(&mut self) {
        self.live = true;
    }

    /// Whether the journal is blocked on a decision or an answer.
    pub(crate) fn waiting(&self) -> bool {
        self.live && self.resolution.is_none() && matches!(self.step, Step::Decision | Step::Reply)
    }

    /// The sequence number of the last persisted event made.
    pub(crate) fn seq(&self) -> u64 {
        self.seq
    }

    /// The text streamed so far in the current model call.
    pub(crate) fn streamed(&self) -> &str {
        &self.streamed
    }

    /// Whether the next persisted event would begin a turn (or the log).
    #[cfg(test)]
    pub(crate) fn at_boundary(&self) -> bool {
        matches!(self.step, Step::Session | Step::Input)
    }

    fn stamp(&self, event: &mut Event) {
        event.seq = self.seq;
        // 1.7 s apart, as a real journal's turns are.
        event.time = self.start
            + chrono::Duration::milliseconds(i64::try_from(self.seq * 1700).unwrap_or(0));
    }

    /// A streamed frame continuing the text.
    fn frame(&mut self) -> Event {
        let mut frame = self.templates.text.clone();
        let offset = self.streamed.len();
        let target = offset + 20 + self.rng.below(60);
        words(&mut self.rng, &mut self.streamed, target);
        if let Some(text) = frame.text.as_mut() {
            text.turn.clone_from(&self.turn_id);
            text.offset = offset;
            text.delta.push_str(&self.streamed[offset..]);
        }
        self.stamp_live(&mut frame);
        frame
    }

    fn stamp_live(&self, event: &mut Event) {
        event.seq = 0;
        event.time = self.start
            + chrono::Duration::milliseconds(i64::try_from(self.seq * 1700 + 1).unwrap_or(0));
    }

    /// Appends the next persisted event to `out`, preceded by streamed
    /// frames when `frames` is set and the event is an assistant message.
    pub(crate) fn step(&mut self, out: &mut Vec<Signal>, frames: bool) {
        if self.waiting() {
            return;
        }
        let streams = matches!(self.step, Step::Call | Step::Answer);
        if frames && streams {
            for _ in 0..=self.rng.below(3) {
                let frame = self.frame();
                out.push(Signal::Event(Box::new(frame)));
            }
        }
        let event = self.persisted();
        out.push(Signal::Event(Box::new(event)));
    }

    /// Applies a command a client sent, appending the events it makes to
    /// `out`. A decision or an answer resolves the wait it names and its
    /// event comes at once; a submitted input starts the next turn; an
    /// interrupt ends the open turn; a claim is a `control` frame naming
    /// `client`.
    ///
    /// # Errors
    /// Why the journal cannot take the command.
    #[allow(
        clippy::too_many_lines,
        reason = "keep command handling in one dispatch match"
    )]
    pub(crate) fn handle(
        &mut self,
        command: Command,
        client: &str,
        out: &mut Vec<Signal>,
    ) -> Result<(), String> {
        match command {
            Command::Decide {
                approval,
                approved,
                reason,
            } => {
                if !self.waiting() || self.step != Step::Decision || self.waiting_on != approval {
                    return Err(format!("no approval waits with id {approval}"));
                }
                self.resolution = Some(Resolution::Decision { approved, reason });
                self.emit_now(out);
            }
            Command::Answer { question, answers } => {
                if !self.waiting() || self.step != Step::Reply || self.waiting_on != question {
                    return Err(format!("no question waits with id {question}"));
                }
                self.resolution = Some(Resolution::Reply(answers));
                self.emit_now(out);
            }
            Command::Submit { text, id, mode, .. } => self.submit(id, text, mode, out),
            Command::PlanQueue { text, id, .. } => self.submit(id, text, SubmitMode::Queue, out),
            Command::Steer { text, id, .. } => self.submit(id, text, SubmitMode::Steer, out),
            Command::Shell { .. } => {
                return Err("the demonstration cannot run shell commands".into());
            }
            Command::DeclineQuestion { .. } => {
                return Err("the demonstration cannot decline questions".into());
            }
            Command::QuestionOperation(_) => {
                return Err("the demonstration has no question cards".into());
            }
            Command::Configure {
                provider,
                model,
                effort,
            } => {
                // an empty field keeps its value.
                for (kept, new) in [
                    (&mut self.settings.0, provider),
                    (&mut self.settings.1, model),
                    (&mut self.settings.2, effort),
                ] {
                    if !new.is_empty() {
                        *kept = new;
                    }
                }
                let (provider, model, effort) = &self.settings;
                let mut event = template(json!({"seq": 1, "time": "2026-10-18T12:00:00+02:00",
                    "type": "settings", "settings": {"provider": provider, "model": model,
                        "effort": effort, "permissions": "ask"}}));
                self.seq += 1;
                self.stamp(&mut event);
                out.push(Signal::Event(Box::new(event)));
            }
            Command::Discard { input } => {
                // the server succeeds for an input already gone.
                if let Some(at) = self.queued.iter().position(|(id, _)| *id == input) {
                    self.queued.remove(at);
                    let mut event = template(json!({"seq": 1,
                        "time": "2026-10-18T12:00:00+02:00",
                        "type": "discard", "discard": {"input": input}}));
                    self.seq += 1;
                    self.stamp(&mut event);
                    out.push(Signal::Event(Box::new(event)));
                }
            }
            Command::Interrupt { turn, .. } => {
                let open = !matches!(self.step, Step::Session | Step::Input | Step::TurnStart);
                if !open {
                    return Err("no turn is running".into());
                }
                if !turn.is_empty() && turn != self.turn_id {
                    return Err(format!("turn {turn} is not the one that runs"));
                }
                self.seq += 1;
                let mut event = self.templates.turn_end.clone();
                if let Some(end) = event.turn_end.as_mut() {
                    end.id.clone_from(&self.turn_id);
                    "interrupted".clone_into(&mut end.status);
                }
                self.stamp(&mut event);
                out.push(Signal::Event(Box::new(event)));
                self.step = Step::Input;
                self.resolution = None;
                self.streamed.clear();
            }
            Command::SetMeta {
                title, description, ..
            } => {
                let mut meta = json!({"client": client});
                for (key, text) in [("title", title), ("description", description)] {
                    if let Some(text) = text {
                        meta[key] = text.into();
                    }
                }
                let mut event = template(json!({"seq": 1, "time": "2026-10-18T12:00:00+02:00",
                    "type": "meta", "meta": meta}));
                self.seq += 1;
                self.stamp(&mut event);
                out.push(Signal::Event(Box::new(event)));
            }
            Command::SetLabels(_) => {
                return Err("Label editing requires a live server.".into());
            }
            Command::Goal(goal) => self.goal(goal, out)?,
            plan @ (Command::Planning { .. } | Command::ImplementPlan { .. }) => {
                self.planning(plan, client, out)?;
            }
            Command::Claim => {
                let mut frame = template(json!({"seq": 0, "time": "2026-10-18T12:00:00+02:00",
                    "type": "control", "control": {"client": client}}));
                self.stamp_live(&mut frame);
                out.push(Signal::Event(Box::new(frame)));
            }
        }
        Ok(())
    }

    /// A Plan mode selection, or the idle handoff of a plan as input.
    fn planning(
        &mut self,
        command: Command,
        client: &str,
        out: &mut Vec<Signal>,
    ) -> Result<(), String> {
        let enabled = match command {
            Command::Planning { enabled } => enabled,
            Command::ImplementPlan { id, .. } => {
                if !matches!(self.step, Step::Session | Step::Input | Step::TurnStart)
                    || !self.queued.is_empty()
                {
                    return Err("Plan mode requires an idle, open session; stop or finish pending work first".into());
                }
                let text = ev_protocol::IMPLEMENT_PLAN_TEXT.into();
                self.submit(id, text, SubmitMode::Steer, out);
                return Ok(());
            }
            _ => return Ok(()),
        };
        let mut event = template(json!({"seq": 1, "time": "2026-10-18T12:00:00+02:00",
            "type": "planning", "planning": {"enabled": enabled, "client": client}}));
        self.seq += 1;
        self.stamp(&mut event);
        out.push(Signal::Event(Box::new(event)));
        Ok(())
    }

    /// A change of the goal, as the server records it.
    fn goal(&mut self, goal: GoalCommand, out: &mut Vec<Signal>) -> Result<(), String> {
        let expect = match &goal {
            GoalCommand::Set { expect, .. }
            | GoalCommand::Edit { expect, .. }
            | GoalCommand::Pause(expect)
            | GoalCommand::Resume(expect)
            | GoalCommand::Clear(expect) => expect,
        };
        if !expect.matches(self.goal.as_ref()) {
            return Err("the goal changed".into());
        }
        let change = match goal {
            GoalCommand::Set { id, objective, .. } => {
                self.goal = Some(ev_protocol::Goal {
                    id: id.clone(),
                    objective: objective.clone(),
                    status: ev_protocol::GOAL_WORKING.into(),
                    ..Default::default()
                });
                json!({"id": id, "action": "set", "objective": objective})
            }
            other => {
                let current = self.goal.as_mut().ok_or("no goal is set")?;
                let id = current.id.clone();
                match other {
                    GoalCommand::Edit { objective, .. } => {
                        if !objective.is_empty() {
                            current.objective.clone_from(&objective);
                        }
                        json!({"id": id, "action": "edit", "objective": objective})
                    }
                    GoalCommand::Pause(_) => {
                        current.status = ev_protocol::GOAL_PAUSED.into();
                        json!({"id": id, "action": "pause"})
                    }
                    GoalCommand::Resume(_) => {
                        current.status = ev_protocol::GOAL_WORKING.into();
                        json!({"id": id, "action": "resume"})
                    }
                    GoalCommand::Clear(_) => {
                        self.goal = None;
                        json!({"id": id, "action": "clear"})
                    }
                    GoalCommand::Set { .. } => unreachable!(),
                }
            }
        };
        let mut event = template(json!({"seq": 1, "time": "2026-10-18T12:00:00+02:00",
            "type": "goal", "goal": change}));
        self.seq += 1;
        self.stamp(&mut event);
        out.push(Signal::Event(Box::new(event)));
        Ok(())
    }

    /// A submitted input. With a turn open, a steer is recorded at once
    /// and read by the turn (an `input` record, then the user message in
    /// the turn), where a queued input waits for the next turn; with no
    /// turn open both start the next one.
    fn submit(&mut self, id: String, text: String, mode: SubmitMode, out: &mut Vec<Signal>) {
        let open = !matches!(self.step, Step::Session | Step::Input | Step::TurnStart);
        if !open {
            self.next_input = Some((id, text, mode));
            return;
        }
        let mut input = self.templates.input.clone();
        if let Some(body) = input.input.as_mut() {
            body.id.clone_from(&id);
            body.text.clone_from(&text);
            body.mode = mode.name().into();
        }
        if mode == SubmitMode::Queue {
            // recorded now, run by a turn of its own later.
            self.queued.push_back((id, text));
            self.seq += 1;
            self.stamp(&mut input);
            out.push(Signal::Event(Box::new(input)));
            return;
        }
        let mut message = self.templates.message.clone();
        if let Some(body) = message.message.as_mut() {
            body.text = text;
            body.input = id;
        }
        for mut event in [input, message] {
            self.seq += 1;
            self.stamp(&mut event);
            out.push(Signal::Event(Box::new(event)));
        }
    }

    /// Appends the next persisted event to `out`, whatever else is due.
    fn emit_now(&mut self, out: &mut Vec<Signal>) {
        let event = self.persisted();
        out.push(Signal::Event(Box::new(event)));
    }

    /// An assistant message that calls a tool, with the text streamed
    /// before it on one call in three.
    fn call_event(&mut self) -> Event {
        self.call_id = format!("call_{}", &self.rng.hex()[..24]);
        self.calls += 1;
        let mut event = self.templates.call.clone();
        let with_text = !self.streamed.is_empty() && self.rng.below(3) == 0;
        if let Some(message) = event.message.as_mut() {
            if with_text {
                message.text.clone_from(&self.streamed);
            }
            if let Some(call) = message.tool_calls.first_mut() {
                call.id.clone_from(&self.call_id);
                if self.asking {
                    "ask".clone_into(&mut call.name);
                    call.arguments = json!({});
                    return event;
                }
                if self.rich && self.rng.below(4) == 0 {
                    self.editing = true;
                    "edit_file".clone_into(&mut call.name);
                    call.arguments = json!({
                        "path": "src/lib.rs",
                        "old_string": "    let total = items.len();",
                        "new_string": "    let total = items.len() + 1;\n    debug_assert!(total > 0);",
                    });
                    return event;
                }
                let mut command = String::from("cargo test -p ");
                let bytes = 45 + self.rng.below(50);
                words(&mut self.rng, &mut command, bytes);
                call.arguments = json!({ "command": command });
            }
        }
        self.streamed.clear();
        event
    }

    /// The result of the call just made: 1 to 200 lines of output.
    fn result_event(&mut self) -> Event {
        let mut event = self.templates.result.clone();
        if let Some(message) = event.message.as_mut() {
            message.tool_call_id.clone_from(&self.call_id);
            if std::mem::take(&mut self.denied) {
                message.failed = true;
                "the reader denied this call".clone_into(&mut message.text);
                return event;
            }
            if self.asking {
                self.asking = false;
                "answered".clone_into(&mut message.text);
                return event;
            }
            if std::mem::take(&mut self.editing) {
                "edited src/lib.rs".clone_into(&mut message.text);
                message.facts = Some(Box::new(
                    serde_json::from_value(json!({
                        "edit": {"path": "src/lib.rs", "added": 2, "removed": 1},
                        "diff": {"path": "src/lib.rs", "hunks": [{
                            "old_start": 41, "old_lines": 3, "new_start": 41, "new_lines": 4,
                            "section": "fn summarize(items: &[Item]) -> usize {",
                            "lines": [
                                " fn summarize(items: &[Item]) -> usize {",
                                "-    let total = items.len();",
                                "+    let total = items.len() + 1;",
                                "+    debug_assert!(total > 0);",
                                "     total",
                            ]}]}
                    }))
                    .unwrap_or_default(),
                ));
                return event;
            }
            let most = self.shape.map_or(200, |(_, lines)| lines);
            let lines = self.rng.below(most) + 1;
            for line in 0..lines {
                message.text.push_str(LINES[self.rng.below(LINES.len())]);
                let _ = writeln!(message.text, " [{line}]");
            }
            if self.rich {
                message.facts = Some(Box::new(
                    serde_json::from_value(json!({"shell": {"id": "sh", "exit_code": 0,
                        "duration_ms": 1200, "output_lines": lines}}))
                    .unwrap_or_default(),
                ));
            }
        }
        event
    }

    /// The input that opens a turn: the one a client submitted, else a
    /// made-up one.
    fn input_event(&mut self) -> Event {
        self.input_id = self.rng.hex();
        self.turn_id = self.rng.hex();
        self.turns += 1;
        self.rounds_left = self.shape.map_or_else(
            || 1 + u32::try_from(self.rng.below(4)).unwrap_or(0),
            |(rounds, _)| rounds,
        );
        self.prompt.clear();
        let bytes = 40 + self.rng.below(120);
        words(&mut self.rng, &mut self.prompt, bytes);
        let mut mode = SubmitMode::Queue;
        if let Some((id, text, submitted)) = self.next_input.take() {
            self.input_id = id;
            self.prompt = text;
            mode = submitted;
        }
        let mut event = self.templates.input.clone();
        if let Some(input) = event.input.as_mut() {
            input.id.clone_from(&self.input_id);
            input.text.clone_from(&self.prompt);
            input.mode = mode.name().into();
        }
        event
    }

    /// Starts the turn of the oldest input queued while a turn ran.
    fn begin_queued(&mut self) {
        let Some((id, text)) = self.queued.pop_front() else {
            return;
        };
        self.input_id = id;
        self.prompt = text;
        self.turn_id = self.rng.hex();
        self.turns += 1;
        self.rounds_left = self.shape.map_or_else(
            || 1 + u32::try_from(self.rng.below(4)).unwrap_or(0),
            |(rounds, _)| rounds,
        );
    }

    /// The events around a wait: the approval and its decision, the
    /// question and its answer. Before the journal is live a decision or
    /// an answer is made at once.
    fn wait_event(&mut self) -> (Event, Step) {
        match self.step {
            Step::Approval => {
                self.waiting_on = self.rng.hex();
                let event = template(json!({"seq": 1, "time": "2026-10-18T12:00:00+02:00",
                    "type": "approval", "approval": {"id": self.waiting_on,
                        "call_id": self.call_id, "tool": "shell",
                        "effect": "runs a command in the workspace"}}));
                (event, Step::Decision)
            }
            Step::Decision => {
                let (approved, reason) = match self.resolution.take() {
                    Some(Resolution::Decision { approved, reason }) => (approved, reason),
                    _ => (true, String::new()),
                };
                self.denied = !approved;
                let event = template(json!({"seq": 1, "time": "2026-10-18T12:00:00+02:00",
                    "type": "decision", "decision": {"approval": self.waiting_on,
                        "approved": approved, "reason": reason}}));
                (event, Step::Result)
            }
            Step::Ask => {
                self.waiting_on = self.rng.hex();
                let event = template(json!({"seq": 1, "time": "2026-10-18T12:00:00+02:00",
                    "type": "question", "question": {"id": self.waiting_on,
                        "call_id": self.call_id, "questions": [
                            {"question": "Which way?", "options": [
                                {"title": "one", "recommended": true}, {"title": "two"}]}]}}));
                (event, Step::Reply)
            }
            _ => {
                let answers = match self.resolution.take() {
                    Some(Resolution::Reply(answers)) => answers,
                    _ => vec![Reply {
                        options: vec![0],
                        text: String::new(),
                    }],
                };
                let event = template(json!({"seq": 1, "time": "2026-10-18T12:00:00+02:00",
                    "type": "answer", "answer": {"question": self.waiting_on, "answers": answers}}));
                (event, Step::Result)
            }
        }
    }

    /// The next persisted event, with no frames.
    pub(crate) fn persisted(&mut self) -> Event {
        self.seq += 1;
        let (event, next) = match self.step {
            Step::Session => {
                let mut event = self.templates.session.clone();
                if let Some(session) = event.session.as_mut() {
                    session.id.clone_from(&self.id);
                    session.incarnation = Some(self.id.clone());
                    session.cwd.clone_from(&self.cwd);
                }
                (event, Step::Input)
            }
            Step::Input if !self.queued.is_empty() => {
                // the input was recorded when it was queued: the turn
                // that runs it starts without recording it again.
                self.seq -= 1;
                self.begin_queued();
                self.step = Step::TurnStart;
                return self.persisted();
            }
            Step::Input => (self.input_event(), Step::TurnStart),
            Step::TurnStart => {
                let mut event = self.templates.turn_start.clone();
                if let Some(start) = event.turn_start.as_mut() {
                    start.id.clone_from(&self.turn_id);
                }
                (event, Step::Prompt)
            }
            Step::Prompt => {
                let mut event = self.templates.message.clone();
                if let Some(message) = event.message.as_mut() {
                    message.input.clone_from(&self.input_id);
                    message.text.clone_from(&self.prompt);
                }
                (event, Step::Call)
            }
            Step::Call => {
                self.rounds_made += 1;
                let (n, waits) = (self.rounds_made, self.waits);
                let approving =
                    waits.approval_every > 0 && n % u64::from(waits.approval_every) == 0;
                self.asking = !approving
                    && waits.question_every > 0
                    && n % u64::from(waits.question_every) == 0;
                let next = if approving {
                    Step::Approval
                } else if self.asking {
                    Step::Ask
                } else {
                    Step::Result
                };
                (self.call_event(), next)
            }
            Step::Approval | Step::Decision | Step::Ask | Step::Reply => self.wait_event(),
            Step::Result => {
                let event = self.result_event();
                self.rounds_left -= 1;
                (
                    event,
                    if self.rounds_left == 0 {
                        Step::Answer
                    } else {
                        Step::Call
                    },
                )
            }
            Step::Answer => {
                let mut event = self.templates.message.clone();
                if let Some(message) = event.message.as_mut() {
                    "assistant".clone_into(&mut message.role);
                    message.input.clear();
                    if self.streamed.is_empty() && self.rich {
                        let bytes = 100 + self.rng.below(300);
                        message.text.push_str("## Result\n\n");
                        words(&mut self.rng, &mut message.text, bytes);
                        message.text.push_str(
                            "\n\n- the **change** is in `src/lib.rs`\n- it passes the *tests*\n\n\
                             ```rust\nfn main() {\n    println!(\"done\");\n}\n```\n\n\
                             | file | lines |\n| --- | ---: |\n| src/lib.rs | 2 |\n",
                        );
                    } else if self.streamed.is_empty() {
                        let bytes = 100 + self.rng.below(400);
                        words(&mut self.rng, &mut message.text, bytes);
                    } else {
                        message.text.clone_from(&self.streamed);
                    }
                }
                self.streamed.clear();
                (event, Step::TurnEnd)
            }
            Step::TurnEnd => {
                let mut event = self.templates.turn_end.clone();
                if let Some(end) = event.turn_end.as_mut() {
                    end.id.clone_from(&self.turn_id);
                }
                (event, Step::Input)
            }
        };
        let mut event = event;
        self.stamp(&mut event);
        self.step = next;
        event
    }
}

#[cfg(test)]
mod tests {
    use ev_protocol::{Entry, Item, Note, Reply, Transcript};

    use super::*;

    fn generate(seed: u64, persisted: u64, frames: bool) -> (Journal, Vec<Signal>) {
        let mut journal = Journal::new(seed, "abc", "/work");
        let mut out = Vec::new();
        // end on a turn boundary, so every call has its result.
        while journal.seq() < persisted || !journal.at_boundary() {
            journal.step(&mut out, frames);
        }
        (journal, out)
    }

    #[test]
    fn stale_goal_expectations_do_not_change_the_journal() {
        use ev_protocol::command::ExpectGoal;
        let mut journal = Journal::new(1, "s", "/work");
        let mut out = Vec::new();
        journal
            .goal(
                GoalCommand::Set {
                    id: "a".into(),
                    objective: "first".into(),
                    expect: ExpectGoal::Absent {},
                    take_control: false,
                },
                &mut out,
            )
            .unwrap();
        let current = ExpectGoal::Matching {
            id: "a".into(),
            objective: "first".into(),
            finished: false,
        };
        journal
            .goal(
                GoalCommand::Edit {
                    objective: "revised".into(),
                    expect: current.clone(),
                },
                &mut out,
            )
            .unwrap();
        let count = out.len();
        assert!(journal.goal(GoalCommand::Clear(current), &mut out).is_err());
        assert_eq!(out.len(), count);
        assert_eq!(journal.goal.as_ref().unwrap().objective, "revised");
    }

    #[test]
    fn fifty_thousand_events_fold_without_an_error() {
        for frames in [false, true] {
            let (journal, signals) = generate(7, 50_000, frames);
            let mut transcript = Transcript::default();
            let mut persisted = 0u64;
            let mut last_seq = 0;
            for signal in signals {
                let Signal::Event(event) = signal else {
                    panic!("only events");
                };
                if event.persisted() {
                    assert_eq!(event.seq, last_seq + 1, "sequence rises by one");
                    last_seq = event.seq;
                    persisted += 1;
                }
                drop(transcript.fold_owned(event));
            }
            assert_eq!(persisted, journal.seq());
            assert!(persisted >= 50_000);
            let mut errors = 0;
            let (mut turns, mut calls, mut results) = (0, 0, 0);
            for entry in &transcript.entries {
                match entry {
                    Entry::Turn(turn) => {
                        turns += 1;
                        assert!(turn.end.is_some(), "every turn ended");
                        for item in &turn.items {
                            match item {
                                Item::Tool(tool) => {
                                    calls += 1;
                                    results += u64::from(tool.result.is_some());
                                }
                                Item::Note(Note::Error(_)) => errors += 1,
                                _ => {}
                            }
                        }
                    }
                    Entry::Note(Note::Error(_)) => errors += 1,
                    _ => {}
                }
            }
            assert_eq!(errors, 0, "no fold error (frames: {frames})");
            assert_eq!(turns, journal.turns);
            assert_eq!(calls, journal.calls);
            assert_eq!(results, calls, "every tool call got its result");
        }
    }

    #[test]
    fn the_same_seed_gives_the_same_journal() {
        let (_, a) = generate(3, 500, true);
        let (_, b) = generate(3, 500, true);
        assert_eq!(a, b);
        let (_, c) = generate(4, 500, true);
        assert_ne!(a, c);
    }

    #[test]
    fn frames_continue_the_text_and_the_message_clears_it() {
        let (_, signals) = generate(5, 200, true);
        let mut streamed = ev_protocol::Streamed::default();
        let mut max_len = 0;
        for signal in signals {
            let Signal::Event(event) = signal else {
                continue;
            };
            streamed.apply(&event);
            assert!(!streamed.gap, "a frame never skips text");
            max_len = max_len.max(streamed.text.len());
        }
        assert!(max_len > 20, "frames streamed some text");
    }

    #[test]
    fn outputs_are_one_to_two_hundred_lines() {
        let (_, signals) = generate(9, 2000, false);
        let mut seen = std::collections::BTreeSet::new();
        for signal in signals {
            let Signal::Event(event) = signal else {
                continue;
            };
            if let Some(message) = event.message.as_ref().filter(|m| m.role == "tool") {
                seen.insert(message.text.lines().count());
            }
        }
        assert!(seen.iter().all(|n| (1..=200).contains(n)));
        assert!(seen.len() > 50, "output lengths vary");
    }

    fn folded(signals: Vec<Signal>) -> Transcript {
        let mut transcript = Transcript::default();
        for signal in signals {
            if let Signal::Event(event) = signal {
                drop(transcript.fold_owned(event));
            }
        }
        transcript
    }

    fn items(transcript: &Transcript) -> Vec<&Item> {
        transcript
            .entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Turn(turn) => Some(turn),
                _ => None,
            })
            .flat_map(|turn| &turn.items)
            .collect()
    }

    fn no_errors(transcript: &Transcript) {
        let errors = items(transcript)
            .into_iter()
            .filter(|item| matches!(item, Item::Note(Note::Error(_))))
            .count();
        assert_eq!(errors, 0, "the journal folds cleanly");
        assert!(
            transcript
                .entries
                .iter()
                .all(|entry| !matches!(entry, Entry::Note(Note::Error(_))))
        );
    }

    fn waiting_journal(waits: Waits) -> Journal {
        let mut journal = Journal::new(3, "abc", "/w").with_waits(waits);
        journal.go_live();
        journal
    }

    /// Steps until the journal blocks on a wait; the id it waits on.
    fn until_waiting(journal: &mut Journal, out: &mut Vec<Signal>) -> String {
        for _ in 0..500 {
            if journal.waiting() {
                return journal.waiting_on.clone();
            }
            journal.step(out, false);
        }
        panic!("the journal never waited");
    }

    const DECIDE_EVERY: Waits = Waits {
        approval_every: 2,
        question_every: 0,
    };

    #[test]
    fn a_replay_decides_and_answers_its_waits_at_once() {
        let mut journal = Journal::new(3, "abc", "/w").with_waits(Waits {
            approval_every: 3,
            question_every: 5,
        });
        let mut out = Vec::new();
        while journal.seq() < 5000 || !journal.at_boundary() {
            journal.step(&mut out, false);
        }
        let transcript = folded(out);
        no_errors(&transcript);
        let all = items(&transcript);
        let approvals = all
            .iter()
            .filter(|i| {
                matches!(
                    i,
                    Item::Approval {
                        decision: Some(_),
                        ..
                    }
                )
            })
            .count();
        let questions = all
            .iter()
            .filter(|i| {
                matches!(
                    i,
                    Item::Question {
                        answer: Some(_),
                        ..
                    }
                )
            })
            .count();
        assert!(approvals > 100 && questions > 50, "{approvals} {questions}");
        assert!(
            !all.iter().any(|i| matches!(
                i,
                Item::Approval { decision: None, .. } | Item::Question { answer: None, .. }
            )),
            "none is left waiting"
        );
    }

    #[test]
    fn a_live_journal_waits_for_its_decision() {
        let mut journal = waiting_journal(DECIDE_EVERY);
        let mut out = Vec::new();
        let id = until_waiting(&mut journal, &mut out);
        let waiting_at = out.len();
        journal.step(&mut out, true);
        assert_eq!(out.len(), waiting_at, "a waiting journal writes nothing");
        let wrong = journal.handle(
            Command::Decide {
                approval: "nope".into(),
                approved: true,
                reason: String::new(),
            },
            "me",
            &mut out,
        );
        assert!(wrong.is_err() && out.len() == waiting_at);
        journal
            .handle(
                Command::Decide {
                    approval: id.clone(),
                    approved: false,
                    reason: "no".into(),
                },
                "me",
                &mut out,
            )
            .expect("the decision");
        assert_eq!(out.len(), waiting_at + 1, "the decision event, at once");
        assert!(!journal.waiting());
        for _ in 0..40 {
            journal.step(&mut out, false);
        }
        let transcript = folded(out);
        no_errors(&transcript);
        assert!(items(&transcript).iter().any(|item| matches!(item,
            Item::Approval { approval, decision: Some(d), .. } if approval.id == id && !d.approved)));
        // the denied call's result says so.
        assert!(items(&transcript).iter().any(|item| matches!(item,
            Item::Tool(tool) if tool.result.as_ref().is_some_and(|r| r.failed))));
    }

    #[test]
    fn a_live_journal_waits_for_its_answer() {
        let mut journal = waiting_journal(Waits {
            approval_every: 0,
            question_every: 1,
        });
        let mut out = Vec::new();
        let id = until_waiting(&mut journal, &mut out);
        journal
            .handle(
                Command::Answer {
                    question: id.clone(),
                    answers: vec![Reply {
                        options: vec![1],
                        text: "two".into(),
                    }],
                },
                "me",
                &mut out,
            )
            .expect("the answer");
        for _ in 0..30 {
            journal.step(&mut out, false);
        }
        let transcript = folded(out);
        no_errors(&transcript);
        assert!(items(&transcript).iter().any(|item| matches!(item,
            Item::Question { question, answer: Some(a), .. }
                if question.id == id && a.answers[0].options == [1])));
    }

    #[test]
    fn an_interrupt_ends_the_open_turn_and_the_journal_goes_on() {
        let mut journal = waiting_journal(DECIDE_EVERY);
        let mut out = Vec::new();
        // not while no turn runs.
        assert!(
            journal
                .handle(
                    Command::Interrupt {
                        turn: String::new(),
                        take_control: false
                    },
                    "me",
                    &mut out
                )
                .is_err()
        );
        until_waiting(&mut journal, &mut out);
        journal
            .handle(
                Command::Interrupt {
                    turn: String::new(),
                    take_control: false,
                },
                "me",
                &mut out,
            )
            .expect("an open turn");
        assert!(!journal.waiting());
        // later turns would wait again at the next approval.
        journal.waits = Waits::default();
        for _ in 0..200 {
            journal.step(&mut out, false);
        }
        let transcript = folded(out);
        no_errors(&transcript);
        let ended: Vec<_> = transcript
            .turns()
            .filter_map(|t| t.end.as_ref().map(|(_, end)| end.status.clone()))
            .collect();
        assert_eq!(ended[0], "interrupted");
        assert!(ended.len() > 1, "later turns ran: {ended:?}");
    }

    #[test]
    fn a_submitted_input_starts_the_next_turn_with_its_text() {
        let mut journal = waiting_journal(Waits::default());
        let mut out = Vec::new();
        journal
            .handle(
                Command::Submit {
                    text: "do the thing".into(),
                    id: "in-7".into(),
                    mode: SubmitMode::Queue,
                    attachments: Vec::new(),
                    take_control: false,
                },
                "me",
                &mut out,
            )
            .expect("accepted");
        while journal.seq() < 30 || !journal.at_boundary() {
            journal.step(&mut out, false);
        }
        let transcript = folded(out);
        no_errors(&transcript);
        let first = transcript.turns().next().expect("a turn");
        assert_eq!(first.prompt(), Some("do the thing"));
        assert!(items(&transcript).iter().any(|item| matches!(item,
            Item::User { input, .. } if input == "in-7")));
    }

    #[test]
    fn a_claim_is_a_control_frame() {
        let mut journal = waiting_journal(Waits::default());
        let mut out = Vec::new();
        journal
            .handle(Command::Claim, "me", &mut out)
            .expect("claim");
        let Some(Signal::Event(frame)) = out.first() else {
            panic!("a frame");
        };
        assert_eq!(frame.kind, "control");
        assert!(!frame.persisted());
        assert_eq!(
            frame.control.as_ref().map(|c| c.client.as_str()),
            Some("me")
        );
    }
}
