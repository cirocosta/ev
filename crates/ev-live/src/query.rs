//! Questions about a followed session that its rows cannot answer
//! without carrying the answer in every snapshot: the whole prompt of a
//! turn, the text of a shell surface.
//!
//! Contract: a query runs inside the session's follow task, on the
//! runtime, against the folder's transcript, and hands its answer to a
//! callback that also runs on the runtime. The caller never waits and
//! never holds the transcript. The answer is a copy: it is as old as the
//! moment the follow task ran the query, and it changes nothing.
//! A session that is not open, a row that is not of the kind asked for,
//! and a follow that ended all answer with an error, never silently.

use std::sync::Arc;

use ev_protocol::{Entry, InstructionSource, Item, Time};

use crate::request::RequestError;

/// One recorded version of the prompt a turn's requests were prepared
/// with: a prompt that changes during a turn records again.
#[derive(Clone, Debug, PartialEq)]
pub struct PromptRevision {
    /// The journal's sequence number of the record.
    pub seq: u64,
    pub time: Time,
    /// `append` when the provider supplies its own tools.
    pub scope: Arc<str>,
    /// The system instructions the model received, whole.
    pub instructions: Arc<str>,
    /// The tool definitions as pretty JSON, or why there are none: the
    /// product's words, `No tool definitions were recorded.` or `Claude
    /// Code supplies its own tools; their definitions are not visible to
    /// ev.`
    pub tools: String,
}

/// The instructions and the prompt the model received for one turn.
#[derive(Clone, Debug, PartialEq)]
pub struct TurnPrompt {
    /// The turn's number, from 1.
    pub number: u32,
    /// What the reader asked, whole, not its first line; `/compact` for a
    /// turn that command started. Empty for a turn with no user message.
    pub prompt: String,
    /// The user messages that came later in the turn (steered input),
    /// oldest first.
    pub steered: Vec<String>,
    /// The recorded versions of the prompt, oldest first; empty for a log
    /// that never recorded one (older logs cannot reconstruct the exact
    /// prompt). The product shows the last first.
    pub revisions: Vec<PromptRevision>,
    /// The instruction files and the skill catalog the session loaded,
    /// formatted as the product's Sources page.
    pub sources: String,
}

/// The tools text of a revision, in the product's words.
fn tools_text(prompt: &ev_protocol::Prompt) -> String {
    if prompt.scope == "append" {
        return "Claude Code supplies its own tools; their definitions are not visible to ev."
            .into();
    }
    if prompt.tools.is_empty() {
        return "No tool definitions were recorded.".into();
    }
    let tools: Vec<_> = prompt
        .tools
        .iter()
        .map(ev_protocol::Opaque::value)
        .collect();
    serde_json::to_string_pretty(&tools).unwrap_or_default()
}

/// The Sources page of the product: instruction files, then the skills.
fn sources_text(
    sources: &[InstructionSource],
    instructions: &str,
    skills: &[ev_protocol::Skill],
) -> String {
    use std::fmt::Write as _;
    let mut text = String::from("Instruction files \u{b7} frozen when the session loaded\n\n");
    if sources.is_empty() {
        if instructions.is_empty() {
            text.push_str("No instruction files recorded.\n");
        } else {
            text.push_str("Individual source metadata was not recorded in this older session. Frozen project instructions:\n\n");
            text.push_str(instructions);
            text.push('\n');
        }
    }
    for source in sources {
        let _ = writeln!(text, "{}\n\n{}\n", source.path, source.text);
    }
    text.push_str("\nSkill catalog \u{b7} available, not necessarily read\n\n");
    if skills.is_empty() {
        text.push_str("No skills in the recorded catalog.");
    } else {
        for skill in skills {
            let _ = writeln!(
                text,
                "{}\n{}\n{}\n",
                skill.name, skill.path, skill.description
            );
        }
    }
    text
}

/// The prompt of the turn at entry `entry` of `transcript`.
pub(crate) fn turn_prompt(
    transcript: &ev_protocol::Transcript,
    entry: usize,
) -> Result<TurnPrompt, RequestError> {
    let Some(Entry::Turn(turn)) = transcript.entries.get(entry) else {
        return Err(RequestError::new("that row is not a turn"));
    };
    let users: Vec<&str> = turn
        .items
        .iter()
        .filter_map(|item| match item {
            Item::User { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let prompt = if turn.compact_requested() {
        ev_protocol::COMPACT_LABEL.to_owned()
    } else {
        users
            .first()
            .map(|&text| text.to_owned())
            .unwrap_or_default()
    };
    let steered = users
        .iter()
        .skip(usize::from(!turn.compact_requested()))
        .map(|&text| text.to_owned())
        .collect();
    let range = turn.prompts.clone();
    let revisions = transcript
        .prompts
        .get(range)
        .unwrap_or_default()
        .iter()
        .map(|(seq, time, prompt)| PromptRevision {
            seq: *seq,
            time: *time,
            scope: prompt.scope.as_str().into(),
            instructions: Arc::clone(&prompt.instructions),
            tools: tools_text(prompt),
        })
        .collect();
    let (instructions, files) = transcript.instructions();
    let (_, skills) = transcript.skills();
    Ok(TurnPrompt {
        number: u32::try_from(transcript.turn_number(entry)).unwrap_or(u32::MAX),
        prompt,
        steered,
        revisions,
        sources: sources_text(files, instructions, skills),
    })
}
