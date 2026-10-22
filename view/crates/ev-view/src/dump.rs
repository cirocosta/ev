//! Plain-text rendering of a transcript, to check it without a window.

use std::fmt::Write as _;

use ev_protocol::{Entry, Item, Note, Transcript, Turn};

pub fn render(t: &Transcript) -> String {
    let mut out = String::new();
    let s = &t.state;
    let _ = writeln!(out, "{}  {}", s.session.id, s.title);
    let _ = writeln!(
        out,
        "{} · {} {} · {} in / {} out{}\n",
        s.session.cwd,
        s.session.settings.model,
        s.session.settings.effort,
        s.usage.input_tokens,
        s.usage.output_tokens,
        if s.closed { " · closed" } else { "" },
    );
    let (root, skills) = t.skills();
    render_skills(&mut out, root, skills);
    let mut number = 0;
    for entry in &t.entries {
        match entry {
            Entry::Turn(turn) => {
                number += 1;
                render_turn(&mut out, number, turn);
            }
            Entry::Setup(setup) => render_setup(&mut out, setup),
            Entry::Note(note) => {
                let _ = writeln!(out, "{}\n", note_line(note));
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

fn render_turn(out: &mut String, number: usize, turn: &Turn) {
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
    for item in &turn.items {
        match item {
            Item::User { text, .. } => {
                let _ = writeln!(out, "you: {}", one_line(text));
            }
            Item::Assistant {
                text, interrupted, ..
            } => {
                let mark = if *interrupted { " (interrupted)" } else { "" };
                let _ = writeln!(out, "ev{mark}: {}", one_line(text));
            }
            Item::Tool(tool) => {
                let result = tool.result.as_ref().map_or("no result".to_string(), |r| {
                    let mark = if r.failed { "failed: " } else { "" };
                    format!("{mark}{}", one_line(&r.text))
                });
                let _ = writeln!(out, "  {} {}", tool.call.name, tool.call.arguments);
                let _ = writeln!(out, "    = {result}");
                if let Some(child) = &tool.child {
                    let _ = writeln!(out, "    child {} on {}", child.session, child.machine);
                }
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
            } => {
                for (i, query) in question.questions.iter().enumerate() {
                    let reply = match answer {
                        Some(a) => a
                            .answers
                            .get(i)
                            .map_or_else(|| a.reason.clone(), |r| query.describe(r)),
                        None => "waiting".to_string(),
                    };
                    let _ = writeln!(out, "  asked {}: {reply}", one_line(&query.question));
                }
            }
            Item::Note(note) => {
                let _ = writeln!(out, "  {}", note_line(note));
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

fn note_line(note: &Note) -> String {
    match note {
        Note::DiagramRepair(repair) => format!(
            "diagram repair {} · attempt {} · {} block {}: {}",
            repair.status,
            repair.attempt,
            repair.language,
            repair.block,
            one_line(&repair.diagnostic)
        ),
        Note::Discard { text, reason, .. } => format!("discarded {:?}: {reason}", one_line(text)),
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
