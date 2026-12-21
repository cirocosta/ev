//! What each model request of a journal had, from the fold that builds the
//! requests: the record range of every line, and the range every recorded
//! reply answered. Nothing here has rules of its own for what is a record.

use std::collections::VecDeque;
use std::ops::Range;

use bytes::Bytes;

use super::{AuthoritativeState, AuthorityError, ReplayTarget, text};

/// Folds journal lines in order and says what each one gave the model.
#[derive(Default)]
pub struct RequestIndex {
    state: AuthoritativeState,
    turns: u32,
    /// The latest prompt of the conversation, not of a repair call.
    prompt: Option<u64>,
    compact: Option<u64>,
    /// Edits the reader saved while calls ran: their notices are recorded
    /// after the calls' results.
    edits: VecDeque<u64>,
}

/// What one line added.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Indexed {
    /// The turn the line is in, or the last one before it; 0 before any.
    pub turn: u32,
    /// The records the line is in the conversation as.
    pub records: Range<usize>,
    /// Records that an earlier line, by its number, is in the conversation
    /// as only from this line on.
    pub late: Vec<(u64, usize)>,
    /// The record that an effort change goes with.
    pub effort: Option<usize>,
    /// The request the line is the reply to.
    pub request: Option<RequestSpan>,
}

/// One model request, as its reply recorded it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestSpan {
    /// The records it sent, in order.
    pub records: Range<usize>,
    /// The `prompt` line with its instructions and tools.
    pub prompt: Option<u64>,
    /// The `compact` line whose checkpoint or summary it began with.
    pub checkpoint: Option<u64>,
    /// The reply says where the records end. A reply of an older server does
    /// not, and the end is where the reply itself was recorded.
    pub recorded: bool,
}

impl RequestIndex {
    /// Folds the next line of the journal.
    ///
    /// # Errors
    /// When the server's own fold refuses the line; the index is then as it
    /// was before it.
    pub fn apply(&mut self, line: &Bytes) -> Result<Indexed, AuthorityError> {
        let refused = |message: String| AuthorityError { seq: 0, message };
        let words = std::str::from_utf8(line).map_err(|error| refused(error.to_string()))?;
        let before = self.state.message_records.len();
        // the reply is recorded into the state it was asked with
        let request = self.request(words);
        self.state.apply_text(words, line)?;
        let after = self.state.message_records.len();
        let kind = Kind::of(words);
        let seq = self.state.view.last_seq;
        match kind {
            Kind::TurnStart => self.turns += 1,
            Kind::Prompt if prompt_scope(words) == "system" => self.prompt = Some(seq),
            Kind::Compact => self.compact = Some(seq),
            _ => {}
        }
        let mut indexed = Indexed {
            turn: self.turns,
            records: before..after,
            request,
            ..Indexed::default()
        };
        match kind {
            Kind::FileEdit if after == before => self.edits.push_back(seq),
            Kind::FileEdit | Kind::TurnStart => {}
            Kind::Effort => {
                indexed.effort = self.state.reasoning_updates.last().map(|&(at, _)| at);
            }
            _ => {
                // the line's own record is first; the rest are the notices
                // that waited for it
                let waiting = self.edits.len().min(after - before);
                let own = after - waiting;
                indexed.records = before..own;
                indexed.late = self.edits.drain(..waiting).zip(own..after).collect();
            }
        }
        Ok(indexed)
    }

    /// The request that the reply `line` answers.
    fn request(&self, line: &str) -> Option<RequestSpan> {
        #[derive(serde::Deserialize)]
        struct Reply {
            message: Message,
        }
        #[derive(serde::Deserialize)]
        struct Message {
            call: Call,
        }
        #[derive(serde::Deserialize)]
        struct Call {
            #[serde(default)]
            model: String,
            record_end: Option<usize>,
        }
        if !line.contains("\"call\"") {
            return None;
        }
        // Claude Code builds its own requests from its own records.
        if self
            .state
            .view
            .prompt
            .as_ref()
            .is_some_and(|prompt| matches!(prompt.scope.as_str(), "append" | "claude-system"))
        {
            return None;
        }
        let call = serde_json::from_str::<Reply>(line).ok()?.message.call;
        let settings = &self.state.session["settings"];
        let provider = match text(settings, "provider") {
            "" => "codex",
            provider => provider,
        };
        let target = ReplayTarget::new(provider, &call.model, true);
        let start = self.state.conversation_start(target);
        let summary = !text(&self.state.compact, "summary").is_empty();
        let end = call.record_end.unwrap_or(self.state.message_records.len());
        Some(RequestSpan {
            records: start..end.max(start),
            prompt: self.prompt,
            checkpoint: self.compact.filter(|_| {
                summary
                    || !self
                        .state
                        .has_incompatible_checkpoint(provider, &call.model)
            }),
            recorded: call.record_end.is_some(),
        })
    }

    /// The folded state, for what a line's meaning depends on.
    pub fn state(&self) -> &AuthoritativeState {
        &self.state
    }
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Kind {
    TurnStart,
    Prompt,
    Compact,
    FileEdit,
    Effort,
    Other,
}

impl Kind {
    fn of(line: &str) -> Self {
        #[derive(serde::Deserialize)]
        struct Tag<'a> {
            #[serde(rename = "type", borrow)]
            kind: std::borrow::Cow<'a, str>,
        }
        match serde_json::from_str::<Tag<'_>>(line)
            .as_ref()
            .map(|tag| &*tag.kind)
        {
            Ok("turn.start") => Self::TurnStart,
            Ok("prompt") => Self::Prompt,
            Ok("compact") => Self::Compact,
            Ok("file.edit") => Self::FileEdit,
            Ok("reasoning.effort") => Self::Effort,
            _ => Self::Other,
        }
    }
}

fn prompt_scope(line: &str) -> String {
    #[derive(serde::Deserialize)]
    struct Line {
        prompt: Scope,
    }
    #[derive(serde::Deserialize)]
    struct Scope {
        #[serde(default)]
        scope: String,
    }
    serde_json::from_str::<Line>(line).map_or_else(|_| String::new(), |line| line.prompt.scope)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn line(seq: u64, kind: &str, key: &str, payload: Value) -> Bytes {
        let mut event = json!({"seq":seq,"time":"2026-12-21T10:00:00Z","type":kind});
        event[key] = payload;
        Bytes::from(format!("{event}\n"))
    }

    fn fold(lines: &[(&str, &str, Value)]) -> Vec<Indexed> {
        let mut index = RequestIndex::default();
        lines
            .iter()
            .enumerate()
            .map(|(at, (kind, key, payload))| {
                index
                    .apply(&line(at as u64 + 1, kind, key, payload.clone()))
                    .unwrap_or_else(|error| panic!("line {}: {error:?}", at + 1))
            })
            .collect()
    }

    fn session() -> (&'static str, &'static str, Value) {
        (
            "session",
            "session",
            json!({"id":"0123456789abcdef0123456789abcdef","cwd":"/w",
                "settings":{"provider":"codex","model":"m","permissions":"full-access"}}),
        )
    }

    fn user(input: &str) -> [(&'static str, &'static str, Value); 3] {
        [
            (
                "input",
                "input",
                json!({"id":input,"text":input,"mode":"queue"}),
            ),
            (
                "turn.start",
                "turn_start",
                json!({"id":format!("t-{input}")}),
            ),
            (
                "message",
                "message",
                json!({"role":"user","text":input,"input":input}),
            ),
        ]
    }

    fn prompt(turn: &str, scope: &str) -> (&'static str, &'static str, Value) {
        (
            "prompt",
            "prompt",
            json!({"turn":turn,"scope":scope,"instructions":"rules","tools":[]}),
        )
    }

    fn reply(model: &str, end: Option<usize>) -> (&'static str, &'static str, Value) {
        let mut call = json!({"start":"2026-12-21T10:00:00Z","model":model});
        if let Some(end) = end {
            call["record_end"] = json!(end);
        }
        (
            "message",
            "message",
            json!({"role":"assistant","text":"done","call":call}),
        )
    }

    fn end(turn: &str) -> (&'static str, &'static str, Value) {
        ("turn.end", "turn_end", json!({"id":turn,"status":"done"}))
    }

    #[test]
    fn a_reply_names_the_records_and_the_prompt_of_its_request() {
        let mut lines = vec![session()];
        lines.extend(user("one"));
        lines.extend([prompt("t-one", "system"), reply("m", Some(1)), end("t-one")]);
        lines.extend(user("two"));
        lines.push(reply("m", Some(3)));
        let all = fold(&lines);
        assert_eq!(all[3].records, 0..1, "the message, not the input before it");
        assert_eq!(all[1].records, 0..0);
        assert_eq!(all[5].records, 1..2);
        let first = all[5].request.clone().unwrap();
        assert_eq!((first.records, first.prompt), (0..1, Some(5)));
        let last = all[10].request.clone().unwrap();
        assert_eq!((last.records, last.prompt), (0..3, Some(5)));
        assert!(last.recorded);
        assert_eq!((all[5].turn, all[10].turn), (1, 2));
    }

    #[test]
    fn a_reply_without_its_record_count_ends_where_it_was_recorded() {
        let mut lines = vec![session()];
        lines.extend(user("one"));
        lines.push(reply("m", None));
        let request = fold(&lines).pop().unwrap().request.unwrap();
        assert_eq!(request.records, 0..1);
        assert!(!request.recorded);
    }

    #[test]
    fn a_checkpoint_stands_for_the_records_before_it_only_for_its_own_model() {
        let compact = (
            "compact",
            "compact",
            json!({"start":2,"replay":{"provider":"codex","model":"m",
                "items":[{"type":"compaction","encrypted_content":"x"}]}}),
        );
        for (model, records, checkpoint) in [("m", 2..3, Some(8)), ("other", 0..3, None)] {
            let mut lines = vec![session()];
            lines.extend(user("one"));
            lines.extend([reply("m", Some(1)), end("t-one")]);
            lines.push(("turn.start", "turn_start", json!({"id":"t-two"})));
            lines.push(compact.clone());
            lines.push(("message", "message", json!({"role":"user","text":"note"})));
            lines.push(reply(model, Some(3)));
            let request = fold(&lines).pop().unwrap().request.unwrap();
            assert_eq!(request.records, records, "{model}");
            assert_eq!(request.checkpoint, checkpoint, "{model}");
        }
    }

    #[test]
    fn every_fixture_folds_with_one_answer_for_each_line() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
        for name in ["idle", "multiturn", "shell", "recall", "subagent", "timed"] {
            let journal = std::fs::read(format!("{root}/{name}.jsonl")).unwrap();
            let mut index = RequestIndex::default();
            let mut state = AuthoritativeState::default();
            let mut next = 0;
            for line in journal.split_inclusive(|&byte| byte == b'\n') {
                let line = Bytes::copy_from_slice(line);
                let words = std::str::from_utf8(&line).unwrap();
                let refused = state.apply_text(words, &line).is_err();
                match index.apply(&line) {
                    Ok(indexed) => {
                        assert!(!refused, "{name}");
                        assert_eq!(indexed.records.start, next, "{name}");
                        next = indexed.records.end + indexed.late.len();
                        assert_eq!(next, state.message_records().len(), "{name}");
                    }
                    Err(_) => assert!(refused, "{name}"),
                }
            }
        }
    }
}
