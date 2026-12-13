use super::*;
use crate::terminal::TerminalTranscript;
use unicode_width::UnicodeWidthStr as _;

impl History {
    fn terminal(&self, columns: usize, last: usize) -> String {
        let mut view = TerminalTranscript::new(columns, false);
        let mut out = Vec::new();
        for (turn, outcome) in self.turns(last) {
            view.turn(&mut out, &self.transcript, turn, outcome)
                .unwrap();
        }
        String::from_utf8(out).unwrap()
    }
}

#[test]
fn only_public_messages_and_summaries_appear_in_order() {
    let history = history(&[
        input("i", "**literal**"),
        start("t"),
        user("i", "**literal**"),
        message(&json!({"role":"user", "text":"hidden notice"})),
        message(&json!({"role":"user", "text":"hidden instructions", "skill":"notes"})),
        message(
            &json!({"role":"assistant", "phase":"commentary", "text":"**Checking** now.",
            "tool_calls":[{"id":"c", "name":"web_search", "arguments":{"query":"hidden query"}}]}),
        ),
        message(&json!({"role":"tool", "tool_call_id":"c", "text":"hidden result", "failed":true})),
        message(
            &json!({"role":"assistant", "text":"It [failed](ev:ref/sh1) safely.",
            "marks":[{"kind":"ref", "src":[3,23], "text":[4,10]}]}),
        ),
        end("t", "done", ""),
        start("t2"),
        says("**Still** here."),
    ]);
    let text = history.terminal(60, 2);
    assert!(!text.contains("hidden"), "{text}");
    let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(
        compact,
        "> **literal** • Checking now. ! search [failed] It failed safely. Still here. turn running"
    );
    assert_eq!(history.terminal(60, 1), "  Still here.\n\n  turn running\n");
}

#[test]
fn terminal_replies_have_no_preview_limit_and_cannot_control_the_terminal() {
    let repeated = "long ".repeat(16_000);
    let history = history(&[
        start("t"),
        says(&format!("{repeated}end\x1b[2J")),
        end("t", "error", "rejected\u{202e}\nmore"),
    ]);
    let text = history.terminal(28, 1);
    assert_eq!(text.matches("long").count(), 16_000);
    assert!(text.contains(r"end\u{1b}[2J") && text.contains(r"rejected\u{202e}"));
    assert!(!text.contains(['\x1b', '\u{202e}']));
    assert!(text.lines().all(|line| line.width() < 28));
}

#[test]
fn terminal_keeps_each_interruption_skip_and_missing_result() {
    let history = history(&[
        start("t"),
        calls("one", "read_file"),
        result("one", "interrupted"),
        calls("two", "edit_file"),
        result("two", "skipped"),
        calls("three", "shell"),
        end("t", "interrupted", ""),
    ]);
    let text = history.terminal(72, 1);
    assert_eq!(text.matches("interrupted").count(), 3, "{text}");
    assert!(
        text.contains("skipped") && text.contains("turn interrupted"),
        "{text}"
    );
}
