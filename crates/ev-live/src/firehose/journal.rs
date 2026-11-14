//! A deterministic, valid session journal, one event at a time.
//!
//! Shape: a `session` event, then turns of `input`, `turn.start`, the
//! user's message, rounds of (assistant message with a tool call, tool
//! result), a closing assistant message and `turn.end`. Persisted
//! sequence numbers rise by one. With frames on, streamed `text` frames
//! (seq 0) come before each assistant message, as a live stream has
//! them. Events are typed values cloned from templates built once, so
//! generating one costs a few string copies, not a JSON parse.

use std::fmt::Write as _;

use ev_protocol::{Event, Time};
use serde_json::{Value, json};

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
    Result,
    Answer,
    TurnEnd,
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
            let most = self.shape.map_or(200, |(_, lines)| lines);
            for line in 0..=self.rng.below(most) {
                message.text.push_str(LINES[self.rng.below(LINES.len())]);
                let _ = writeln!(message.text, " [{line}]");
            }
        }
        event
    }

    /// The next persisted event, with no frames.
    pub(crate) fn persisted(&mut self) -> Event {
        self.seq += 1;
        let (event, next) = match self.step {
            Step::Session => {
                let mut event = self.templates.session.clone();
                if let Some(session) = event.session.as_mut() {
                    session.id.clone_from(&self.id);
                    session.cwd.clone_from(&self.cwd);
                }
                (event, Step::Input)
            }
            Step::Input => {
                self.input_id = self.rng.hex();
                self.turn_id = self.rng.hex();
                self.turns += 1;
                self.rounds_left = self.shape.map_or_else(
                    || 1 + u32::try_from(self.rng.below(4)).unwrap_or(0),
                    |(rounds, _)| rounds,
                );
                let mut event = self.templates.input.clone();
                if let Some(input) = event.input.as_mut() {
                    input.id.clone_from(&self.input_id);
                    let bytes = 40 + self.rng.below(120);
                    words(&mut self.rng, &mut input.text, bytes);
                }
                (event, Step::TurnStart)
            }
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
                    let bytes = 40 + self.rng.below(120);
                    words(&mut self.rng, &mut message.text, bytes);
                }
                (event, Step::Call)
            }
            Step::Call => (self.call_event(), Step::Result),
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
                    if self.streamed.is_empty() {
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
    use ev_protocol::{Entry, Item, Note, Transcript};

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
}
