//! `ev show`: read a session's last answer, turns or input status without
//! attaching, taking control or sending the session a command.

use std::fmt::Write as _;
use std::io::{IsTerminal as _, Write as _};
use std::ops::ControlFlow;

use ev_client::{Client, Signal};
use ev_protocol::{
    COMPACT_LABEL, Entry, Event, Item, Note, TYPE_LIVE, TYPE_TURN_START, ToolCallItem, Transcript,
    Turn,
};
use serde::Serialize;

use crate::app::App;
use crate::{Error, Result, args::Args, selection::single_line, turn::Outcome};

mod shell;
pub(crate) use shell::Shell;

impl App {
    pub fn show(input: &[String]) -> Result<()> {
        let args = Args::plain(
            input,
            &["remote", "last", "input-status"],
            &["answer", "transcript", "json", "plain"],
        )?;
        let app = Self::find()?;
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
        if args.flag("answer") && args.flag("transcript") {
            return Err(Error::Usage(
                "--answer and --transcript are two views; give one".into(),
            ));
        }
        if args.has("input-status") {
            if args.flag("answer") || args.flag("transcript") {
                return Err(Error::Usage(
                    "give one view: --input-status, --answer or --transcript".into(),
                ));
            }
            if !ev_protocol::is_lower_hex(args.get("input-status"), 32) {
                return Err(Error::Usage(
                    "--input-status needs 32 lowercase hexadecimal characters".into(),
                ));
            }
        }
        if args.flag("plain") {
            if !args.flag("transcript") {
                return Err(Error::Usage("--plain requires --transcript".into()));
            }
            if args.flag("json") {
                return Err(Error::Usage(
                    "--plain and --json select different formats".into(),
                ));
            }
        }
        let last = last_turns(&args)?;
        let (client, session, _) = app.locate_to_read(&args, reference)?;
        if args.has("input-status") {
            let status = client.input_status(&session.id, args.get("input-status"))?;
            if status.incarnation != session.incarnation {
                return Err(Error::Message("the session incarnation changed".into()));
            }
            writeln!(std::io::stdout(), "{}", serde_json::to_string(&status)?)?;
            return Ok(());
        }
        let view = if args.flag("transcript") {
            View::Transcript
        } else {
            View::Answer
        };
        let history = History::read(&client, &session.id, view)?;
        match history.view {
            View::Transcript => history.print_turns(last, args.flag("json"), args.flag("plain")),
            View::Answer => history.print_answer(args.flag("json")),
        }
    }
}

fn last_turns(args: &Args) -> Result<usize> {
    if args.has("last") && !args.flag("transcript") {
        return Err(Error::Usage("--last requires --transcript".into()));
    }
    Ok(args.last_count()?.unwrap_or(usize::MAX))
}

enum View {
    Answer,
    Transcript,
}

/// A session's turns, as far as the server's replay of its events went.
struct History {
    session: String,
    view: View,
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

/// A turn of `ev show --transcript --json`: the object `ev ask --json`
/// gives for it, what it was asked, and the tools it called.
#[derive(Serialize)]
struct ShownTurn<'a> {
    #[serde(flatten)]
    outcome: &'a Outcome,
    /// The inputs the turn took, each from its own line, or the command
    /// that started it; a turn that a subagent's result started has none.
    #[serde(skip_serializing_if = "String::is_empty")]
    input: String,
    tools: Vec<Tool<'a>>,
}

/// A tool call of a turn, and how it came out.
#[derive(Serialize)]
pub(crate) struct Tool<'a> {
    name: &'a str,
    pub(crate) status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) exit_code: Option<i64>,
}

impl<'a> ShownTurn<'a> {
    fn new(turn: &'a Turn, outcome: &'a Outcome, transcript: &Transcript) -> Self {
        let mut input = String::new();
        // the request is retired, never delivered as a message.
        if turn.compact_requested() {
            input.push_str(COMPACT_LABEL);
        }
        let mut tools = Vec::new();
        for item in &turn.items {
            match item {
                // a message the server wrote delivers no input.
                Item::User {
                    text, input: id, ..
                } if !id.is_empty() => {
                    if !input.is_empty() {
                        input.push('\n');
                    }
                    input.push_str(text);
                }
                Item::Tool(tool) => tools.push(Tool::new(tool, turn.end.is_some(), transcript)),
                _ => {}
            }
        }
        Self {
            outcome,
            input,
            tools,
        }
    }

    /// The turn as plain text: each line of its input behind `>`, a line
    /// for each tool call, the answer as `ev ask` printed it, and how the
    /// turn ended unless it ended done.
    fn write(&self, text: &mut String) {
        for line in self.input.lines() {
            text.push('>');
            if !line.is_empty() {
                text.push(' ');
                text.push_str(line);
            }
            text.push('\n');
        }
        for tool in &self.tools {
            // the name is the model's text: it stays on its line.
            text.push_str("tool ");
            text.push_str(&single_line(tool.name));
            text.push_str(": ");
            text.push_str(tool.status);
            if let Some(exit) = tool.exit_code {
                let _ = write!(text, " (exit {exit})");
            }
            text.push('\n');
        }
        if let Some(answer) = self.outcome.printed() {
            text.push_str(answer);
            text.push('\n');
        }
        let end = if self.outcome.ended() {
            self.outcome.error()
        } else {
            "turn running"
        };
        if !end.is_empty() {
            // a provider's error can hold more than one line.
            text.push_str(&single_line(end));
            text.push('\n');
        }
    }
}

fn shell_failure(tool: &ToolCallItem, seq: u64, transcript: &Transcript) -> Option<i64> {
    if tool.call.name == "shell" && tool.call.arguments["action"] == "wait" {
        return transcript.shells.wait_failure(transcript.source(seq)?);
    }
    if tool.call.name != "shell"
        || !matches!(
            tool.call.arguments["action"].as_str(),
            None | Some("" | "run" | "poll")
        )
    {
        return None;
    }
    let shell = Shell::at(transcript, seq)?;
    let observation = shell.observation;
    if observation.running != Some(true) {
        let exit = observation.exit_code.filter(|&exit| exit != 0)?;
        if exit < 0
            && shell
                .exit()
                .is_some_and(|e| e.code == exit && e.stop_requested)
        {
            return None;
        }
        return Some(exit);
    }
    if shell.process.origin != observation.at {
        return None;
    }
    let exit = shell.exit();
    let code = exit
        .as_ref()
        .map(|end| end.code)
        .or_else(|| shell.wait_exit(transcript)?.exit_code)?;
    if code == 0 || (code < 0 && exit.is_some_and(|end| end.stop_requested)) {
        return None;
    }
    // only the originating row looks ahead. a poll that reported the exit owns it.
    (!shell.reported_later(transcript, code, false)).then_some(code)
}

impl<'a> Tool<'a> {
    pub(crate) fn new(tool: &'a ToolCallItem, ended: bool, transcript: &Transcript) -> Self {
        // a subagent call returns once its child starts, but the child's work continues.
        let child_runs = tool.child.is_some()
            && transcript
                .delegation_by_call(&tool.call.id)
                .is_some_and(|delegation| !delegation.terminal());
        let (status, exit_code) = match &tool.result {
            _ if child_runs => ("running", None),
            Some(result) if result.skipped => ("skipped", None),
            Some(result) if result.interrupted => ("interrupted", None),
            Some(result) => {
                let exit = shell_failure(tool, result.seq, transcript);
                (
                    if result.failed || exit.is_some() {
                        "failed"
                    } else {
                        "done"
                    },
                    exit,
                )
            }
            // the turn ended before the call's result was recorded.
            None if ended => ("interrupted", None),
            None => ("running", None),
        };
        Self {
            name: &tool.call.name,
            status,
            exit_code,
        }
    }
}

impl History {
    fn new(session: &str, view: View) -> Self {
        Self {
            session: session.to_owned(),
            view,
            transcript: Transcript::default(),
            outcomes: Vec::new(),
        }
    }

    /// Reads the session's events from the first to the end of the replay:
    /// the server's `live` frame, or the close of a closed session. The
    /// stream itself never ends, and `follow` retries a lost one for good;
    /// a command that runs once fails at the first loss instead.
    fn read(client: &Client, session: &str, view: View) -> Result<Self> {
        let mut history = Self::new(session, view);
        let mut failed = None;
        client.follow(session, 0, |signal| {
            let pushed = match signal {
                Signal::Connected | Signal::KeepAlive | Signal::Lineage(_) => {
                    return ControlFlow::Continue(());
                }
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
        } else if let Some(outcome) = self.outcomes.last_mut()
            && !outcome.ended()
        {
            // what comes between two turns is neither's.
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
        if let Some(Note::Error(error)) = note
            && error.seq == seq
        {
            return Err(format!("cannot fold session history: {error}"));
        }
        self.release_tool_output(seq);
        Ok(())
    }

    fn release_tool_output(&mut self, seq: u64) {
        let transcript = &mut self.transcript;
        let answer = matches!(self.view, View::Answer);
        if answer {
            transcript.shells = ev_protocol::Shells::default();
        }
        // the original text determined visibility and shell identity. later
        // delegation updates still compare the subagent's result text.
        if let Some((entry, item)) = transcript.source(seq)
            && let Some(Entry::Turn(turn)) = transcript.entries.get_mut(entry)
            && let Some(Item::Tool(tool)) = turn.items.get_mut(item)
            && (answer || tool.call.name != ev_protocol::SUBAGENT_TOOL)
            && let Some(result) = &mut tool.result
            && result.seq == seq
        {
            result.text = String::new();
            if !answer {
                transcript.shells.release_output((entry, item), seq);
            }
        }
    }

    /// Whether the session still works: a turn runs, or a subagent's
    /// result is yet to start one. A closed session's work is over.
    fn running(&self) -> bool {
        let state = &self.transcript.state;
        !state.closed && state.can_stop()
    }

    /// What the last answering turn that ended came to. Reader compaction
    /// and direct shell runs do not replace a model answer.
    fn last_answer(&self) -> Option<&Outcome> {
        self.transcript
            .turns()
            .zip(&self.outcomes)
            .filter(|(turn, outcome)| {
                outcome.ended() && !turn.compact_requested() && !turn.is_human_shell()
            })
            .last()
            .map(|(_, outcome)| outcome)
    }

    /// Prints the answer of the last turn that ended as `ev ask` printed
    /// it, or as `ev ask --json` would, and fails as ask does unless that
    /// turn ended done.
    fn print_answer(&self, json: bool) -> Result<()> {
        let running = self.running();
        let Some(outcome) = self.last_answer() else {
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

    /// Select the same turns for all three presentations.
    fn turns(&self, last: usize) -> impl Iterator<Item = (&Turn, &Outcome)> {
        // both grow by one at each turn's start.
        self.transcript
            .turns()
            .zip(&self.outcomes)
            .skip(self.outcomes.len().saturating_sub(last))
    }

    fn print_turns(&self, last: usize, json: bool, plain: bool) -> Result<()> {
        let stdout = std::io::stdout().lock();
        let terminal = !json && !plain && stdout.is_terminal();
        let mut out = std::io::BufWriter::with_capacity(64 << 10, stdout);
        if terminal {
            let mut view = crate::terminal::TerminalTranscript::for_stdout(out.get_ref());
            for (turn, outcome) in self.turns(last) {
                view.turn(&mut out, &self.transcript, turn, outcome)?;
            }
        } else {
            self.write_turns(last, json, &mut out)?;
        }
        Ok(out.flush()?)
    }

    /// Writes the turns as they are formatted, so the output is never
    /// held whole: plain text with an empty line between two, or JSON.
    fn write_turns(&self, last: usize, json: bool, out: &mut impl std::io::Write) -> Result<()> {
        let turns = self
            .turns(last)
            .map(|(turn, outcome)| ShownTurn::new(turn, outcome, &self.transcript));
        if json {
            use serde::Serializer as _;
            serde_json::Serializer::new(&mut *out).collect_seq(turns)?;
            return Ok(out.write_all(b"\n")?);
        }
        let mut text = String::new();
        for (index, turn) in turns.enumerate() {
            text.clear();
            if index > 0 {
                text.push('\n');
            }
            turn.write(&mut text);
            out.write_all(text.as_bytes())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    mod terminal;

    use serde_json::{Value, json};

    use super::*;

    /// The history of a session whose log is `events` after its first.
    fn history(events: &[Value]) -> History {
        history_in(View::Transcript, events)
    }

    fn history_in(view: View, events: &[Value]) -> History {
        let mut history = History::new("abc", view);
        let first = json!({"type": "session", "session": {"id": "abc", "cwd": "/"}});
        for (index, event) in std::iter::once(&first).chain(events).enumerate() {
            let mut event = event.clone();
            event["seq"] = (index + 1).into();
            event["time"] = "2026-11-13T00:00:00Z".into();
            let event = serde_json::from_value(event).unwrap();
            history.push(event).unwrap();
        }
        history
    }

    fn input(id: &str, text: &str) -> Value {
        json!({"type": "input", "input": {"id": id, "text": text, "mode": "queue"}})
    }

    fn start(id: &str) -> Value {
        json!({"type": "turn.start", "turn_start": {"id": id}})
    }

    fn message(body: &Value) -> Value {
        json!({"type": "message", "message": body})
    }

    fn user(input: &str, text: &str) -> Value {
        message(&json!({"role": "user", "input": input, "text": text}))
    }

    fn says(text: &str) -> Value {
        message(&json!({"role": "assistant", "text": text}))
    }

    fn calls(id: &str, name: &str) -> Value {
        let call = json!({"id": id, "name": name, "arguments": {}});
        message(&json!({"role": "assistant", "text": "working", "tool_calls": [call]}))
    }

    fn result(call: &str, outcome: &str) -> Value {
        let mut body = json!({"role": "tool", "tool_call_id": call, "text": "output"});
        if !outcome.is_empty() {
            body[outcome] = true.into();
        }
        message(&body)
    }

    fn end(id: &str, status: &str, error: &str) -> Value {
        json!({"type": "turn.end", "turn_end": {"id": id, "status": status, "error": error}})
    }

    impl History {
        /// What `ev show --transcript` prints.
        fn text(&self) -> String {
            let mut out = Vec::new();
            self.write_turns(usize::MAX, false, &mut out).unwrap();
            String::from_utf8(out).unwrap()
        }
    }

    /// What `ev show --transcript --json` prints, one array on a line.
    fn turns(history: &History) -> Value {
        let mut out = Vec::new();
        history.write_turns(usize::MAX, true, &mut out).unwrap();
        assert_eq!(out.pop(), Some(b'\n'));
        serde_json::from_slice(&out).unwrap()
    }

    /// A reader that leaves after taking as many bytes as it holds.
    struct Closes(usize);
    impl std::io::Write for Closes {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if self.0 == 0 {
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
            let n = buf.len().min(self.0);
            self.0 -= n;
            Ok(n)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_reader_that_leaves_midway_is_a_closed_pipe_in_both_formats() {
        let long = "a".repeat(4096);
        let history = history(&[
            input("i1", "go"),
            start("t1"),
            user("i1", "go"),
            says(&long),
            end("t1", "done", ""),
        ]);
        for json in [true, false] {
            let error = history.write_turns(1, json, &mut Closes(1000)).unwrap_err();
            // the serializer's own error would make it a failure, exit 1.
            assert!(
                matches!(&error, Error::Io(io) if io.kind() == std::io::ErrorKind::BrokenPipe),
                "{json}: {error:?}"
            );
        }
    }

    #[test]
    fn a_running_turn_is_shown_as_far_as_it_went() {
        let history = history(&[
            input("i1", "first"),
            start("t1"),
            user("i1", "first"),
            says("first answer"),
            end("t1", "done", ""),
            input("i2", "second\n\nthird"),
            start("t2"),
            user("i2", "second\n\nthird"),
            calls("c1", "shell"),
            result("c1", ""),
            says("so far"),
            // a name is the model's to write.
            calls("c2", "odd\nname"),
        ]);
        assert!(history.running());
        assert_eq!(
            history.text(),
            "> first\nfirst answer\n\n\
             > second\n>\n> third\ntool shell: done\ntool odd name: running\nso far\nturn running\n"
        );
        // what is not known yet of the turn is left out.
        assert_eq!(
            turns(&history)[1],
            json!({
                "session": "abc", "answer": "so far", "input": "second\n\nthird",
                "tools": [{"name": "shell", "status": "done"},
                    {"name": "odd\nname", "status": "running"}],
            })
        );
    }

    #[test]
    fn a_turn_that_did_not_end_done_says_how() {
        let history = history(&[
            input("i1", "go"),
            start("t1"),
            user("i1", "go"),
            calls("c1", "read"),
            result("c1", "failed"),
            calls("c2", "shell"),
            result("c2", "interrupted"),
            calls("c3", "edit"),
            result("c3", "skipped"),
            calls("c4", "shell"),
            end("t1", "interrupted", ""),
            input("i2", "again"),
            start("t2"),
            user("i2", "again"),
            end("t2", "error", "provider said no\nand why"),
        ]);
        assert!(!history.running());
        assert_eq!(
            history.text(),
            "> go\ntool read: failed\ntool shell: interrupted\ntool edit: skipped\n\
             tool shell: interrupted\nturn interrupted\n\n\
             > again\nturn error: provider said no and why\n"
        );
        let turns = turns(&history);
        assert_eq!(turns[0]["status"], "interrupted");
        assert_eq!(turns[0]["error"], "turn interrupted");
        assert_eq!(turns[1]["error"], "turn error: provider said no\nand why");
        assert_eq!(turns[1]["tools"], json!([]));
    }

    #[test]
    fn the_input_is_what_was_sent_and_no_more() {
        let history = history(&[
            input("i1", "first"),
            start("t1"),
            user("i1", "first"),
            // what the server tells the model is no one's input.
            message(&json!({"role": "user", "text": "a notice"})),
            input("i2", "second"),
            user("i2", "second"),
            says("answer"),
            end("t1", "done", ""),
            start("t2"),
            message(&json!({"role": "user", "text": "a notice"})),
            says("more"),
            end("t2", "done", ""),
        ]);
        let turns = turns(&history);
        assert_eq!(turns[0]["input"], "first\nsecond");
        assert_eq!(turns[1].get("input"), None);
        assert_eq!(history.text(), "> first\n> second\nanswer\n\nmore\n");
    }

    #[test]
    fn delegation_replay_preserves_ordered_show_output() {
        let mut events = Vec::new();
        for (call, status) in [
            ("first", ev_protocol::TURN_FAILED),
            ("second", ev_protocol::TURN_DONE),
        ] {
            let child = ev_protocol::child_id("abc", call);
            let report = ev_protocol::DelegationState {
                child: child.clone(),
                status: status.into(),
                ..Default::default()
            }
            .result_text();
            events.extend([
                input(call, call),
                start(call),
                user(call, call),
                calls(call, "subagent"),
                json!({"type":"delegation","delegation":{"action":"start","call":call,
                    "child":child,"task":"test","status":"starting"}}),
                result(call, ""),
                json!({"type":"delegation","delegation":{"action":"update","child":child,"status":status}}),
                message(&json!({"role":"user","delegation":child,"text":report})),
                says(call),
                end(call, "done", ""),
            ]);
        }
        let history = history(&events);
        assert_eq!(
            history.text(),
            "> first\ntool subagent: failed\nfirst\n\n> second\ntool subagent: done\nsecond\n"
        );
        assert_eq!(
            turns(&history),
            json!([
                {"session":"abc","turn":"first","answer":"first","status":"done","input":"first",
                    "usage":ev_protocol::Usage::default(),"tools":[{"name":"subagent","status":"failed"}]},
                {"session":"abc","turn":"second","answer":"second","status":"done","input":"second",
                    "usage":ev_protocol::Usage::default(),"tools":[{"name":"subagent","status":"done"}]}
            ])
        );
        assert_eq!(history.last_answer().unwrap().printed(), Some("second"));
        assert!(!history.running());
    }

    #[test]
    fn delegation_status_uses_the_call_not_merely_a_child_link() {
        let delegation = |action, call, status| {
            let child = ev_protocol::child_id("abc", call);
            json!({"type":"delegation","delegation":{
                "action":action,"call":call,"child":child,"task":"test",
                "status":status
            }})
        };
        let history = history(&[
            start("first"),
            calls("active", "subagent"),
            delegation("start", "active", "starting"),
            delegation("update", "active", "running"),
            result("active", ""),
            says("first answer"),
            end("first", "done", ""),
            start("second"),
            calls("finished", "subagent"),
            delegation("start", "finished", "starting"),
            delegation("update", "finished", "done"),
            message(&json!({"role":"assistant","tool_calls":[{
                "id":"unmatched","name":"subagent","arguments":{"session":"other-child"}
            }]})),
            result("unmatched", "failed"),
            says("latest answer"),
            end("second", "done", ""),
        ]);
        let last = "tool subagent: done\ntool subagent: failed\nlatest answer\n";
        assert_eq!(
            history.text(),
            format!("tool subagent: running\nfirst answer\n\n{last}")
        );
        let turns = turns(&history);
        assert_eq!(turns[0]["turn"], "first");
        assert_eq!(
            turns[0]["tools"],
            json!([{"name":"subagent","status":"running"}])
        );
        assert_eq!(turns[1]["turn"], "second");
        assert_eq!(
            turns[1]["tools"],
            json!([
                {"name":"subagent","status":"done"}, {"name":"subagent","status":"failed"}
            ])
        );
        let mut text = Vec::new();
        history.write_turns(1, false, &mut text).unwrap();
        assert_eq!(text, last.as_bytes());
        let mut json = Vec::new();
        history.write_turns(1, true, &mut json).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&json).unwrap(),
            json!([turns[1]])
        );
        assert_eq!(
            history.last_answer().unwrap().printed(),
            Some("latest answer")
        );
        assert!(history.running());
    }

    #[test]
    fn both_views_release_tool_output_after_indexing_the_result() {
        let output = "x".repeat(16 << 10);
        let shell = json!({"id":"proc","running":false,"exit_code":0,"output":output}).to_string();
        let events = [
            start("t1"),
            message(&json!({"role":"assistant","tool_calls":[
                {"id":"s","name":"shell","arguments":{"command":"cat log"}}
            ]})),
            message(&json!({"role":"tool","tool_call_id":"s","text":shell})),
            calls("p", "codemode"),
            json!({"type":"codemode.call","codemode_call":{
                "parent":"p","call":{"id":"r","name":"read","arguments":{"path":"log"}}}}),
            json!({"type":"codemode.result","codemode_result":{"parent":"p","call":"r","text":output}}),
            result("p", ""),
            says("done"),
            end("t1", "done", ""),
        ];
        for view in [View::Answer, View::Transcript] {
            let history = history_in(view, &events);
            assert_eq!(history.last_answer().unwrap().printed(), Some("done"));
            let transcript = &history.transcript;
            for seq in [4, 7, 8] {
                let (entry, item) = transcript.source(seq).unwrap();
                let result = transcript
                    .tool(entry, item)
                    .unwrap()
                    .result
                    .as_ref()
                    .unwrap();
                assert_eq!(result.seq, seq);
                assert_eq!(result.text.capacity(), 0, "retained event {seq}");
            }
            let shell = transcript.source(4).unwrap();
            let process = transcript.shells.process(shell);
            match history.view {
                View::Answer => assert!(process.is_none()),
                View::Transcript => {
                    let process = process.unwrap();
                    assert_eq!(process.id, "proc");
                    let [seen] = &process.observations[..] else {
                        panic!("expected one observation");
                    };
                    assert_eq!((seen.seq, seen.exit_code), (4, Some(0)));
                    assert!(!seen.truncated);
                    assert!(seen.output.is_none());
                }
            }
        }
    }

    #[test]
    fn a_nested_poll_releases_its_output_but_keeps_the_exit_and_source() {
        let output = "x".repeat(16 << 10);
        let observed = |running, exit_code| {
            json!({"id":"sh1", "running":running, "exit_code":exit_code, "output":output})
                .to_string()
        };
        let history = history(&[
            start("t"),
            calls("p", "codemode"),
            json!({"type":"codemode.call","codemode_call":{
                "parent":"p","call":{"id":"s","name":"shell","arguments":{"command":"cargo test"}}}}),
            json!({"type":"codemode.result","codemode_result":{"parent":"p","call":"s","text":observed(true, None)}}),
            json!({"type":"codemode.call","codemode_call":{
                "parent":"p","call":{"id":"r","name":"shell","arguments":{"action":"poll","id":"sh1"}}}}),
            json!({"type":"codemode.result","codemode_result":{"parent":"p","call":"r","text":observed(false, Some(7))}}),
            result("p", ""),
            end("t", "done", ""),
        ]);
        let transcript = &history.transcript;
        for seq in [5, 7] {
            let shell = Shell::at(transcript, seq).unwrap();
            assert_eq!(shell.process.origin, transcript.source(5).unwrap());
            assert_eq!(shell.observation.at, transcript.source(seq).unwrap());
            assert!(shell.observation.output.is_none());
            let (entry, item) = shell.observation.at;
            let tool = transcript.tool(entry, item).unwrap();
            assert_eq!(tool.result.as_ref().unwrap().text.capacity(), 0);
        }
        assert!(history.text().contains("tool shell: failed (exit 7)"));
        assert_eq!(turns(&history)[0]["tools"][2]["exit_code"], 7);
    }

    #[test]
    fn a_fork_of_a_hidden_result_keeps_its_place_in_the_answer_view() {
        let history = history_in(
            View::Answer,
            &[
                start("t1"),
                calls("c", "read"),
                message(
                    &json!({"role":"tool","tool_call_id":"c","text":"Voice discussion context (old)"}),
                ),
                says("previous answer"),
                end("t1", "done", ""),
                json!({"type":"input","input":{"id":"i","mode":"queue","compact":true}}),
                start("t2"),
                // the hidden result has no visible source. Its fork note lands in t2.
                json!({"type":"fork.created","fork_created":{
                "session":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","seq":4,"title":"branch"}}),
                json!({"type":"discard","discard":{"input":"i","reason":ev_protocol::COMPACT_REQUESTED}}),
                end("t2", "done", ""),
            ],
        );
        // the first item was the fork note, so t2 supplies the empty answer.
        assert_eq!(history.last_answer().unwrap().printed(), None);
    }

    /// A reader's `/compact` is a turn of its own that says nothing.
    #[test]
    fn a_compaction_is_a_turn_but_has_no_answer() {
        let request = json!({"type": "input",
            "input": {"id": "i2", "mode": "queue", "compact": true}});
        let history = history(&[
            input("i1", "first"),
            start("t1"),
            user("i1", "first"),
            says("first answer"),
            end("t1", "done", ""),
            request,
            start("t2"),
            json!({"type": "discard",
                "discard": {"input": "i2", "reason": ev_protocol::COMPACT_REQUESTED}}),
            json!({"type": "compact", "compact": {"summary": "so far", "start": 1}}),
            end("t2", "done", ""),
        ]);
        assert_eq!(history.text(), "> first\nfirst answer\n\n> /compact\n");
        let answer = history.last_answer().unwrap();
        assert_eq!(answer.printed(), Some("first answer"));
    }

    #[test]
    fn a_completed_shell_call_reports_its_nonzero_process_exit() {
        let history = history(&[
            start("t1"),
            message(&json!({"role":"assistant","tool_calls":[
                {"id":"c1","name":"shell","arguments":{"action":"run","command":"exit 7"}}
            ]})),
            message(&json!({"role":"tool","tool_call_id":"c1","failed":false,
                "text":r#"{"id":"sh1","running":false,"exit_code":7,"output":"fixture-error"}"#,
                "facts":{"shell":{"id":"sh1","exit_code":7}}
            })),
            end("t1", "done", ""),
        ]);
        assert_eq!(history.text(), "tool shell: failed (exit 7)\n");
        let transcript = turns(&history);
        assert_eq!(transcript[0]["status"], "done");
        assert_eq!(
            transcript[0]["tools"],
            json!([{"name":"shell","status":"failed","exit_code":7}])
        );
    }

    fn lifecycle(id: &str, mut phase: Value, time: &str) -> Value {
        phase["id"] = json!(id);
        phase["time"] = json!(time);
        json!({"type":"shell.lifecycle","shell_lifecycle":phase})
    }

    fn yielded(id: &str, origin: &str) -> Vec<Value> {
        vec![
            start("t1"),
            message(&json!({"role":"assistant","tool_calls":[
                {"id":"c1","name":"shell","arguments":{"command":"sleep 1; exit 7"}}
            ]})),
            lifecycle(
                id,
                json!({"phase":"started","call_id":origin,"command":"sleep 1; exit 7",
                "cwd":"/","pid":100}),
                "2026-11-13T00:00:00Z",
            ),
            message(&json!({"role":"tool","tool_call_id":"c1",
                "text":r#"{"id":"sh1","running":true,"output":""}"#})),
            end("t1", "done", ""),
        ]
    }

    #[test]
    fn a_yielded_shell_can_exit_without_a_final_poll() {
        let end_time = "2026-11-13T00:00:02Z";
        for (id, origin, exit, stop_time, expected) in [
            ("sh1", "c1", 7, None, Some(7)),
            ("sh1", "c1", -15, None, Some(-15)),
            ("sh1", "c1", 0, None, None),
            ("sh1", "c1", -15, Some("2026-11-13T00:00:01Z"), None),
            ("sh1", "c1", -15, Some("2026-11-13T00:00:03Z"), Some(-15)),
            ("sh2", "c1", 7, None, None),
            ("sh1", "another-call", 7, None, None),
        ] {
            let mut events = yielded(id, origin);
            let exited = lifecycle(
                id,
                json!({"phase":"exited","duration_ms":1000,"exit_code":exit}),
                end_time,
            );
            events.push(exited);
            if let Some(time) = stop_time {
                let stop = lifecycle(id, json!({"phase":"stop_requested","force":false}), time);
                let index = if time > end_time {
                    events.len()
                } else {
                    events.len() - 1
                };
                events.insert(index, stop);
            }
            let history = history(&events);
            let (row, text) = match expected {
                Some(code) => (
                    json!({"name":"shell","status":"failed","exit_code":code}),
                    format!("tool shell: failed (exit {code})\n"),
                ),
                None => (
                    json!({"name":"shell","status":"done"}),
                    "tool shell: done\n".into(),
                ),
            };
            assert_eq!(history.text(), text);
            let transcript = turns(&history);
            assert_eq!(transcript[0]["status"], "done");
            assert_eq!(transcript[0]["tools"], json!([row]));
        }
    }

    #[test]
    fn a_yielded_shell_needs_a_confirmed_exit_and_reports_it_only_once() {
        let mut events = yielded("sh1", "c1");
        assert_eq!(history(&events).text(), "tool shell: done\n");
        let time = "2026-11-13T00:00:01Z";
        events.push(lifecycle(
            "sh1",
            json!({"phase":"tracking_lost","reason":"restart"}),
            time,
        ));
        assert_eq!(history(&events).text(), "tool shell: done\n");
        events.pop();
        events.push(start("t2"));
        for (call, running, exit) in [
            ("p1", true, None),
            ("p2", false, Some(7)),
            ("p3", false, Some(7)),
        ] {
            events.push(message(&json!({"role":"assistant","tool_calls":[
                {"id":call,"name":"shell","arguments":{"action":"poll","id":"sh1"}}
            ]})));
            events.push(message(&json!({"role":"tool","tool_call_id":call,
                "text":json!({"id":"sh1","running":running,"exit_code":exit,"output":""}).to_string()})));
            if running {
                events.push(lifecycle(
                    "sh1",
                    json!({"phase":"exited","duration_ms":1000,"exit_code":7}),
                    time,
                ));
                assert_eq!(
                    history(&events).text(),
                    "tool shell: failed (exit 7)\n\ntool shell: done\nturn running\n"
                );
            }
        }
        events.push(end("t2", "done", ""));
        assert_eq!(
            history(&events).text(),
            "tool shell: done\n\ntool shell: done\ntool shell: failed (exit 7)\ntool shell: failed (exit 7)\n"
        );
    }

    #[test]
    fn a_poll_that_observes_a_requested_signal_does_not_report_failure() {
        let mut events = yielded("sh1", "c1");
        events.extend([
            start("t2"),
            lifecycle(
                "sh1",
                json!({"phase":"stop_requested","force":false}),
                "2026-11-13T00:00:01Z",
            ),
            lifecycle(
                "sh1",
                json!({"phase":"exited","duration_ms":1000,"exit_code":-15}),
                "2026-11-13T00:00:02Z",
            ),
            message(&json!({"role":"assistant","tool_calls":[{
                "id":"p","name":"shell","arguments":{"action":"poll","id":"sh1"}
            }]})),
            message(&json!({"role":"tool","tool_call_id":"p","text":"",
                "facts":{"shell":{"id":"sh1","exit_code":-15}}})),
            end("t2", "done", ""),
        ]);
        assert_eq!(
            history(&events).text(),
            "tool shell: done\n\ntool shell: done\n"
        );
    }

    #[test]
    fn a_legacy_shell_exit_belongs_to_its_observation_and_a_requested_stop_is_done() {
        for (action, status, row) in [
            (
                "poll",
                "failed (exit -9)",
                json!({"name":"shell","status":"failed","exit_code":-9}),
            ),
            ("stop", "done", json!({"name":"shell","status":"done"})),
        ] {
            let history = history(&[
                start("t1"),
                message(&json!({"role":"assistant","tool_calls":[
                    {"id":"c1","name":"shell","arguments":{"command":"sleep 1"}}
                ]})),
                message(&json!({"role":"tool","tool_call_id":"c1",
                    "text":r#"{"id":"sh1","running":true,"output":"starting"}"#})),
                message(&json!({"role":"assistant","tool_calls":[
                    {"id":"c2","name":"shell","arguments":{"action":action,"id":"sh1"}}
                ]})),
                message(&json!({"role":"tool","tool_call_id":"c2",
                    "text":r#"{"id":"sh1","running":false,"exit_code":-9,"output":"finished"}"#})),
                end("t1", "done", ""),
            ]);
            assert_eq!(
                history.text(),
                format!("tool shell: done\ntool shell: {status}\n")
            );
            assert_eq!(
                turns(&history)[0]["tools"],
                json!([{"name":"shell","status":"done"}, row])
            );
        }
    }

    #[test]
    fn only_a_recorded_process_failure_changes_the_tool_row() {
        let exited = r#"{"id":"sh1","running":false,"exit_code":7,"output":"diagnostic"}"#;
        let success = json!({"id":"sh1","exit_code":0});
        let background = json!({"id":"sh1","background":true});
        for (name, text, facts, flag, expected) in [
            ("shell", exited, success, "", "done"),
            ("shell", exited, background, "", "done"),
            ("shell", exited, Value::Null, "skipped", "skipped"),
            ("shell", exited, Value::Null, "interrupted", "interrupted"),
            ("shell", "could not start", Value::Null, "failed", "failed"),
            ("shell", r#"{"exit_code":7}"#, Value::Null, "", "done"),
            ("read", exited, Value::Null, "", "done"),
        ] {
            let mut body =
                json!({"role":"tool","tool_call_id":"c1","text":text,"facts":{"shell":facts}});
            if !flag.is_empty() {
                body[flag] = true.into();
            }
            let history = history(&[
                start("t1"),
                message(&json!({"role":"assistant","tool_calls":[
                    {"id":"c1","name":name,"arguments":{"action":"run","command":"example"}}
                ]})),
                message(&body),
                end("t1", "done", ""),
            ]);
            assert_eq!(
                turns(&history)[0]["tools"],
                json!([{"name":name,"status":expected}])
            );
        }
    }

    #[test]
    fn a_direct_shell_run_does_not_replace_the_last_answer() {
        let history = history(&[
            input("i1", "first"),
            start("t1"),
            user("i1", "first"),
            says("first answer"),
            end("t1", "done", ""),
            json!({"type":"input","input":{
                "id":"shell1","text":"printf hello","mode":"queue",
                "from":ev_protocol::INPUT_FROM_HUMAN_SHELL
            }}),
            json!({"type":"turn.start","turn_start":{"id":"shell1","human_shell":true}}),
            json!({"type":"discard","discard":{
                "input":"shell1","reason":ev_protocol::HUMAN_SHELL_CONSUMED
            }}),
            message(&json!({"role":"assistant","human_shell":true,"tool_calls":[
                {"id":"c1","name":"shell","arguments":{"action":"run","command":"printf hello"}}
            ]})),
            message(&json!({"role":"tool","human_shell":true,"tool_call_id":"c1","text":"hello"})),
            end("shell1", "done", ""),
        ]);
        assert_eq!(
            history.last_answer().unwrap().printed(),
            Some("first answer")
        );
    }

    #[test]
    fn a_session_with_no_turn_has_an_empty_transcript() {
        let history = history(&[input("i1", "first")]);
        assert_eq!(history.text(), "");
        assert_eq!(turns(&history), json!([]));
        assert!(!history.running());
    }

    #[test]
    fn an_event_the_fold_refuses_ends_the_reading() {
        let mut history = history(&[input("i1", "first"), start("t1")]);
        let mut stray = end("none", "done", "");
        stray["seq"] = 4.into();
        stray["time"] = "2026-11-13T00:00:00Z".into();
        let refused = history.push(serde_json::from_value(stray).unwrap());
        let why = refused.unwrap_err();
        assert!(
            why.starts_with("cannot fold session history: event 4"),
            "{why}"
        );
    }
}
