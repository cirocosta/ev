//! Read-only scrollback. Use the same layout as the live client, with the
//! full text of every selected reply and without any composer or replay cap.
use std::io::{self, Write};

use ev_protocol::{Answer, COMPACT_LABEL, Item, Question, Transcript, Turn};

use super::{
    compact,
    feed::{self, Block, Kind},
    unmark,
};
use crate::turn::Outcome;

pub(crate) struct TerminalTranscript {
    columns: usize,
    color: bool,
    grouping: feed::Grouping,
}

impl TerminalTranscript {
    pub(crate) fn for_stdout(stdout: &io::StdoutLock<'_>) -> Self {
        let (columns, color) = super::stdout_style(stdout);
        Self::new(columns, color)
    }

    pub(crate) fn new(columns: usize, color: bool) -> Self {
        Self {
            columns,
            color,
            grouping: feed::Grouping::default(),
        }
    }

    fn write(&mut self, out: &mut impl Write, kind: Kind, text: String) -> io::Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let block = Block::new(kind, text);
        let rendered = self
            .grouping
            .append_at(&block, self.color, Some(self.columns));
        writeln!(out, "{rendered}")
    }

    pub(crate) fn turn(
        &mut self,
        out: &mut impl Write,
        transcript: &Transcript,
        turn: &Turn,
        outcome: &Outcome,
    ) -> io::Result<()> {
        if turn.compact_requested() {
            self.write(out, Kind::Submission, feed::block(">", COMPACT_LABEL))?;
        }
        let mut items = turn.items.iter();
        while let Some(item) = items.next() {
            match item {
                Item::User { from, text, .. }
                    if let Some(label) = super::generated_work_input(*from, text) =>
                {
                    self.write(out, Kind::Context, feed::block("·", &label))?;
                }
                Item::User {
                    input,
                    text,
                    attachments,
                    ..
                } if !input.is_empty() => {
                    let mut text = feed::block(">", text);
                    feed::attachments(&mut text, "  ", attachments.len());
                    self.write(out, Kind::Submission, text)?;
                }
                Item::Assistant {
                    text,
                    commentary,
                    marks,
                    ..
                } => {
                    let text = unmark(text, marks);
                    let text = text.trim_matches('\n');
                    self.write(
                        out,
                        Kind::Assistant {
                            source_bytes: text.len(),
                            commentary: *commentary,
                        },
                        text.to_owned(),
                    )?;
                }
                Item::Question {
                    question, answer, ..
                } => {
                    let text = prompts(question, answer.as_ref(), turn.end.is_some());
                    self.write(out, Kind::Report, text)?;
                }
                Item::Approval {
                    approval, decision, ..
                } if ev_protocol::approval_call(
                    &turn.items[..turn.items.len() - items.len() - 1],
                    approval,
                )
                .is_none() =>
                {
                    let text = match decision {
                        Some(decision) if decision.approved => "Tool approval: allowed",
                        Some(decision) if decision.reason.is_empty() => "Tool approval: declined",
                        Some(_) => "Tool approval: not granted",
                        None => "Tool approval requested",
                    };
                    self.write(out, Kind::Report, text.into())?;
                }
                Item::Tool(tool) => {
                    // The card says more than a bare "ask". Keep exceptional
                    // results and calls without a matching adjacent card.
                    if tool.call.name == "ask"
                        && let Some(Item::Question { question, .. }) = items.as_slice().first()
                        && question.call_id == tool.call.id
                        && !question.questions.is_empty()
                        && tool.result.as_ref().map_or(turn.end.is_none(), |result| {
                            !result.failed && !result.interrupted && !result.skipped
                        })
                    {
                        continue;
                    }
                    let nested = tool.message_seq == 0 && !tool.human_shell;
                    let width = if nested {
                        self.columns.saturating_sub(2)
                    } else {
                        self.columns
                    };
                    let mut row = compact::recorded_row(
                        tool,
                        &mut items,
                        transcript,
                        turn.end.is_some(),
                        width,
                    );
                    if let Some(outcome) = tool.recorded_approval.as_deref() {
                        row.push_str("\n  ");
                        row.push_str(outcome);
                    }
                    let row = if nested { feed::nested(&row) } else { row };
                    self.write(out, Kind::Detail, row)?;
                }
                _ => {}
            }
        }
        if !outcome.ended() {
            self.write(out, Kind::Report, "turn running".into())?;
        } else if !outcome.error().is_empty() {
            self.write(out, Kind::Attention, outcome.error().into())?;
        }
        Ok(())
    }
}

fn prompts(question: &Question, answer: Option<&Answer>, ended: bool) -> String {
    let mut lines = Vec::new();
    for (i, query) in question.questions.iter().enumerate() {
        let state = match answer {
            None if !ended => "waiting",
            Some(a) if !a.reason.is_empty() => "withdrawn",
            Some(a) if let Some(reply) = a.answers.get(i) => {
                if reply.options.is_empty() && reply.text.trim().is_empty() {
                    "skipped"
                } else {
                    "answered"
                }
            }
            _ => "unanswered",
        };
        lines.push(format!("? {state}  {}", query.question));
    }
    lines.join("\n")
}
