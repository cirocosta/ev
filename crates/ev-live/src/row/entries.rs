//! The rows that are not items of a turn: a turn's head and end, a setup
//! or a note between turns, and the rows of the notes, memory recalls and
//! questions items carry.

use std::fmt::Write as _;
use std::sync::Arc;

use ev_protocol::{
    EndReason, Entry, Fact, Item, Note, Query, Recall, Setup, State, Transcript, Turn,
};
use unicode_segmentation::UnicodeSegmentation;

use super::model::{
    AsyncQuestionRow, MemoryFact, MemoryRow, NoteKind, NoteRow, QueryOption, QueryRow, RowBody,
    SetupLine, SetupState, TurnEndRow, TurnHead, TurnState,
};
use super::tools;
use super::{Fold, Piece, hints};

pub(super) fn query_row(query: &Query, reply: Option<&ev_protocol::Reply>) -> QueryRow {
    QueryRow {
        question: query.question.as_str().into(),
        hint: query.hint.as_str().into(),
        multiple: query.multiple,
        options: query
            .options
            .iter()
            .enumerate()
            .map(|(i, option)| QueryOption {
                title: option.title.as_str().into(),
                description: option.description.as_str().into(),
                recommended: option.recommended,
                chosen: reply.is_some_and(|r| r.options.contains(&i)),
            })
            .collect(),
        answer: reply
            .map(|reply| query.describe(reply))
            .unwrap_or_default()
            .into(),
    }
}

/// `text` cut to `chars` characters with an ellipsis, borrowed when it
/// fits.
fn clipped(text: &str, chars: usize) -> std::borrow::Cow<'_, str> {
    if text.len() <= chars {
        return text.into();
    }
    match text.char_indices().nth(chars) {
        Some((at, _)) => format!("{}...", &text[..at]).into(),
        None => text.into(),
    }
}

/// A recall is one closed line, "Recalled 3 memories", as quiet as the
/// iOS app, which shows none: its facts nest under it and show when the
/// reader opens it. The heading keeps key 0 and the facts' keys start
/// at 2, the ids they had beside the old disclosure.
///
/// The server recalls before each model step, so a long turn has many
/// recalls, `recalls` in order, and its first is its one line: the union
/// of their facts in the order first met, so a later recall appends
/// facts and keeps the keys of those before. A fact recalled again is
/// one row; one revised between steps (same id, new words) shows both
/// versions. What else is available is the newest recall's word.
pub(super) fn memory_rows<'a>(recalls: impl Iterator<Item = &'a Recall>, out: &mut Vec<Piece>) {
    let mut facts: Vec<&Fact> = Vec::new();
    let mut more = 0;
    for recall in recalls {
        more = recall.more;
        for fact in &recall.facts {
            let seen = facts.iter().any(|known| same_fact(known, fact));
            if !seen {
                facts.push(fact);
            }
        }
    }
    let count = tools::plural(facts.len(), "memory", "memories");
    out.push(Piece {
        key: 0,
        depth: 0,
        fold: if facts.is_empty() {
            Fold::None
        } else {
            Fold::Closed
        },
        body: RowBody::Memory(MemoryRow {
            label: format!("Recalled {count}").into(),
            available: (more > 0).then(|| {
                let noun = if more == 1 { "memory" } else { "memories" };
                format!("{more} other {noun} available").into()
            }),
        }),
    });
    let mut key = 2;
    for fact in facts {
        let level: Arc<str> = fact.level.as_str().into();
        let source: Arc<str> = fact.text.as_str().into();
        let mut start = 0;
        loop {
            let end = start + fact_piece_end(&source[start..]);
            out.push(Piece {
                key,
                depth: 1,
                fold: Fold::None,
                body: RowBody::MemoryFact(MemoryFact {
                    level: Arc::clone(&level),
                    source: Arc::clone(&source),
                    range: start..end,
                }),
            });
            key += 1;
            if end == source.len() {
                break;
            }
            start = end;
        }
    }
}

/// The same recorded fact: its id, level and words. A fact with no id is
/// never taken for another.
fn same_fact(a: &Fact, b: &Fact) -> bool {
    !a.id.is_empty() && a.id == b.id && a.level == b.level && a.text == b.text
}

/// Whether the recalls among the turn's items from `from` on may change
/// the line of its first recall, `first`. A long turn recalls before every
/// step, mostly what the step before recalled: a recall whose facts the
/// recall before it had, with the same word on what else is available,
/// leaves the line as it is. Comparing with the one recall before keeps
/// the check to a recall's own facts; a fact met further back reads as a
/// change, and rebuilding then keeps the rows as they were.
pub(super) fn recalls_change(turn: &Turn, first: usize, from: usize) -> bool {
    fn recall_of(item: &Item) -> Option<&Recall> {
        match item {
            Item::Memory { recall, .. } => Some(recall),
            _ => None,
        }
    }
    let Some(mut before) = turn.items[first..from].iter().rev().find_map(recall_of) else {
        return true;
    };
    for recall in turn.items[from..].iter().filter_map(recall_of) {
        let known = |fact: &Fact| before.facts.iter().any(|k| same_fact(k, fact));
        if recall.more != before.more || !recall.facts.iter().all(known) {
            return true;
        }
        before = recall;
    }
    false
}

/// A current stored fact fits one piece. Imported or historical text can be
/// longer. Bound the slice before searching for a break, and keep every byte.
fn fact_piece_end(text: &str) -> usize {
    const BYTES: usize = 1200;
    let end = text.floor_char_boundary(text.len().min(BYTES));
    let piece = &text[..end];
    if let Some((newline, _)) = piece.match_indices('\n').nth(super::blocks::MAX_LINES - 1) {
        return newline + 1;
    }
    if end == text.len() {
        return end;
    }
    // Include the next scalar so the window does not invent a break at the cap.
    let window = &text[..text.ceil_char_boundary(end + 1)];
    let mut last = 0;
    let mut space = None;
    for (at, grapheme) in window.grapheme_indices(true) {
        let next = at + grapheme.len();
        if next > end {
            break;
        }
        last = next;
        if next >= BYTES / 2 && grapheme.ends_with(char::is_whitespace) {
            space = Some(next);
        }
    }
    // One pathological cluster can exceed the whole budget. Keep its bytes
    // and make progress at a scalar boundary in that case.
    space.unwrap_or(if last == 0 { end } else { last })
}

pub(super) fn note(kind: NoteKind, text: impl Into<Arc<str>>, detail: &str) -> NoteRow {
    NoteRow {
        kind,
        text: text.into(),
        detail: detail.into(),
        lines: (0, 0),
    }
}

pub(crate) fn voice_line(role: &str, text: &str) -> NoteRow {
    let speaker = match role {
        "assistant" => "Live Voice",
        "user" => "You · Voice",
        _ => "Voice",
    };
    note(NoteKind::Voice, speaker, text)
}

pub(super) fn mode_label(transition: ev_protocol::ModeTransition) -> &'static str {
    use ev_protocol::ModeTransition::{
        GoalBlocked, GoalBudgetLimited, GoalCleared, GoalCompleted, GoalPaused, GoalReplaced,
        GoalResumed, GoalStarted, GoalVerified, PlanEntered, PlanExited, PlanImplemented,
    };
    match transition {
        PlanEntered => "Entered Plan mode",
        PlanExited => "Left Plan mode",
        PlanImplemented { goal: true } => "Plan accepted - Goal started",
        PlanImplemented { goal: false } => "Plan accepted for implementation",
        GoalStarted => "Goal started",
        GoalReplaced => "Goal replaced",
        GoalPaused => "Goal paused",
        GoalResumed => "Goal resumed",
        GoalCompleted => "Goal complete",
        GoalBlocked => "Goal blocked",
        GoalBudgetLimited => "Goal budget reached",
        GoalVerified => "Goal verified",
        GoalCleared => "Goal cleared",
    }
}

pub(super) fn diagram_title(status: &str) -> &'static str {
    match status {
        "requested" => "Diagram needs correction - fixing automatically",
        "corrected" => "Diagram corrected automatically",
        "stopped" => "Diagram could not be corrected automatically",
        "unavailable" => "Diagram validation unavailable",
        "interrupted" => "Diagram correction interrupted",
        "resolved" => "Diagram needs correction",
        _ => "Diagram repair update",
    }
}

/// A note in the product's words. `turn` resolves a diagram repair's
/// status.
pub fn note_row(note_: &Note, turn: Option<&Turn>, cwd: &str) -> NoteRow {
    match note_ {
        Note::ModeTransition { transition, .. } => {
            note(NoteKind::Mode, mode_label(*transition), "")
        }
        Note::PeerMail {
            mail, delivered, ..
        } => {
            let from = hints::atom(&mail.from.session);
            let state = if *delivered {
                ""
            } else {
                " (not delivered yet)"
            };
            note(
                NoteKind::Mail,
                format!("Mail from session {}{state}", short(&from)),
                &clipped(&mail.text, 400),
            )
        }
        Note::PeerMailHistory { text, .. } => note(NoteKind::Mail, "Mail", &clipped(text, 400)),
        Note::ForkCreated { fork, .. } => {
            note(NoteKind::Fork, format!("Created fork: {}", fork.title), "")
        }
        Note::ForkOrigin { origin, .. } => {
            note(NoteKind::Fork, format!("Forked from {}", origin.title), "")
        }
        Note::DiagramRepair(repair) => {
            let status = match turn {
                Some(turn) => turn.diagram_repair_status(repair),
                None if repair.status == "requested" => "interrupted",
                None => &repair.status,
            };
            note(
                NoteKind::Diagram,
                diagram_title(status),
                &format!(
                    "Attempt {} · {} block {}\n{}",
                    repair.attempt, repair.language, repair.block, repair.diagnostic
                ),
            )
        }
        Note::Discard { text, reason, .. } => note(
            NoteKind::Discard,
            format!("Discarded {text:?}: {reason}"),
            "",
        ),
        Note::CompactRequested { .. } => {
            note(NoteKind::CompactRequested, ev_protocol::COMPACT_LABEL, "")
        }
        Note::Compact { .. } => note(
            NoteKind::Compact,
            "Earlier messages compacted for the model",
            "",
        ),
        Note::FileEdit { edit, .. } => {
            let path = hints::workspace_path(&edit.edit.path, cwd);
            // the server records which client saved; a viewer's save is
            // the reader's own, and an id means nothing to a reader
            let text = if viewer(&edit.client) {
                format!("You edited {path}")
            } else {
                format!("Edited outside the session: {path}")
            };
            NoteRow {
                lines: (edit.edit.added, edit.edit.removed),
                ..note(NoteKind::FileEdit, text, "")
            }
        }
        // a card has a row of its own (`async_question`); this is only
        // what a caller that asks for its note reads
        Note::AsyncQuestion { .. } => note(NoteKind::Mode, "Question", ""),
        Note::Close { .. } => note(NoteKind::Close, "Session closed", ""),
        Note::Voice { voice, .. } if voice.action == ev_protocol::VOICE_UTTERANCE => {
            voice_line(&voice.role, &voice.text)
        }
        Note::Voice { voice, .. } => note(
            NoteKind::Voice,
            match voice.action.as_str() {
                ev_protocol::VOICE_START => "Voice started".to_owned(),
                ev_protocol::VOICE_END => "Voice ended".to_owned(),
                _ => voice.text.clone(),
            },
            "",
        ),
        Note::Error(err) => note(NoteKind::Error, format!("Could not read {err}"), ""),
    }
}

pub(super) fn short(id: &str) -> &str {
    id.char_indices().nth(12).map_or(id, |(at, _)| &id[..at])
}

/// The head row of a turn.
pub fn turn_head(transcript: &Transcript, entry: usize, turn: &Turn) -> RowBody {
    let state = match &turn.end {
        None => TurnState::Running,
        Some((_, end)) => end_state(&end.status),
    };
    let human_shell = turn.is_human_shell();
    let prompt = if human_shell {
        turn.items.iter().find_map(|item| match item {
            Item::Tool(tool) if tool.human_shell => Some(tools::argument(&tool.call, "command")),
            _ => None,
        })
    } else {
        turn.prompt()
    }
    .unwrap_or_default();
    let first = prompt
        .lines()
        .find(|l| !l.trim_ascii().is_empty())
        .unwrap_or_default();
    RowBody::Turn(TurnHead {
        human_shell,
        number: u32::try_from(transcript.turn_number(entry)).unwrap_or(u32::MAX),
        start: turn.start,
        state,
        prompt: clipped(first.trim_ascii(), 160).as_ref().into(),
    })
}

pub(super) fn end_state(status: &str) -> TurnState {
    match status {
        "interrupted" | "cancelled" | "canceled" => TurnState::Interrupted,
        "error" | "failed" => TurnState::Failed,
        _ => TurnState::Done,
    }
}

/// The end row of a turn that ended. `bubble` says a user message of the
/// turn has rows, whose controls carry the turn's Prompt; without one the
/// end row carries it.
pub fn turn_end(turn: &Turn, key: u64, machine: &Arc<str>, bubble: bool) -> Option<RowBody> {
    let (time, end) = turn.end.as_ref()?;
    let worked = (*time - turn.start).num_milliseconds();
    let missing = (end.reason == EndReason::Credentials && !end.connection.is_empty())
        .then_some(end.connection.as_str());
    let mut short = tools::Label::new();
    let label: Arc<str> = if write!(short, "Worked for ")
        .and_then(|()| tools::write_duration(&mut short, worked))
        .is_ok()
    {
        short.as_str().into()
    } else {
        format!("Worked for {}", tools::duration(worked)).into()
    };
    // a failed compaction and a missing key say their error elsewhere.
    let error = (!end.error.is_empty() && end.reason != EndReason::Compaction && missing.is_none())
        .then_some(end.error.as_str());
    Some(RowBody::TurnEnd(TurnEndRow {
        turn: super::RowId::of(super::Kind::TurnStart, key),
        state: end_state(&end.status),
        label,
        worked_ms: worked,
        input_tokens: end.usage.input_tokens,
        output_tokens: end.usage.output_tokens,
        cost_usd: tools::cost(end.usage.cost_usd).map(|_| end.usage.cost_usd),
        error: error.map(Into::into),
        missing_key: missing.map(Into::into),
        missing_key_machine: missing
            .and_then(|_| (!machine.is_empty()).then(|| Arc::clone(machine))),
        prompt_here: !bubble,
    }))
}

/// A run of edits of one file by one client in a row, which reads as
/// one row at its first entry, `head`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct EditRun {
    pub(crate) head: usize,
    pub(crate) end: usize,
    pub(crate) count: u32,
    pub(crate) added: u64,
    pub(crate) removed: u64,
}

impl EditRun {
    /// The run entry `at` starts, if it is an edit.
    pub(crate) fn start(transcript: &Transcript, at: usize) -> Option<Self> {
        let Some(Entry::Note(Note::FileEdit { edit, .. })) = transcript.entries.get(at) else {
            return None;
        };
        Some(Self {
            head: at,
            end: at,
            count: 1,
            added: edit.edit.added,
            removed: edit.edit.removed,
        })
    }

    /// Takes entry `end + 1` into the run.
    pub(crate) fn push(&mut self, transcript: &Transcript) {
        self.end += 1;
        if let Some(Entry::Note(Note::FileEdit { edit, .. })) = transcript.entries.get(self.end) {
            self.count += 1;
            self.added += edit.edit.added;
            self.removed += edit.edit.removed;
        }
    }

    /// The run that ends at `end`, walked once: for a rewind, or a run
    /// the index does not hold.
    pub(crate) fn ending_at(transcript: &Transcript, end: usize) -> Option<Self> {
        let entries = &transcript.entries;
        let mut head = end;
        while head > 0 && same_edit(entries.get(head - 1)?, entries.get(head)?) {
            head -= 1;
        }
        let mut run = Self::start(transcript, head)?;
        while run.end < end {
            run.push(transcript);
        }
        Some(run)
    }
}

/// Whether entry `at` goes on the run of edits before it.
pub(crate) fn continues_run(transcript: &Transcript, at: usize) -> bool {
    let entries = &transcript.entries;
    at > 0 && at < entries.len() && same_edit(&entries[at - 1], &entries[at])
}

/// The row of a run of edits: its first edit's, counting them all.
pub(crate) fn run_body(transcript: &Transcript, run: &EditRun, cwd: &str) -> Option<RowBody> {
    let mut body = plain_entry(transcript.entries.get(run.head)?, cwd, &transcript.state)?;
    if let RowBody::Note(row) = &mut body {
        row.lines = (run.added, run.removed);
        if run.count > 1 {
            row.text = format!("{} · {} edits", row.text, run.count).into();
        }
    }
    Some(body)
}

/// The row of entry `at`, which is not a turn. Edits of one file by one
/// client in a row read as one: the first edit's row counts them and
/// sums their lines, and the others have no row. `run` is the run the
/// index holds; one it does not hold is walked.
pub(crate) fn entry_body(
    transcript: &Transcript,
    at: usize,
    cwd: &str,
    run: Option<&EditRun>,
) -> Option<RowBody> {
    if continues_run(transcript, at) {
        return None;
    }
    if let Some(run) = run.filter(|r| r.head == at) {
        return run_body(transcript, run, cwd);
    }
    let mut run = EditRun::start(transcript, at);
    if let Some(run) = &mut run {
        while continues_run(transcript, run.end + 1) {
            run.push(transcript);
        }
        return run_body(transcript, run, cwd);
    }
    plain_entry(transcript.entries.get(at)?, cwd, &transcript.state)
}

/// Whether `next` edits the file `prev` edits, by the same recorded
/// client: two desks, or two other clients, are two authors.
fn same_edit(prev: &Entry, next: &Entry) -> bool {
    match (prev, next) {
        (
            Entry::Note(Note::FileEdit { edit: a, .. }),
            Entry::Note(Note::FileEdit { edit: b, .. }),
        ) => a.edit.path == b.edit.path && a.client == b.client,
        _ => false,
    }
}

/// Whether a desk or viewer saved: the reader's own edit.
fn viewer(client: &str) -> bool {
    client.starts_with("ev-desk-") || client.starts_with("ev-view-")
}

pub fn plain_entry(entry: &Entry, cwd: &str, state: &State) -> Option<RowBody> {
    match entry {
        Entry::Setup(setup) => Some(setup_line(setup)),
        Entry::Note(Note::AsyncQuestion { id }) => async_question(state, id),
        Entry::Turn(_) => None,
        Entry::Note(n) => Some(RowBody::Note(note_row(n, None, cwd))),
    }
}

/// The row of card `id` as the folded journal has it now; none for a
/// card the state does not hold.
pub(super) fn async_question(state: &State, id: &str) -> Option<RowBody> {
    let card = state.async_card(id)?;
    let answers = card.answers.as_deref();
    Some(RowBody::AsyncQuestion(AsyncQuestionRow {
        id: id.into(),
        status: card.status,
        queries: card
            .post
            .questions
            .iter()
            .enumerate()
            .map(|(i, query)| query_row(query, answers.and_then(|a| a.get(i))))
            .collect(),
        attempt: card.attempt.as_deref().map(Into::into),
        delivery_uncertain: card.delivery_uncertain,
    }))
}

pub(super) fn setup_line(setup: &Setup) -> RowBody {
    RowBody::Setup(SetupLine {
        cwd: setup.path.as_str().into(),
        repository: setup.repository.as_str().into(),
        branch: setup.branch.as_str().into(),
        state: if setup.failed {
            SetupState::Failed
        } else if setup.end.is_some() {
            SetupState::Ready
        } else {
            SetupState::Pending
        },
        error: setup
            .error
            .as_ref()
            .map(|e| format!("{}: {}", e.phase, e.message).into()),
    })
}

#[cfg(test)]
mod tests;
