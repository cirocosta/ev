//! Plain scrollback layout; terminal controls are escaped at the output boundary.
use ev_protocol::ToolCall;
use std::fmt::Write as _;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Submission,
    User,
    Assistant,
    Context,
    Detail,
}

#[derive(Debug)]
pub(super) struct Block {
    pub kind: Kind,
    pub text: String,
}
impl Block {
    pub fn new(kind: Kind, text: String) -> Self {
        Self { kind, text }
    }
}

#[derive(Default)]
pub(super) struct Grouping(Option<Kind>);
impl Grouping {
    pub fn append(&mut self, block: &Block, color: bool) -> String {
        let dense = |kind| matches!(kind, Kind::Detail | Kind::Context);
        let separate = self
            .0
            .is_some_and(|previous| !(dense(previous) && dense(block.kind)));
        self.0 = Some(block.kind);
        let text = &block.text;
        let rendered = match block.kind {
            Kind::Submission | Kind::Context => {
                let code = if block.kind == Kind::Submission {
                    "38;2;38;38;38;48;2;248;248;248"
                } else {
                    "90"
                };
                text.split('\n')
                    .map(|line| paint(line, code, color))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
            Kind::Detail => styled(text, color),
            Kind::User | Kind::Assistant => super::display_text(text),
        };
        format!("{}{rendered}", if separate { "\n" } else { "" })
    }
}

pub(super) fn colors(tty: bool, no_color: bool, term: Option<&str>) -> bool {
    tty && !no_color && term != Some("dumb")
}

pub(super) fn paint(text: &str, code: &str, enabled: bool) -> String {
    let plain = super::display_text(text);
    if enabled {
        format!("\x1b[{code}m{plain}\x1b[0m")
    } else {
        plain
    }
}

// Only renderer-owned margin tokens receive styling, never recorded escapes.
pub(super) fn styled(text: &str, enabled: bool) -> String {
    super::display_text(text)
        .split('\n')
        .map(|line| {
            let (prefix, code) = if line.starts_with("! ") {
                ("!", "33")
            } else if line.starts_with("> ") || line.starts_with("$ ") {
                (&line[..1], "36")
            } else if line.starts_with("  │") {
                ("  │", "90")
            } else if line.starts_with("· ") {
                ("·", "90")
            } else {
                ("", "90")
            };
            if prefix.is_empty() {
                line.to_owned()
            } else {
                format!("{}{}", paint(prefix, code, enabled), &line[prefix.len()..])
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn preview(text: &str, width: usize, lines: usize) -> String {
    // only the shown lines and the one that marks the clip are laid out.
    let shown = text
        .match_indices('\n')
        .nth(lines)
        .map_or(text, |(end, _)| &text[..=end]);
    let plain = super::display_text(shown).replace('\t', "    ");
    let mut result = Vec::new();
    let mut clipped = false;
    for line in plain.lines() {
        if result.len() == lines {
            clipped = true;
            break;
        }
        let mut row = String::new();
        // escaped printable ASCII is one cell a byte, so an ASCII row
        // need not be measured again for each character.
        let mut ascii = true;
        for ch in line.chars() {
            let used = if ascii { row.len() } else { row.width() };
            if used + ch.width().unwrap_or(0) > width.saturating_sub(1) {
                row.push('…');
                clipped = true;
                break;
            }
            row.push(ch);
            ascii &= ch.is_ascii();
        }
        result.push(row);
    }
    if clipped {
        result.push("… preview truncated".into());
    }
    result.join("\n")
}

#[derive(Default)]
pub(super) struct ShellOutput {
    pending: std::collections::VecDeque<String>,
}
impl ShellOutput {
    // retain only pending shell provenance, not transcript or process history.
    pub(super) fn record(&mut self, call: &ToolCall) {
        self.pending.retain(|id| id != &call.id);
        if call.name == "shell" && !call.id.is_empty() && call.id.len() <= 1024 {
            if self.pending.len() == 1024 {
                self.pending.pop_front();
            }
            self.pending.push_back(call.id.clone());
        }
    }

    pub(super) fn render(
        &mut self,
        call_id: &str,
        text: &str,
        failed: bool,
        width: usize,
    ) -> String {
        let shell = self
            .pending
            .iter()
            .position(|id| id == call_id)
            .and_then(|index| self.pending.remove(index))
            .is_some();
        if shell
            && let Ok(value) = serde_json::from_str::<serde_json::Value>(text)
            && let (Some(id), Some(_), Some(body)) = (
                value["id"].as_str(),
                value["running"].as_bool(),
                value["output"].as_str(),
            )
        {
            let exit = value["exit_code"].as_i64();
            let error = value["error"].as_str().unwrap_or_default();
            let failed = failed || exit.is_some_and(|code| code != 0) || !error.is_empty();
            let content = if error.is_empty() {
                body.to_owned()
            } else if body.is_empty() {
                error.to_owned()
            } else {
                format!("{body}\n{error}")
            };
            let mut rendered = output_at(&content, failed, width);
            if !failed && exit == Some(0) && value["running"] == false && body.is_empty() {
                rendered.push_str("  │ exit 0");
            }
            if failed && let Some(exit) = exit {
                let _ = write!(rendered, "\n  │ exit {exit}");
            }
            if value["truncated"] == true {
                rendered.push_str("\n  │ … output truncated");
            }
            if !rendered.is_empty() {
                rendered = format!(
                    "· shell {}\n{rendered}",
                    preview(id, width.saturating_sub(8), 1)
                );
            }
            return rendered;
        }
        output_at(text, failed, width)
    }
}

fn output_at(text: &str, failed: bool, width: usize) -> String {
    let text = preview(text, width.saturating_sub(4), 15);
    if text.is_empty() {
        return if failed {
            "! failed".into()
        } else {
            String::new()
        };
    }
    output(&text, failed)
}

pub(super) fn block(symbol: &str, text: &str) -> String {
    text.split('\n')
        .enumerate()
        .map(|(index, line)| format!("{} {line}", if index == 0 { symbol } else { " " }))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Indents what a code-mode program's nested call printed under its program.
pub(super) fn nested(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    text.split('\n')
        .map(|line| format!("  {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn output(text: &str, failed: bool) -> String {
    let body = text
        .split('\n')
        .map(|line| format!("  │ {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    if failed {
        format!("! failed\n{body}")
    } else {
        body
    }
}

#[cfg(test)]
pub(super) fn action(call: &ToolCall) -> String {
    action_at(call, 80)
}

pub(super) fn action_at(call: &ToolCall, width: usize) -> String {
    let args = &call.arguments;
    if call.name == "shell" && args["action"] == "poll" {
        return String::new();
    }
    if call.name == "shell"
        && args["action"].as_str().unwrap_or("run") == "run"
        && let Some(command) = args["command"].as_str()
    {
        return block("$", &preview(command, width.saturating_sub(2), 4));
    }
    if call.name == ev_protocol::CODEMODE_TOOL
        && let Some(source) = args["source"].as_str()
    {
        return block("λ", &preview(source, width.saturating_sub(2), 6));
    }
    let detail = ["path", "query", "pattern", "url", "command", "id"]
        .iter()
        .find_map(|key| args[*key].as_str())
        .unwrap_or_default();
    let verb = args["action"].as_str().unwrap_or_default();
    block(
        "·",
        &format!(
            "{}{}{}{}{}",
            call.name,
            if verb.is_empty() { "" } else { " " },
            verb,
            if detail.is_empty() { "" } else { " · " },
            preview(detail, width.saturating_sub(20), 2)
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typed_lines_preserve_geometry_and_reset_before_every_newline() {
        let text = format!(
            "\n  indented  \n\t界e\u{301}👩‍💻ⵏ⵿ⴾ\n{}\n\nend\n",
            "x".repeat(16 << 10)
        );
        let text = block(">", text.trim_matches('\n'));
        let submission = Block::new(Kind::Submission, text.clone());
        let rendered = Grouping::default().append(&submission, true);
        let style = "\x1b[38;2;38;38;38;48;2;248;248;248m";
        let expected = text
            .split('\n')
            .map(|line| format!("{style}{line}\x1b[0m"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(rendered, expected);
        assert!(rendered.starts_with(&format!("{style}>   indented  \x1b[0m\n")));
        assert!(!rendered.contains("\x1b[K"));
        // no layout work: the same glyphs survive every terminal width.
        for enabled in [
            colors(false, false, Some("xterm")),
            colors(true, true, Some("xterm")),
            colors(true, false, Some("dumb")),
        ] {
            assert_eq!(Grouping::default().append(&submission, enabled), text);
        }
        for kind in [Kind::Assistant, Kind::User] {
            assert_eq!(
                Grouping::default().append(&Block::new(kind, "> fake prefix".into()), true),
                "> fake prefix"
            );
        }
    }

    #[test]
    fn untrusted_controls_never_escape_typed_styles() {
        for kind in [
            Kind::Submission,
            Kind::User,
            Kind::Assistant,
            Kind::Context,
            Kind::Detail,
        ] {
            let rendered = Grouping::default().append(
                &Block::new(kind, "> a\x1b[0m\r\x1b]title\x07\nb".into()),
                true,
            );
            assert!(!rendered.contains("a\x1b[0m"));
            assert!(rendered.contains("a\\u{1b}[0m\\u{d}\\u{1b}]title\\u{7}"));
            assert!(!rendered.contains('\r'));
        }
    }

    #[test]
    fn transition_table_keeps_details_dense_and_conversations_separate() {
        let kinds = [
            Kind::Submission,
            Kind::User,
            Kind::Assistant,
            Kind::Context,
            Kind::Detail,
        ];
        for previous in kinds {
            for next in kinds {
                let mut grouping = Grouping::default();
                assert_eq!(
                    grouping.append(&Block::new(previous, "first".into()), false),
                    "first"
                );
                let dense = |kind| matches!(kind, Kind::Context | Kind::Detail);
                let expected = if dense(previous) && dense(next) {
                    "next"
                } else {
                    "\nnext"
                };
                assert_eq!(
                    grouping.append(&Block::new(next, "next".into()), false),
                    expected,
                    "{previous:?} -> {next:?}"
                );
            }
        }
    }

    #[test]
    fn capabilities_and_untrusted_ansi() {
        assert!(colors(true, false, Some("xterm")));
        assert!(!colors(false, false, Some("xterm")));
        assert!(!colors(true, true, Some("xterm")));
        assert!(!colors(true, false, Some("dumb")));
        assert_eq!(styled("$ hi\x1b[31m", false), "$ hi\\u{1b}[31m");
        assert_eq!(
            styled("$ hi\x1b[31m", true),
            "\x1b[36m$\x1b[0m hi\\u{1b}[31m"
        );
    }

    #[test]
    fn shell_envelopes_are_incremental_and_empty_polls_are_silent() {
        let mut shell = ShellOutput::default();
        let render = |shell: &mut ShellOutput, body: &str, running: bool, exit: Option<i64>| {
            shell.record(&ToolCall {
                id: "call".into(),
                name: "shell".into(),
                ..ToolCall::default()
            });
            shell.render(
                "call",
                &serde_json::json!({"id":"sh1", "running":running,
                "output":body, "exit_code":exit})
                .to_string(),
                false,
                80,
            )
        };
        assert_eq!(
            render(&mut shell, "first\n", true, None),
            "· shell sh1\n  │ first"
        );
        assert_eq!(render(&mut shell, "", true, None), "");
        assert_eq!(
            render(&mut shell, "", false, Some(0)),
            "· shell sh1\n  │ exit 0"
        );
        assert_eq!(
            render(&mut shell, "next\n", false, Some(0)),
            "· shell sh1\n  │ next"
        );
        assert_eq!(
            render(&mut shell, "", false, Some(2)),
            "· shell sh1\n! failed\n  │ exit 2"
        );
        assert_eq!(shell.render("unknown", "", true, 80), "! failed");
        let poll = ToolCall {
            name: "shell".into(),
            arguments: serde_json::json!({"action":"poll","id":"sh1"}),
            ..ToolCall::default()
        };
        assert_eq!(action(&poll), "");
    }

    #[test]
    fn non_shell_json_collisions_preserve_content_and_failure() {
        let text = r#"{"id":"example","running":false,"output":"","important":"retain me"}"#;
        for name in ["read", "mcp_example"] {
            let mut shell = ShellOutput::default();
            shell.record(&ToolCall {
                id: "call".into(),
                name: name.into(),
                ..ToolCall::default()
            });
            assert_eq!(shell.render("call", text, false, 200), output(text, false));
            assert_eq!(shell.render("call", text, true, 200), output(text, true));
        }
    }

    #[test]
    fn interleaved_empty_result_does_not_hide_process_identity() {
        let mut shell = ShellOutput::default();
        for (call, process, body) in [
            ("run-a", "A", "first"),
            ("run-b", "B", ""),
            ("poll-a", "A", "next"),
        ] {
            let tool = ToolCall {
                id: call.into(),
                name: "shell".into(),
                arguments: if call == "poll-a" {
                    serde_json::json!({"action":"poll", "id":process})
                } else {
                    serde_json::json!({"action":"run", "command":process})
                },
            };
            shell.record(&tool);
            let _command = action(&tool);
            let text = serde_json::json!({"id":process,"running":true,"output":body}).to_string();
            let rendered = shell.render(call, &text, false, 80);
            if body.is_empty() {
                assert_eq!(rendered, "");
            } else {
                assert_eq!(rendered, format!("· shell {process}\n  │ {body}"));
            }
        }
    }

    #[test]
    fn provenance_is_bounded_consumed_and_rebuilt_on_replay() {
        let mut shell = ShellOutput::default();
        for index in 0..2048 {
            shell.record(&ToolCall {
                id: index.to_string(),
                name: "shell".into(),
                ..ToolCall::default()
            });
        }
        assert_eq!(shell.pending.len(), 1024);
        let text = r#"{"id":"A","running":true,"output":"hello"}"#;
        assert_eq!(shell.render("0", text, false, 200), output(text, false));
        assert!(
            shell
                .render("2047", text, false, 200)
                .starts_with("· shell A")
        );
        assert_eq!(shell.render("2047", text, false, 200), output(text, false));
        // reset/reconnect replay must reconstruct provenance from recorded calls.
        shell = ShellOutput::default();
        assert_eq!(shell.render("2047", text, false, 200), output(text, false));
        shell.record(&ToolCall {
            id: "2047".into(),
            name: "shell".into(),
            ..ToolCall::default()
        });
        assert!(
            shell
                .render("2047", text, false, 200)
                .starts_with("· shell A")
        );
        assert!(shell.pending.is_empty());
    }

    #[test]
    fn previews_bound_lines_and_display_width_after_sanitizing() {
        let text = preview(&"界\x1b[2Jabcdef\n".repeat(30), 12, 3);
        assert_eq!(text.lines().count(), 4);
        assert!(text.lines().take(3).all(|line| line.width() <= 12));
        assert!(!text.contains('\x1b'));
        assert!(text.ends_with("… preview truncated"));
    }

    #[test]
    fn previews_clip_at_the_same_cells_and_lines_as_a_full_measurement() {
        // the layout before rows skipped measurement and text past the clip.
        fn measured(text: &str, width: usize, lines: usize) -> String {
            let plain = crate::terminal::display_text(text).replace('\t', "    ");
            let mut result = Vec::new();
            let mut clipped = false;
            for line in plain.lines() {
                if result.len() == lines {
                    clipped = true;
                    break;
                }
                let mut row = String::new();
                for ch in line.chars() {
                    if row.width() + ch.width().unwrap_or(0) > width.saturating_sub(1) {
                        row.push('…');
                        clipped = true;
                        break;
                    }
                    row.push(ch);
                }
                result.push(row);
            }
            if clipped {
                result.push("… preview truncated".into());
            }
            result.join("\n")
        }
        assert_eq!(preview("abcd", 5, 1), "abcd");
        assert_eq!(preview("abcde", 5, 1), "abcd…\n… preview truncated");
        assert_eq!(preview("ab界", 4, 1), "ab…\n… preview truncated");
        assert_eq!(preview("a\nb\n", 4, 2), "a\nb");
        assert_eq!(preview("a\nb\n\n", 4, 2), "a\nb\n… preview truncated");
        let pieces = [
            "a",
            "界",
            "\t",
            "\n",
            "\r\n",
            "\x1b[2J",
            "e\u{301}",
            "👍🏽",
            "❤\u{fe0f}",
            "\u{200d}",
            " ",
        ];
        let mut seed = 7_u64;
        for _ in 0..2000 {
            let mut text = String::new();
            for _ in 0..seed % 40 {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                text.push_str(pieces[usize::try_from(seed >> 33).unwrap() % pieces.len()]);
            }
            let width = usize::try_from(seed % 13).unwrap();
            let lines = usize::try_from(seed >> 60).unwrap() % 4;
            assert_eq!(
                preview(&text, width, lines),
                measured(&text, width, lines),
                "{text:?} {width} {lines}"
            );
        }
    }

    #[test]
    fn multiline_prose_and_commands_share_a_content_edge() {
        assert_eq!(block(" ", "hello\nworld"), "  hello\n  world");
        let call = ToolCall {
            name: "shell".into(),
            arguments: serde_json::json!({"command":"echo hi\npwd","action":"run"}),
            ..ToolCall::default()
        };
        assert_eq!(action(&call), "$ echo hi\n  pwd");
    }
    #[test]
    fn output_has_a_thin_guide_and_only_failures_need_a_label() {
        assert_eq!(output("a\n\nb", false), "  │ a\n  │ \n  │ b");
        assert_eq!(output("oops", true), "! failed\n  │ oops");
    }
    #[test]
    fn programs_show_their_source_and_nested_calls_indent() {
        let call = ToolCall {
            name: "codemode".into(),
            arguments: serde_json::json!({"source":"(let a 1\n  (+ a 1))"}),
            ..ToolCall::default()
        };
        assert_eq!(action(&call), "λ (let a 1\n    (+ a 1))");
        assert_eq!(
            nested("· read_file · x\n  │ ok"),
            "  · read_file · x\n    │ ok"
        );
        assert_eq!(nested(""), "");
    }
    #[test]
    fn actions_are_readable_without_dumping_arguments() {
        let call = ToolCall {
            name: "read_file".into(),
            arguments: serde_json::json!({"path":"src/main.rs","line_count":200}),
            ..ToolCall::default()
        };
        assert_eq!(action(&call), "· read_file · src/main.rs");
    }
}
