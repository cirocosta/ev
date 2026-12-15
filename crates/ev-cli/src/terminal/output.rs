//! Recorded shell output, independent of how its feed was rendered.
mod recent;
pub(super) use recent::{Recent, Source, process_id};

use std::collections::VecDeque;
use std::fmt::Write as _;

use ev_protocol::{Event, Message};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation as _};

use super::{Reconnect, Ui, feed};

const BYTES: usize = 64 << 10;
const LINES: usize = 128;

// Match shell lifecycle's call ID budget without relying on a writer's ID spelling.
fn trackable(id: &str) -> bool {
    !id.is_empty() && id.len() <= 1024
}

#[derive(Clone, Copy, Default)]
enum Status {
    #[default]
    None,
    Pending,
    Running,
    Exited(i64),
    StopRequested(Option<i64>),
    TurnInterrupted,
    Unknown,
    Incomplete,
    TrackingLost,
}

#[derive(Default)]
pub(super) struct Output {
    status: Status,
    pending_input: String,
    turn: String,
    command: String,
    call: String,
    stopping: bool,
    process: String,
    tail: Tail,
}

#[derive(Default)]
struct Tail {
    bytes: VecDeque<u8>,
    earlier: bool,
    owner_cut: bool,
    missing_start: bool,
}

fn command_preview(command: &str) -> String {
    if command.is_empty() {
        return String::new();
    }
    let short = feed::grapheme_prefix(command, 256);
    let mut shown = if short
        .chars()
        .any(|c| c.is_control() || super::layout_control(c))
    {
        let mut text = String::from("Command (escaped): ");
        super::files::push_escaped(&mut text, short);
        text
    } else {
        format!("Command: {short}")
    };
    if short.len() < command.len() {
        shown.push('…');
    }
    shown
}

impl Output {
    pub(super) fn record(&mut self, event: &Event) {
        match event.kind.as_str() {
            ev_protocol::TYPE_INPUT => {
                if let Some(input) = &event.input
                    && input.from == ev_protocol::INPUT_FROM_HUMAN_SHELL
                {
                    *self = Self::default();
                    if !trackable(&input.id) {
                        return self.unconfirmed();
                    }
                    self.status = Status::Pending;
                    self.pending_input.clone_from(&input.id);
                }
            }
            ev_protocol::TYPE_TURN_START => {
                if let Some(start) = &event.turn_start {
                    if start.human_shell {
                        *self = Self::default();
                        if !trackable(&start.id) {
                            return self.unconfirmed();
                        }
                        self.status = Status::Pending;
                        self.turn.clone_from(&start.id);
                    } else if matches!(self.status, Status::Pending | Status::Running) {
                        self.unconfirmed();
                    }
                }
            }
            ev_protocol::TYPE_DISCARD => {
                if let Some(discard) = &event.discard
                    && !self.pending_input.is_empty()
                    && discard.input == self.pending_input
                {
                    self.unconfirmed();
                }
            }
            ev_protocol::TYPE_MESSAGE => {
                if let Some(message) = &event.message
                    && message.human_shell
                    && message.role == "assistant"
                    && !self.turn.is_empty()
                {
                    self.call(message);
                }
            }
            ev_protocol::TYPE_TURN_END => {
                if let Some(end) = &event.turn_end
                    && !self.turn.is_empty()
                    && end.id == self.turn
                {
                    if matches!(self.status, Status::Pending | Status::Running) {
                        self.status = if end.human_shell && end.status == "interrupted" {
                            Status::TurnInterrupted
                        } else {
                            Status::Unknown
                        };
                    }
                    self.turn.clear();
                }
            }
            _ => {}
        }
    }

    pub(super) fn unreadable(&mut self) {
        *self = Self {
            status: Status::Incomplete,
            ..Self::default()
        };
    }

    fn unconfirmed(&mut self) {
        self.status = Status::Unknown;
        self.pending_input.clear();
        self.call.clear();
        self.turn.clear();
    }

    fn call(&mut self, message: &Message) {
        let [call] = message.tool_calls.as_slice() else {
            return self.unconfirmed();
        };
        if call.name != "shell" || !trackable(&call.id) || !self.call.is_empty() {
            return self.unconfirmed();
        }
        let action = call.arguments["action"].as_str();
        let matches = match action {
            Some("run") => matches!(self.status, Status::Pending) && self.process.is_empty(),
            Some("poll" | "stop") => {
                matches!(self.status, Status::Running)
                    && call.arguments["id"].as_str() == Some(&self.process)
            }
            _ => false,
        };
        if !matches {
            return self.unconfirmed();
        }
        if action == Some("run")
            && let Some(command) = call.arguments["command"].as_str()
        {
            self.command = command_preview(command);
        }
        self.stopping = action == Some("stop");
        self.call.clone_from(&call.id);
    }

    pub(super) fn result(&mut self, message: &super::compact::Outcome<'_>) {
        if self.turn.is_empty() {
            return;
        }
        if self.call.is_empty() || self.call != message.id {
            return self.unconfirmed();
        }
        self.call.clear();
        let Some(value) = message.shell_value() else {
            return self.unconfirmed();
        };
        let Some((id, output)) = super::feed::shell_body(value) else {
            return self.unconfirmed();
        };
        let facts = message.facts.and_then(|f| f.shell.as_ref());
        if !trackable(id)
            || !self.process.is_empty() && self.process != id
            || facts.is_some_and(|f| !f.id.is_empty() && f.id != id)
        {
            return self.unconfirmed();
        }
        let reported_exit = value["exit_code"].as_i64();
        if facts
            .and_then(|f| f.exit_code)
            .zip(reported_exit)
            .is_some_and(|(a, b)| a != b)
        {
            return self.unconfirmed();
        }
        self.tail.owner_cut |=
            facts.is_some_and(|f| f.truncated) || value["truncated"].as_bool() == Some(true);
        self.tail.append(output);
        if self.process.is_empty() {
            id.clone_into(&mut self.process);
        }
        let running = value["running"].as_bool() == Some(true);
        let exit = reported_exit.or_else(|| facts.and_then(|f| f.exit_code));
        if running && exit.is_none() && !message.failed {
            self.status = Status::Running;
        } else if self.stopping && !running && (exit.is_some() || !message.failed) {
            self.status = Status::StopRequested(exit);
        } else if let Some(code) = exit
            && !running
        {
            self.status = Status::Exited(code);
        } else {
            self.unconfirmed();
        }
    }

    fn display(&mut self, live: bool) -> String {
        self.tail
            .display("Last direct shell output", self.status, &self.command, live)
    }
}

impl Tail {
    fn append(&mut self, chunk: &str) {
        let excess = (self.bytes.len() + chunk.len()).saturating_sub(BYTES);
        self.earlier |= excess != 0;
        let drain = excess.min(self.bytes.len());
        self.bytes.drain(..drain);
        let new = &chunk.as_bytes()[excess - drain..];
        let needed = self.bytes.len() + new.len();
        if self.bytes.capacity() < needed {
            let capacity = (self.bytes.capacity() * 2).max(needed).min(BYTES);
            self.bytes.reserve_exact(capacity - self.bytes.len());
        }
        self.bytes.extend(new);
    }

    fn display(&mut self, title: &str, status: Status, command: &str, live: bool) -> String {
        let mut text = title.to_owned();
        if !live {
            text.push_str(" (last received history; not live)");
        }
        match status {
            Status::Incomplete => {
                text.push_str(
                    "\nSession history is incomplete; the latest direct shell output is unknown.",
                );
                return text;
            }
            Status::None => {
                text.push_str(if live {
                    "\nNo direct shell command recorded."
                } else {
                    "\nNo direct shell command in the history received so far."
                });
                return text;
            }
            Status::Pending => text.push_str(" — awaiting a recorded result"),
            Status::Running => text.push_str(" — last recorded as running"),
            Status::Exited(code) => {
                let _ = write!(text, " — exit {code}");
            }
            Status::StopRequested(Some(code)) => {
                let _ = write!(text, " — exit {code} · stop requested");
            }
            Status::StopRequested(None) => text.push_str(" — stop requested, exit unknown"),
            Status::TurnInterrupted => text.push_str(" — turn interrupted; process exit unknown"),
            Status::Unknown => text.push_str(" — outcome unconfirmed"),
            Status::TrackingLost => text.push_str(" — tracking lost, exit unknown"),
        }
        if !command.is_empty() {
            let _ = write!(text, "\n{command}");
        }
        let bytes = self.bytes.make_contiguous();
        let start = bytes
            .iter()
            .position(|b| b & 0xc0 != 0x80)
            .unwrap_or(bytes.len());
        let mut body =
            std::str::from_utf8(&bytes[start..]).expect("a suffix of UTF-8 shell output");
        if self.earlier {
            body = complete_suffix(body);
        }
        let line_cut = body
            .strip_suffix('\n')
            .unwrap_or(body)
            .rmatch_indices('\n')
            .nth(LINES - 1);
        if let Some((i, _)) = line_cut {
            body = &body[i + 1..];
        }
        if self.owner_cut {
            text.push_str("\nThe shell owner truncated recorded output.");
        }
        if self.missing_start {
            text.push_str("\nEarlier observations are unavailable.");
        }
        if self.earlier || line_cut.is_some() {
            text.push_str("\nEarlier output omitted locally (64 KiB or 128 logical lines).");
        }
        if body.is_empty() {
            if self.bytes.is_empty() {
                text.push_str("\nNo output recorded.");
            }
            return text;
        }
        for line in body.split_terminator('\n') {
            text.push_str("\n│ ");
            text.push_str(&super::display_text(line).replace('\t', "    "));
        }
        text
    }
}

// The ring can start inside a grapheme. Only keep a boundary the Unicode
// cursor can prove without the discarded prefix. Bound each lookbehind even
// for very long regional-indicator runs or joined sequences.
fn complete_suffix(text: &str) -> &str {
    for (at, _) in text.grapheme_indices(true).skip(1) {
        let context = text.ceil_char_boundary(at.saturating_sub(32));
        let mut cursor = GraphemeCursor::new(at + 1, text.len() + 1, true);
        if cursor.is_boundary(&text[context..], context + 1) == Ok(true) {
            return &text[at..];
        }
    }
    ""
}

// The feed indents by two cells. Leave one more for the terminal's wrap
// margin and distinguish hard wraps from newlines emitted by the process.
pub(super) fn append_rows(shown: &mut String, text: &str, columns: Option<usize>, color: bool) {
    let width = columns.map_or(usize::MAX, |c| c.saturating_sub(3));
    let first = feed::paint("  │", "90", color);
    let more = feed::paint("  ┊", "90", color);
    shown.reserve(text.len());
    for line in super::display_text(text).lines() {
        if let Some(body) = line.strip_prefix("│ ") {
            let ranges = feed::wrap_line(body, width.saturating_sub(2), feed::Wrap::Log);
            for (index, range) in ranges.into_iter().enumerate() {
                let gutter = if index == 0 { &first } else { &more };
                let _ = write!(shown, "\n{gutter} {}", &body[range]);
            }
        } else if let Some((label, _)) = line.split_once(": ")
            && matches!(label, "Command" | "Command (escaped)")
        {
            let indent = if width >= label.len() + 12 {
                label.len() + 2
            } else {
                0
            };
            let (label, command) = line.split_at(indent);
            let ranges = feed::wrap_line(command, width - indent, feed::Wrap::Log);
            for (i, r) in ranges.into_iter().enumerate() {
                let prefix = if i == 0 { label } else { "" };
                let _ = write!(shown, "\n  {prefix:indent$}{}", &command[r]);
            }
        } else {
            for r in feed::wrap(line, width) {
                let _ = write!(shown, "\n  {}", &line[r]);
            }
        }
    }
}

impl Ui<'_> {
    pub(super) fn show_output(&mut self, command: &str) -> crate::Result<()> {
        let live = self.live && self.reconnect == Reconnect::None;
        let mut words = command.split_whitespace().skip(1);
        let text = match (words.next(), words.next()) {
            (None, _) => self.recorded_output.display(live),
            (Some(id), None) if recent::process_id(id) => {
                self.recent_output.display(id, &self.state, live)
            }
            _ => return self.print("ev: usage: /output [shID]; draft kept"),
        };
        self.remember(command);
        self.draft.clear();
        self.print_block(&feed::Block::new(feed::Kind::ShellOutput, text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn event(output: &mut Output, kind: &str, key: &str, body: &Value) {
        let event = serde_json::from_value(json!({
            "seq":1,"time":"2026-01-01T01:02:03Z","type":kind,key:body
        }))
        .unwrap();
        output.record(&event);
        if let Some(message) = event.message
            && message.human_shell
            && message.role == "tool"
        {
            output.result(&super::super::compact::Outcome {
                id: &message.tool_call_id,
                text: &message.text,
                failed: message.failed,
                facts: message.facts.as_deref(),
                ..Default::default()
            });
        }
    }

    fn turn(output: &mut Output) {
        event(
            output,
            "turn.start",
            "turn_start",
            &json!({"id":"human","human_shell":true}),
        );
    }

    fn call(output: &mut Output, id: &str, args: &Value) {
        event(
            output,
            "message",
            "message",
            &json!({"role":"assistant","human_shell":true,
            "tool_calls":[{"name":"shell","id":id,"arguments":args}]}),
        );
    }

    fn result(output: &mut Output, id: &str, value: &Value) {
        event(
            output,
            "message",
            "message",
            &json!({"role":"tool","human_shell":true,
            "tool_call_id":id,"text":value.to_string()}),
        );
    }

    #[test]
    fn each_lookup_has_a_separate_heading_and_a_literal_body() {
        let mut group = feed::Grouping::default();
        let block = feed::Block::new(
            feed::Kind::ShellOutput,
            "Shell output sh2 — exit 0\n│ **literal**\n│ \u{1b}[2J".into(),
        );
        let colored = group.append_at(&block, true, Some(40));
        assert!(colored.starts_with("  \x1b[1;36mShell output sh2 — exit 0\x1b[0m\n"));
        assert!(colored.contains("**literal**") && !colored.contains("\x1b[2J"));
        let plain = group.append_at(&block, false, Some(40));
        assert_eq!(
            plain,
            "\n  Shell output sh2 — exit 0\n  │ **literal**\n  │ \\u{1b}[2J"
        );
    }

    #[test]
    fn a_log_wrap_prefers_a_nearby_space_but_keeps_every_character() {
        let body = "1024 filtered out; finished in 0.01s";
        let mut shown = String::new();
        append_rows(&mut shown, &format!("│ {body}"), Some(28), false);
        assert_eq!(shown, "\n  │ 1024 filtered out; \n  ┊ finished in 0.01s");
    }

    #[test]
    fn output_continuations_keep_spaces_empty_lines_and_wide_graphemes() {
        let body = "   a 雪e\u{301}  文字  b";
        let mut shown = String::new();
        append_rows(
            &mut shown,
            &format!("Command: command\n│ {body}\n│ \n│ done"),
            Some(12),
            false,
        );
        assert!(shown.lines().all(|s| feed::cells(s) < 12), "{shown}");
        let joined: String = shown
            .lines()
            .filter_map(|s| s.strip_prefix("  │ ").or_else(|| s.strip_prefix("  ┊ ")))
            .collect();
        assert_eq!(joined, format!("{body}done"));
        assert!(shown.contains("\n  │ \n  │ done"), "{shown}");
        assert!(shown.contains("e\u{301}"), "{shown}");
    }

    #[test]
    fn ordinary_backslashes_and_spaces_survive_command_preview_and_wrapping() {
        let command = r"printf 'two  words\n' && cat dir/file\ name";
        let preview = command_preview(command);
        assert_eq!(preview, format!("Command: {command}"));
        let mut shown = String::new();
        append_rows(&mut shown, &preview, Some(30), false);
        assert!(shown.lines().all(|s| feed::cells(s) < 30), "{shown}");
        let joined: String = shown.lines().skip(1).map(|s| &s[11..]).collect();
        assert_eq!(joined, command);
        shown.clear();
        append_rows(&mut shown, &preview, Some(15), false);
        let narrow: String = shown.lines().skip(1).map(|s| &s[2..]).collect();
        assert_eq!(narrow, preview);
        assert_eq!(
            command_preview("echo \\\nnext"),
            r"Command (escaped): echo \\\nnext"
        );
    }

    #[test]
    fn distinct_poll_and_stop_calls_join_chunks_and_keep_empty_completion() {
        let mut output = Output::default();
        turn(&mut output);
        call(
            &mut output,
            "human-shell-open",
            &json!({"action":"run","command":"echo\nX\u{202e}"}),
        );
        result(
            &mut output,
            "human-shell-open",
            &json!({"id":"sh7","running":true,"output":"par"}),
        );
        assert!(output.display(true).contains("last recorded as running"));
        call(
            &mut output,
            "human-shell-poll",
            &json!({"action":"poll","id":"sh7"}),
        );
        result(
            &mut output,
            "human-shell-poll",
            &json!({"id":"sh7","running":true,"output":"tial\n"}),
        );
        call(
            &mut output,
            "human-shell-stop",
            &json!({"action":"stop","id":"sh7"}),
        );
        result(
            &mut output,
            "human-shell-stop",
            &json!({"id":"sh7","running":false,"exit_code":-9,"output":""}),
        );
        let text = output.display(false);
        assert!(text.contains("not live") && text.contains("exit -9 · stop requested"));
        assert!(text.contains(r"Command (escaped): echo\nX\u{202e}"));
        assert_eq!(
            text.lines()
                .filter(|line| line.starts_with("│ "))
                .collect::<Vec<_>>(),
            ["│ partial"]
        );
    }

    #[test]
    fn new_commands_and_unconfirmed_results_do_not_borrow_other_output() {
        let mut output = Output::default();
        turn(&mut output);
        call(
            &mut output,
            "human-shell-first",
            &json!({"action":"run","command":"first"}),
        );
        result(
            &mut output,
            "human-shell-first",
            &json!({"id":"sh1","running":false,"output":"old","exit_code":0}),
        );
        event(
            &mut output,
            "turn.end",
            "turn_end",
            &json!({"id":"human","human_shell":true,"status":"done"}),
        );
        event(
            &mut output,
            "message",
            "message",
            &json!({"role":"tool","tool_call_id":"human-shell-first","text":"foreign"}),
        );
        assert!(output.display(true).contains("│ old"));
        event(
            &mut output,
            "input",
            "input",
            &json!({"id":"new","from":"human_shell","mode":"queue","text":"second"}),
        );
        let pending = output.display(true);
        assert!(pending.contains("awaiting") && !pending.contains("old"));
        turn(&mut output);
        call(
            &mut output,
            "human-shell-second",
            &json!({"action":"run","command":"second"}),
        );
        result(
            &mut output,
            "human-shell-second",
            &json!({"id":"sh2","running":true,"output":"known"}),
        );
        call(
            &mut output,
            "human-shell-wrong",
            &json!({"action":"poll","id":"sh1"}),
        );
        result(
            &mut output,
            "human-shell-wrong",
            &json!({"id":"sh1","running":false,"output":"foreign","exit_code":0}),
        );
        let text = output.display(true);
        assert!(
            text.contains("outcome unconfirmed")
                && text.contains("│ known")
                && !text.contains("foreign")
        );
        output.unreadable();
        assert!(output.display(true).contains("history is incomplete"));
        assert!(
            !output
                .display(true)
                .lines()
                .any(|line| line.starts_with("│ "))
        );
    }

    #[test]
    fn a_restarted_owner_cannot_confirm_a_process_exit_from_an_interrupted_turn() {
        let mut output = Output::default();
        turn(&mut output);
        call(
            &mut output,
            "human-shell-direct",
            &json!({"action":"run","command":"build"}),
        );
        result(
            &mut output,
            "human-shell-direct",
            &json!({"id":"sh1","running":true,"output":"first\n"}),
        );
        event(
            &mut output,
            "shell.lifecycle",
            "shell_lifecycle",
            &json!({
                "id":"sh1","time":"2026-01-01T01:03:00Z","phase":"tracking_lost",
                "reason":"the server restarted; process exit is unknown"
            }),
        );
        event(
            &mut output,
            "turn.end",
            "turn_end",
            &json!({"id":"human","human_shell":true,"status":"interrupted"}),
        );
        let text = output.display(true);
        assert!(
            text.contains("turn interrupted; process exit unknown") && text.contains("│ first")
        );
    }

    #[test]
    fn output_and_feed_share_one_shell_decode_and_other_tools_need_none() {
        use super::super::compact::{Outcome, SHELL_DECODES, Tools};
        for compact in [false, true] {
            for (name, raw, expected) in [
                (
                    "shell",
                    r#"{"id":"sh1","running":false,"exit_code":0,"output":"recorded"}"#,
                    1,
                ),
                ("shell", "{unreadable", 1),
                ("read", "{unrelated", 0),
            ] {
                let id = "human-shell-direct";
                let mut tools = Tools::new(compact);
                let mut output = Output::default();
                let args = json!({"action":"run","command":"build"});
                if name == "shell" {
                    turn(&mut output);
                    call(&mut output, id, &args);
                }
                tools.start(
                    "",
                    &ev_protocol::ToolCall {
                        id: id.into(),
                        name: name.into(),
                        arguments: args,
                    },
                    80,
                );
                let result = Outcome {
                    id,
                    text: raw,
                    ..Default::default()
                };
                let before = SHELL_DECODES.get();
                output.result(&result);
                tools.finish_from("", &result, 80, name == "shell");
                assert_eq!(SHELL_DECODES.get() - before, expected);
            }
        }
    }

    #[test]
    fn oversized_ids_are_unconfirmed_without_retaining_them_or_their_output() {
        let long = "x".repeat(1025);
        let mut output = Output::default();
        event(
            &mut output,
            "input",
            "input",
            &json!({"id":long,"from":"human_shell","mode":"queue","text":"test"}),
        );
        assert!(matches!(output.status, Status::Unknown) && output.pending_input.is_empty());
        event(
            &mut output,
            "turn.start",
            "turn_start",
            &json!({"id":long,"human_shell":true}),
        );
        assert!(matches!(output.status, Status::Unknown) && output.turn.is_empty());
        turn(&mut output);
        call(
            &mut output,
            &long,
            &json!({"action":"run","command":"test"}),
        );
        assert!(matches!(output.status, Status::Unknown) && output.call.is_empty());
        turn(&mut output);
        call(
            &mut output,
            "human-shell-test",
            &json!({"action":"run","command":"test"}),
        );
        result(
            &mut output,
            "human-shell-test",
            &json!({"id":long,"running":true,"output":"unconfirmed"}),
        );
        assert!(matches!(output.status, Status::Unknown) && output.process.is_empty());
        assert_eq!(output.tail.bytes.len(), 0);
    }

    #[test]
    fn output_keeps_only_complete_graphemes_and_the_last_128_logical_lines() {
        let mut output = Output {
            status: Status::Exited(0),
            tail: Tail {
                owner_cut: true,
                ..Tail::default()
            },
            ..Output::default()
        };
        output
            .tail
            .append(&("a".repeat(40000) + &"b".repeat(13000)));
        output.tail.append(&"c".repeat(26000));
        assert_eq!(output.tail.bytes.len(), BYTES);
        assert!(output.tail.bytes.capacity() <= BYTES);
        let mut rows = String::new();
        for i in 0..140 {
            writeln!(rows, "row-{i}").unwrap();
        }
        output.tail.append(&rows);
        let view = output.display(true);
        assert_eq!(view.lines().filter(|l| l.starts_with("│ ")).count(), 128);
        assert!(view.contains("│ row-12\n") && view.contains("│ row-139"));
        assert!(view.contains("omitted locally") && view.contains("owner truncated"));
        let mut giant = Output {
            status: Status::Exited(0),
            ..Output::default()
        };
        giant
            .tail
            .append(&("start".to_owned() + &"\u{301}".repeat(BYTES) + "Z\n"));
        assert_eq!(giant.display(true).lines().last(), Some("│ Z"));
    }
}
