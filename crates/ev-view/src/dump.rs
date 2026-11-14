//! Plain-text rendering of a transcript, to check it without a window.

use std::fmt::Write as _;

use ev_protocol::{Entry, Item, Note, Transcript, Turn};

pub fn render(t: &Transcript) -> String {
    render_mode(t, false)
}

/// Visible transcript text only: never model replay or recalled memory contents.
pub fn render_full(t: &Transcript) -> String {
    render_mode(t, true)
}

fn render_mode(t: &Transcript, full: bool) -> String {
    let mut out = String::new();
    let s = &t.state;
    let _ = writeln!(out, "{}  {}", s.session.id, s.title);
    let _ = writeln!(
        out,
        "{} · {} {} · {} in / {} out{}",
        s.session.cwd,
        s.session.settings.model,
        s.session.settings.effort,
        s.usage.input_tokens,
        s.usage.output_tokens,
        if s.closed { " · closed" } else { "" },
    );
    // exact counts, as the header's.
    for line in crate::cards::companion_usage(&s.companion_usage, |n| n.to_string()) {
        let _ = writeln!(out, "{line}");
    }
    out.push('\n');
    let (root, skills) = t.skills();
    render_skills(&mut out, root, skills);
    let mut number = 0;
    for (index, entry) in t.entries.iter().enumerate() {
        match entry {
            Entry::Turn(turn) => {
                number += 1;
                render_turn(&mut out, number, turn, full, |item| {
                    t.parent(index, item).is_some()
                });
            }
            Entry::Setup(setup) => render_setup(&mut out, setup),
            Entry::Note(note) => {
                let _ = writeln!(out, "{}\n", visible_note(note, full));
            }
        }
    }
    out
}

fn render_setup(out: &mut String, setup: &ev_protocol::Setup) {
    let _ = writeln!(out, "Session setup: {}", crate::cards::setup_status(setup));
    for step in crate::cards::setup_steps(setup) {
        let _ = writeln!(out, "  {step}");
    }
    for (label, value) in [
        ("Repository", &setup.repository),
        ("Base", &setup.base_ref),
        ("Location", &setup.path),
        ("Branch", &setup.branch),
        ("Commit", &setup.commit),
    ] {
        if !value.is_empty() {
            let _ = writeln!(out, "  {label}: {value}");
        }
    }
    if let Some(error) = &setup.error {
        let _ = writeln!(out, "  {}: {}", error.phase, error.message);
    }
}

/// `nested` says whether a tool item ran inside a code-mode program.
fn render_turn(
    out: &mut String,
    number: usize,
    turn: &Turn,
    full: bool,
    nested: impl Fn(usize) -> bool,
) {
    let status = turn
        .end
        .as_ref()
        .map_or("running", |(_, end)| end.status.as_str());
    let _ = writeln!(
        out,
        "-- turn {number} · {} · {status} · {}s",
        crate::theme::local(turn.start, "%H:%M:%S"),
        turn.duration(chrono::Utc::now().fixed_offset())
            .num_seconds(),
    );
    for (index, item) in turn.items.iter().enumerate() {
        match item {
            Item::User {
                text, attachments, ..
            } => {
                let _ = writeln!(out, "you: {}", visible_text(text, full));
                render_attachments(out, attachments.len(), full);
            }
            Item::Assistant {
                text, interrupted, ..
            } => {
                let mark = if *interrupted { " (interrupted)" } else { "" };
                let _ = writeln!(out, "ev{mark}: {}", visible_text(text, full));
            }
            Item::Thinking { .. } => {}
            Item::Tool(tool) => {
                render_tool(out, tool, full, if nested(index) { "    " } else { "  " });
            }
            Item::Memory { recall, .. } => {
                let _ = writeln!(out, "  recalled {} facts", recall.facts.len());
            }
            Item::Approval {
                approval, decision, ..
            } => {
                let answer = match decision {
                    Some(d) if d.approved => "approved",
                    Some(_) => "denied",
                    None => "waiting",
                };
                let _ = writeln!(out, "  approval {}: {answer}", approval.tool);
            }
            Item::Question {
                question, answer, ..
            } => render_questions(out, question, answer.as_ref(), full),
            Item::Note(note) => {
                let _ = writeln!(out, "  {}", visible_note(note, full));
            }
        }
    }
    if let Some((_, end)) = &turn.end
        && !end.error.is_empty()
    {
        let _ = writeln!(out, "  error: {}", end.error);
    }
    out.push('\n');
}

fn render_tool(out: &mut String, tool: &ev_protocol::ToolCallItem, full: bool, indent: &str) {
    let result = tool.result.as_ref().map_or("no result".to_string(), |r| {
        let mark = if r.failed { "failed: " } else { "" };
        format!(
            "{mark}{}{}",
            tool_flags(r, full),
            visible_text(&r.text, full)
        )
    });
    let _ = writeln!(out, "{indent}{} {}", tool.call.name, tool.call.arguments);
    let _ = writeln!(out, "{indent}  = {result}");
    if let Some(result) = &tool.result {
        render_attachments(
            out,
            result.attachments.as_ref().map_or(0, |a| a.len()),
            full,
        );
    }
    if let Some(child) = &tool.child {
        let _ = writeln!(out, "    child {} on {}", child.session, child.machine);
    }
}

fn render_questions(
    out: &mut String,
    question: &ev_protocol::Question,
    answer: Option<&ev_protocol::Answer>,
    full: bool,
) {
    for (i, query) in question.questions.iter().enumerate() {
        let reply = match answer {
            Some(a) => a
                .answers
                .get(i)
                .map_or_else(|| a.reason.clone(), |r| describe_reply(query, r, full)),
            None => "waiting".to_string(),
        };
        let _ = writeln!(
            out,
            "  asked {}: {reply}",
            visible_text(&query.question, full)
        );
        if full {
            render_question_details(out, query);
        }
    }
}

fn render_question_details(out: &mut String, query: &ev_protocol::Query) {
    if !query.hint.is_empty() {
        let _ = writeln!(out, "    hint: {}", query.hint);
    }
    for option in &query.options {
        let _ = writeln!(out, "    option: {}", option.title);
        if !option.description.is_empty() {
            let _ = writeln!(out, "      {}", option.description);
        }
    }
}

fn visible_text(text: &str, full: bool) -> String {
    if full {
        text.to_string()
    } else {
        one_line(text)
    }
}

fn tool_flags(result: &ev_protocol::ToolResult, full: bool) -> String {
    if !full {
        return String::new();
    }
    let mut marks = String::new();
    if result.interrupted {
        marks.push_str("(interrupted) ");
    }
    if result.skipped {
        marks.push_str("(skipped) ");
    }
    marks
}

fn render_attachments(out: &mut String, count: usize, full: bool) {
    if full && count > 0 {
        let _ = writeln!(out, "  [{count} attachments omitted]");
    }
}

fn describe_reply(query: &ev_protocol::Query, reply: &ev_protocol::Reply, full: bool) -> String {
    if !full {
        return query.describe(reply);
    }
    let mut parts: Vec<&str> = reply
        .options
        .iter()
        .filter_map(|&i| query.options.get(i).map(|o| o.title.as_str()))
        .collect();
    if !reply.text.is_empty() {
        parts.push(&reply.text);
    }
    parts.join(", ")
}

fn visible_note(note: &Note, full: bool) -> String {
    if !full {
        return note_line(note);
    }
    match note {
        Note::Discard { text, reason, .. } => format!("discarded: {text}\nreason: {reason}"),
        Note::Voice { voice, .. } if voice.action == ev_protocol::VOICE_UTTERANCE => {
            format!("voice {}: {}", voice.role, voice.text)
        }
        Note::DiagramRepair(repair) => format!(
            "diagram repair {} · attempt {} · {} block {}: {}",
            repair.status, repair.attempt, repair.language, repair.block, repair.diagnostic
        ),
        _ => note_line(note),
    }
}

fn note_line(note: &Note) -> String {
    match note {
        Note::ModeTransition { transition, .. } => {
            crate::cards::mode_transition_label(*transition).into()
        }
        Note::PeerMail {
            mail, delivered, ..
        } => format!(
            "peer note from {} ({}): {}",
            mail.from.session,
            if *delivered { "delivered" } else { "pending" },
            one_line(&mail.text)
        ),
        Note::PeerMailHistory { text, .. } => format!("historical peer note: {}", one_line(text)),
        Note::ForkCreated { fork, .. } => format!("Fork created: {}", fork.title),
        Note::ForkOrigin { origin, .. } => format!("Forked from {}", origin.title),
        Note::DiagramRepair(repair) => format!(
            "diagram repair {} · attempt {} · {} block {}: {}",
            repair.status,
            repair.attempt,
            repair.language,
            repair.block,
            one_line(&repair.diagnostic)
        ),
        Note::Discard { text, reason, .. } => format!("discarded {:?}: {reason}", one_line(text)),
        Note::CompactRequested { .. } => format!("you: {}", ev_protocol::COMPACT_LABEL),
        Note::Compact { .. } => "earlier messages compacted".to_string(),
        Note::FileEdit { edit, .. } => format!(
            "Human edit by {}: {} (+{}, -{})",
            edit.client, edit.edit.path, edit.edit.added, edit.edit.removed
        ),
        Note::Close { .. } => "session closed".to_string(),
        Note::Voice { voice, .. } => match voice.action.as_str() {
            ev_protocol::VOICE_UTTERANCE => {
                format!("voice {}: {}", voice.role, one_line(&voice.text))
            }
            action => format!("voice {action}"),
        },
        Note::Error(err) => format!("unreadable {err}"),
    }
}

fn one_line(text: &str) -> String {
    const LIMIT: usize = 160;
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= LIMIT {
        return line;
    }
    let cut: String = line.chars().take(LIMIT).collect();
    format!("{cut}...")
}

/// The catalog the agent was offered, every skill with its path.
fn render_skills(out: &mut String, root: &str, skills: &[ev_protocol::Skill]) {
    if skills.is_empty() {
        return;
    }
    let _ = writeln!(out, "Skills: {}", skills.len());
    for (group, entries) in crate::skills::groups(root, skills) {
        if entries.is_empty() {
            continue;
        }
        let _ = writeln!(out, "  {}", group.label());
        for entry in entries {
            let _ = writeln!(
                out,
                "    {}: {} ({})",
                entry.skill.name,
                one_line(&entry.skill.description),
                entry.path
            );
        }
    }
    out.push('\n');
}

#[cfg(test)]
mod skill_catalog_tests {
    use super::*;

    #[test]
    fn dump_lists_the_whole_catalog_by_group() {
        let skills: Vec<_> = (0..4)
            .map(|i| ev_protocol::Skill {
                name: format!("skill-{i}"),
                description: "plain description".into(),
                path: format!(
                    "{}/skill-{i}/SKILL.md",
                    if i < 2 { "/work" } else { "/global" }
                ),
            })
            .collect();
        let mut out = String::new();
        render_skills(&mut out, "/work", &skills);
        assert_eq!(
            out,
            "Skills: 4\n  Project\n    skill-0: plain description (skill-0/SKILL.md)\n    \
             skill-1: plain description (skill-1/SKILL.md)\n  Global\n    \
             skill-2: plain description (/global/skill-2/SKILL.md)\n    \
             skill-3: plain description (/global/skill-3/SKILL.md)\n\n"
        );
        let mut out = String::new();
        render_skills(&mut out, "/work", &[]);
        assert_eq!(out, "");
    }
}

#[cfg(test)]
mod full_dump_tests {
    use super::*;
    use serde_json::json;

    fn transcript() -> (Transcript, String) {
        let text = format!("first  line\n\n{}\nlast\tline", "界🙂".repeat(180));
        let messages = [
            json!({"type":"session", "session":{"id":"s", "cwd":"", "instructions":"PRIVATE_INSTRUCTIONS_SECRET"}}),
            json!({"type":"turn.start", "turn_start":{"id":"t"}}),
            json!({"type":"message", "message":{"role":"user", "text":text}}),
            json!({"type":"message", "message":{"role":"assistant", "text":text, "interrupted":true,
                "reasoning":"PRIVATE_REPLAY_SENTINEL", "tool_calls":[
                    {"id":"a","name":"shell","arguments":{"command":"echo hi"}},
                    {"id":"b","name":"pending","arguments":{}}]}}),
            json!({"type":"message", "message":{"role":"tool", "tool_call_id":"a", "text":text,
                "failed":true,"interrupted":true,"skipped":true}}),
            json!({"type":"turn.end", "turn_end":{"id":"t","status":"interrupted"}}),
        ];
        let mut t = Transcript::default();
        for (i, mut value) in messages.into_iter().enumerate() {
            value["seq"] = json!(i + 1);
            value["time"] = json!("2026-06-01T12:00:00Z");
            t.push_owned(Box::new(serde_json::from_value(value).unwrap()));
        }
        if let Entry::Turn(turn) = &mut t.entries[0] {
            turn.items.push(Item::Thinking {
                segment: "s".into(),
                text: "PRIVATE_REPLAY_SENTINEL".into(),
                duration_ms: Some(100),
                ended: true,
                truncated: false,
                interrupted: false,
            });
            turn.items.push(Item::Memory {
                time: turn.start,
                recall: ev_protocol::Recall {
                    facts: vec![ev_protocol::Fact {
                        text: "RECALLED_SECRET_SENTINEL".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            });
            turn.items.push(Item::Note(Note::Compact {
                time: turn.start,
                summary: "PRIVATE_SUMMARY_SENTINEL".into(),
                call: None,
                tokens: (0, 0),
            }));
        }
        (t, text)
    }

    #[test]
    fn nested_program_calls_indent_under_their_program() {
        let events = [
            json!({"type":"session", "session":{"id":"s", "cwd":""}}),
            json!({"type":"turn.start", "turn_start":{"id":"t"}}),
            json!({"type":"message", "message":{"role":"assistant", "tool_calls":[
                {"id":"p","name":"codemode","arguments":{"source":"(len [])"}}]}}),
            json!({"type":"codemode.call", "codemode_call":{"parent":"p",
                "call":{"id":"n","name":"read_file","arguments":{"path":"x"}}}}),
            json!({"type":"codemode.result", "codemode_result":{"parent":"p","call":"n","text":"1: a"}}),
            json!({"type":"message", "message":{"role":"tool", "tool_call_id":"p", "text":"0"}}),
            json!({"type":"turn.end", "turn_end":{"id":"t","status":"done"}}),
        ];
        let mut t = Transcript::default();
        for (i, mut value) in events.into_iter().enumerate() {
            value["seq"] = json!(i + 1);
            value["time"] = json!("2026-06-01T12:00:00Z");
            t.push_owned(Box::new(serde_json::from_value(value).unwrap()));
        }
        let dump = render(&t);
        assert!(
            dump.contains("\n  codemode {\"source\":\"(len [])\"}\n    = 0\n"),
            "{dump}"
        );
        assert!(
            dump.contains("\n    read_file {\"path\":\"x\"}\n      = 1: a\n"),
            "{dump}"
        );
    }

    #[test]
    fn full_dump_preserves_visible_text_and_tool_state_without_private_context() {
        let (t, text) = transcript();
        let out = render_full(&t);
        assert_eq!(out.matches(&text).count(), 3, "{out}");
        for marker in [
            "ev (interrupted):",
            "failed:",
            "interrupted",
            "skipped",
            "no result",
            "recalled 1 facts",
        ] {
            assert!(out.contains(marker), "missing {marker}: {out}");
        }
        assert!(out.find("you:").unwrap() < out.find("ev (interrupted):").unwrap());
        assert!(out.find("shell ").unwrap() < out.find("pending ").unwrap());
        for secret in [
            "PRIVATE_REPLAY_SENTINEL",
            "RECALLED_SECRET_SENTINEL",
            "PRIVATE_SUMMARY_SENTINEL",
        ] {
            assert!(!out.contains(secret));
        }
    }

    #[test]
    fn full_dump_keeps_questions_answers_and_visible_notes() {
        let (mut t, _) = transcript();
        let Entry::Turn(turn) = &mut t.entries[0] else {
            panic!("turn");
        };
        turn.items.push(Item::Question {
            time: turn.start,
            question: ev_protocol::Question {
                questions: vec![ev_protocol::Query {
                    question: "choose\n  carefully".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            answer: Some(ev_protocol::Answer {
                answers: vec![ev_protocol::Reply {
                    text: "  yes\n\n界  ".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
        });
        turn.items.push(Item::Note(Note::Discard {
            time: turn.start,
            text: "discard\n  this".into(),
            reason: "new input".into(),
            input: String::new(),
        }));
        let out = render_full(&t);
        assert!(out.contains("asked choose\n  carefully:   yes\n\n界  "));
        assert!(out.contains("discarded: discard\n  this\nreason: new input"));
    }

    #[test]
    fn dump_prints_companion_usage_after_its_header() {
        let events = [
            json!({"type":"session", "session":{"id":"s", "cwd":"/w"}}),
            json!({"type":"input", "input":{"id":"i", "text":"go", "mode":"queue"}}),
            json!({"type":"observation", "observation":{
                "companion":ev_protocol::companion_id("s"), "exchange":"x", "base":0, "through":2,
                "label":{"title":"t", "state":"working"},
                "call":{"model":"label-model",
                    "usage":{"input_tokens":1_735_659, "output_tokens":25_330, "cost_usd":0.42}}}}),
        ];
        let mut t = Transcript::default();
        for (i, mut event) in events.into_iter().enumerate() {
            event["seq"] = (i + 1).into();
            event["time"] = "2026-10-18T12:00:00Z".into();
            t.push(&serde_json::from_value(event).unwrap());
        }
        assert_eq!(t.state.last_seq, 3);
        // exact counts, as the header's; the session's own stay 0.
        assert!(
            render(&t).starts_with(
                "s  go\n/w ·   · 0 in / 0 out\nCompanion usage · label-model · 1 call · 1735659 in · 25330 out · $0.4200\n\n"
            ),
            "{}",
            render(&t)
        );
    }

    #[test]
    fn compact_dump_is_byte_for_byte_compatible() {
        let (t, _) = transcript();
        let Entry::Turn(turn) = &t.entries[0] else {
            panic!("turn");
        };
        let short = one_line(&format!(
            "first  line\n\n{}\nlast\tline",
            "界🙂".repeat(180)
        ));
        let expected = format!(
            "s  \n ·   · 0 in / 0 out\n\n-- turn 1 · {} · interrupted · 0s\nyou: {short}\nev (interrupted): {short}\n  shell {{\"command\":\"echo hi\"}}\n    = failed: {short}\n  pending {{}}\n    = no result\n  recalled 1 facts\n  earlier messages compacted\n\n",
            crate::theme::local(turn.start, "%H:%M:%S")
        );
        assert_eq!(render(&t), expected);
    }

    #[test]
    fn compact_dump_keeps_existing_whitespace_and_limit() {
        assert_eq!(one_line(" a\n b\t界 "), "a b 界");
        assert_eq!(
            one_line(&"🙂".repeat(161)),
            format!("{}...", "🙂".repeat(160))
        );
        let (t, _) = transcript();
        let out = render(&t);
        assert!(out.contains("    = failed: first line "));
        assert!(!out.contains("skipped"));
    }
}
