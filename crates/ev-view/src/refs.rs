//! Refs: the claims of an answer that the server linked to the shell
//! runs behind them. This finds the run each names, for its hover card
//! and for the click that opens it.

use std::collections::HashMap;

use ev_gui::SharedString;
use ev_protocol::{Entry, Item, Mark, ToolCallItem, Transcript};

use crate::markdown::RefTip;
use crate::{theme, tools};

/// The output lines a hover card shows, from the end.
const EXCERPT_LINES: usize = 6;
/// The longest output line a hover card shows.
const LINE_CHARS: usize = 160;

/// The run each ref of an answer names, by where its link starts in
/// the text. A mark that does not match the text, as from a server that
/// parses differently, names nothing.
pub fn tips(transcript: &Transcript, text: &str, marks: &[Mark]) -> HashMap<usize, RefTip> {
    marks
        .iter()
        .filter(|m| m.is_ev() && matches_text(text, m))
        .filter_map(|m| Some((m.src[0], ref_tip(transcript, m)?)))
        .collect()
}

/// The call a click on each valid ref opens, by where its link starts:
/// the latest, which shows how the run ended.
pub fn targets(text: &str, marks: &[Mark]) -> HashMap<usize, String> {
    marks
        .iter()
        .filter(|m| m.is_ev() && matches_text(text, m))
        .filter_map(|m| Some((m.src[0], m.call().and(m.calls.last())?.clone())))
        .collect()
}

/// Whether a mark's source is a link whose destination is exactly its
/// `ev:` ref, plain or in `<>`, before any title.
fn matches_text(text: &str, mark: &Mark) -> bool {
    let tail = text
        .get(mark.src[0]..mark.src[1])
        .filter(|source| source.starts_with('['))
        .and_then(|_| text.get(mark.text[1]..mark.src[1]))
        .and_then(|tail| tail.strip_prefix("](")?.strip_suffix(')'))
        .map(str::trim_start);
    let destination = tail.and_then(|tail| match tail.strip_prefix('<') {
        Some(rest) => rest.split_once('>').map(|(destination, _)| destination),
        None => tail.split_whitespace().next(),
    });
    destination == Some(&format!("ev:{}/{}", mark.kind, mark.reference))
}

/// The call with `id`, by entry and item, searching from the end, since
/// an answer names recent runs.
pub fn find_call<'a>(
    transcript: &'a Transcript,
    id: &str,
) -> Option<(usize, usize, &'a ToolCallItem)> {
    transcript
        .entries
        .iter()
        .enumerate()
        .rev()
        .find_map(|(e, entry)| match entry {
            Entry::Turn(turn) => turn
                .items
                .iter()
                .enumerate()
                .find_map(|(i, item)| match item {
                    Item::Tool(call) if call.call.id == id => Some((e, i, call)),
                    _ => None,
                }),
            Entry::Note(_) | Entry::Setup(_) => None,
        })
}

/// What a valid ref names: its run's command, and how the latest of its
/// calls, the run or a later poll, saw the process.
fn ref_tip(transcript: &Transcript, mark: &Mark) -> Option<RefTip> {
    let (_, _, run) = find_call(transcript, mark.call()?)?;
    let latest = mark
        .calls
        .iter()
        .rev()
        .find_map(|id| find_call(transcript, id).filter(|(_, _, c)| c.result.is_some()))
        .map_or(run, |(_, _, call)| call);
    Some(tip(run, latest))
}

fn tip(run: &ToolCallItem, latest: &ToolCallItem) -> RefTip {
    let result = latest.result.as_ref();
    let output = match tools::body(&latest.call, result) {
        tools::Body::Command { output, .. } | tools::Body::Text(output) => output,
        tools::Body::Program(_) => result.map(|r| r.text.clone()).unwrap_or_default(),
        // a file change's output is its result text.
        tools::Body::Diff(_) | tools::Body::Mcp { .. } | tools::Body::Question { .. } => {
            result.map(|r| r.text.clone()).unwrap_or_default()
        }
    };
    // the command depends only on the call, so do not decode its output again.
    let command = match tools::body(&run.call, None) {
        tools::Body::Command { command, .. } => command,
        tools::Body::Program(program) => program.source.clone(),
        _ => run.call.name.clone(),
    };
    let shell = result
        .and_then(|r| r.facts.as_ref())
        .and_then(|f| f.shell.as_ref());
    let status = match shell {
        Some(s) => match s.exit_code {
            Some(code) => format!("exit {code} in {}", theme::duration(s.duration_ms)),
            None => format!("running for {}", theme::duration(s.duration_ms)),
        },
        None if result.is_none() => "no result".to_string(),
        None => String::new(),
    };
    RefTip {
        command: command.into(),
        status: status.into(),
        excerpt: excerpt(&output),
    }
}

/// The last lines of output that say something, each cut to a line.
fn excerpt(output: &str) -> Vec<SharedString> {
    let mut lines: Vec<SharedString> = output
        .lines()
        .rev()
        .filter(|line| !line.trim().is_empty())
        .take(EXCERPT_LINES)
        .map(|line| {
            let cut: String = line.chars().take(LINE_CHARS).collect();
            if cut.len() < line.len() {
                format!("{cut}...")
            } else {
                cut
            }
            .into()
        })
        .collect();
    lines.reverse();
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::Event;

    fn transcript(lines: &[&str]) -> Transcript {
        let events: Vec<Event> = lines
            .iter()
            .map(|l| serde_json::from_str(l).expect("event"))
            .collect();
        Transcript::from_events(&events)
    }

    const SESSION: &str = r#"{"seq":1,"time":"2026-10-19T10:00:00Z","type":"session","session":{"id":"s1","cwd":"/tmp","created":"2026-10-19T10:00:00Z","settings":{"model":"m","effort":"low","permissions":"ask"}}}"#;
    const START: &str =
        r#"{"seq":2,"time":"2026-10-19T10:00:00Z","type":"turn.start","turn_start":{"id":"t1"}}"#;
    const CALL: &str = r#"{"seq":3,"time":"2026-10-19T10:00:01Z","type":"message","message":{"role":"assistant","tool_calls":[{"id":"c1","name":"shell","arguments":{"action":"run","command":"go test ./..."}}]}}"#;
    const RESULT: &str = r#"{"seq":4,"time":"2026-10-19T10:00:02Z","type":"message","message":{"role":"tool","tool_call_id":"c1","text":"{\"id\":\"sh1\",\"running\":false,\"exit_code\":1,\"output\":\"a\\n\\nb\\nFAIL\\n\"}","failed":false,"facts":{"shell":{"id":"sh1","exit_code":1,"duration_ms":2100,"background":false,"output_bytes":9,"output_lines":4,"truncated":false}}}}"#;

    fn mark(text: &str, link: &str, reference: &str, calls: &[&str]) -> Mark {
        let start = text.find(link).expect("link in text");
        Mark {
            kind: "ref".into(),
            src: [start, start + link.len()],
            text: [start + 1, start + link.find(']').unwrap()],
            reference: reference.into(),
            calls: calls.iter().map(ToString::to_string).collect(),
            ..Mark::default()
        }
    }

    #[test]
    fn a_ref_shows_its_run() {
        let t = transcript(&[SESSION, START, CALL, RESULT]);
        let text = "It [failed](ev:ref/sh1) and [this](ev:ref/sh9).";
        let marks = [
            mark(text, "[failed](ev:ref/sh1)", "sh1", &["c1"]),
            mark(text, "[this](ev:ref/sh9)", "sh9", &[]),
        ];
        let tips = tips(&t, text, &marks);
        let tip = &tips[&marks[0].src[0]];
        assert_eq!(tip.command.as_ref(), "go test ./...");
        assert_eq!(tip.status.as_ref(), "exit 1 in 2.1s");
        assert_eq!(tip.excerpt, vec!["a", "b", "FAIL"]);
        assert_eq!(tips.len(), 1, "an unresolved ref names nothing");
        assert_eq!(targets(text, &marks)[&marks[0].src[0]], "c1");
    }

    const POLL: &str = r#"{"seq":5,"time":"2026-10-19T10:00:03Z","type":"message","message":{"role":"assistant","tool_calls":[{"id":"c2","name":"shell","arguments":{"action":"poll","id":"sh1"}}]}}"#;
    const POLLED: &str = r#"{"seq":6,"time":"2026-10-19T10:00:04Z","type":"message","message":{"role":"tool","tool_call_id":"c2","text":"{\"id\":\"sh1\",\"running\":false,\"exit_code\":0,\"output\":\"ok\\n\"}","facts":{"shell":{"id":"sh1","exit_code":0,"duration_ms":500,"background":false,"output_bytes":3,"output_lines":1,"truncated":false}}}}"#;

    #[test]
    fn a_ref_shows_its_latest_poll() {
        let t = transcript(&[SESSION, START, CALL, RESULT, POLL, POLLED]);
        let text = "It [passed](ev:ref/sh1).";
        let marks = [mark(text, "[passed](ev:ref/sh1)", "sh1", &["c1", "c2"])];
        let tips = tips(&t, text, &marks);
        let tip = &tips[&marks[0].src[0]];
        assert_eq!(tip.command.as_ref(), "go test ./...");
        assert_eq!(tip.status.as_ref(), "exit 0 in 0.5s");
        assert_eq!(tip.excerpt, vec!["ok"]);
        assert_eq!(targets(text, &marks)[&marks[0].src[0]], "c2");
    }

    #[test]
    fn marks_that_miss_the_text_are_ignored() {
        let t = transcript(&[SESSION, START, CALL, RESULT]);
        let mut wrong = mark(
            "It [failed](ev:ref/sh1).",
            "[failed](ev:ref/sh1)",
            "sh1",
            &["c1"],
        );
        wrong.src = [0, 5];
        assert!(tips(&t, "It [failed](ev:ref/sh1).", &[wrong]).is_empty());
    }

    #[test]
    fn refs_match_their_exact_destination() {
        let t = transcript(&[SESSION, START, CALL, RESULT]);
        for link in [
            "[ran](ev:ref/sh1)",
            "[ran](ev:ref/sh1 \"a (title)\")",
            "[ran](<ev:ref/sh1>)",
            "[ran](<ev:ref/sh1> 'title')",
        ] {
            let text = format!("It {link}.");
            let marks = [mark(&text, link, "sh1", &["c1"])];
            assert_eq!(tips(&t, &text, &marks).len(), 1, "{link}");
        }
        for link in [
            "[ran](ev:ref/sh12)",
            "[sh1](ev:ref/sh2)",
            "[ran](ev:ref/sh2 \"sh1\")",
        ] {
            let text = format!("It {link}.");
            let marks = [mark(&text, link, "sh1", &["c1"])];
            assert!(tips(&t, &text, &marks).is_empty(), "{link}");
        }
    }

    #[test]
    fn excerpt_keeps_last_nonblank_lines() {
        assert_eq!(excerpt(""), Vec::<SharedString>::new());
        assert_eq!(excerpt("\n \t\n"), Vec::<SharedString>::new());
        assert_eq!(excerpt("one\r\ntwo\r\n\r\n"), vec!["one", "two"]);
        assert_eq!(
            excerpt("one\n\n two \nthree\n"),
            vec!["one", " two ", "three"]
        );
        assert_eq!(excerpt("東京\n\n🙂\n"), vec!["東京", "🙂"]);
        assert_eq!(
            excerpt(&format!("{}\n", "界".repeat(LINE_CHARS + 10))),
            vec![format!("{}...", "界".repeat(LINE_CHARS))]
        );
        assert_eq!(
            excerpt("1\n2\n3\n4\n5\n6\n7\n8"),
            vec!["3", "4", "5", "6", "7", "8"]
        );
    }

    #[test]
    fn tips_preserve_multiline_shell_and_non_shell_commands() {
        for (name, arguments) in [
            (
                "shell",
                serde_json::json!({"command":"first line\nsecond line"}),
            ),
            (
                "write_file",
                serde_json::json!({"path":"file.txt","content":"new"}),
            ),
            (
                "edit_file",
                serde_json::json!({"path":"file.txt","old_string":"old","new_string":"new"}),
            ),
            ("mcp__host__tool", serde_json::json!({"value":"x"})),
        ] {
            let mut call: serde_json::Value = serde_json::from_str(CALL).unwrap();
            call["message"]["tool_calls"][0]["name"] = name.into();
            call["message"]["tool_calls"][0]["arguments"] = arguments;
            let call = call.to_string();
            let transcript = transcript(&[SESSION, START, &call, RESULT]);
            let text = "It [passed](ev:ref/sh1).";
            let marks = [mark(text, "[passed](ev:ref/sh1)", "sh1", &["c1"])];
            let tips = tips(&transcript, text, &marks);
            let tip = &tips[&marks[0].src[0]];
            assert_eq!(
                tip.command.as_ref(),
                if name == "shell" {
                    "first line\nsecond line"
                } else {
                    name
                }
            );
        }
    }

    #[cfg(feature = "perf")]
    #[test]
    #[ignore = "manual headless performance comparison"]
    fn bench_swarm_refs() {
        use crate::bench::{Timer, headless};
        use std::hint::black_box;

        fn measure(name: &str, input_bytes: usize, mut run: impl FnMut()) {
            headless::measure(name, input_bytes, || {
                let timer = Timer::start();
                for _ in 0..4 {
                    run();
                }
                (timer.stop(), 4)
            });
        }

        let mut large = "earlier output line\n".repeat(55_189);
        large.push_str("last one\nlast two\nlast three\nlast four\nlast five\nlast six\n");
        let small = format!(
            "{}last one\nlast two\nlast three\nlast four\nlast five\nlast six\n",
            "small output line\n".repeat(54)
        );
        measure("excerpt.small", small.len(), || {
            black_box(excerpt(black_box(&small)));
        });
        measure("excerpt.large_1m", large.len(), || {
            black_box(excerpt(black_box(&large)));
        });

        let text = "It [passed](ev:ref/sh1).";
        let marks = [mark(text, "[passed](ev:ref/sh1)", "sh1", &["c1"])];
        for (size, output) in [("small_1k", small.as_str()), ("large_1m", large.as_str())] {
            for (encoding, observation) in [("json", true), ("legacy", false)] {
                let encoded = if observation {
                    serde_json::to_string(&serde_json::json!({
                        "id": "sh1",
                        "running": false,
                        "exit_code": 0,
                        "output": output,
                    }))
                    .unwrap()
                } else {
                    output.to_string()
                };
                let result = serde_json::json!({
                    "seq": 4,
                    "time": "2026-10-19T10:00:02Z",
                    "type": "message",
                    "message": {
                        "role": "tool",
                        "tool_call_id": "c1",
                        "text": encoded,
                        "failed": false,
                    }
                })
                .to_string();
                let events = [SESSION, START, CALL, result.as_str()];
                let events: Vec<Event> = events
                    .iter()
                    .map(|line| serde_json::from_str(line).unwrap())
                    .collect();
                let t = Transcript::from_events(&events);
                measure(&format!("tips.{size}.{encoding}"), output.len(), || {
                    black_box(tips(black_box(&t), black_box(text), black_box(&marks)));
                });
                if size == "large_1m" && encoding == "json" {
                    let polled = transcript(&[SESSION, START, CALL, result.as_str(), POLL, POLLED]);
                    let marks = [mark(text, "[passed](ev:ref/sh1)", "sh1", &["c1", "c2"])];
                    measure("tips.large_1m.json.poll_history", output.len(), || {
                        black_box(tips(black_box(&polled), black_box(text), black_box(&marks)));
                    });
                }
            }
        }
    }
}
