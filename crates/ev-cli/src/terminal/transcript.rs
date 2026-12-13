//! Read-only scrollback. Use the same layout as the live client, with the
//! full text of every selected reply and without any composer or replay cap.
use std::io::{self, Write};

use ev_protocol::{COMPACT_LABEL, Item, Transcript, Turn};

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
        let columns = rustix::termios::tcgetwinsize(stdout)
            .ok()
            .map(|size| usize::from(size.ws_col))
            .filter(|width| *width != 0)
            .unwrap_or(80);
        let color = feed::colors(
            true,
            std::env::var_os("NO_COLOR").is_some(),
            std::env::var("TERM").ok().as_deref(),
        );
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
        let declined = compact::refusals(turn);
        let mut items = turn.items.iter();
        while let Some(item) = items.next() {
            match item {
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
                Item::Tool(tool) => {
                    let nested = tool.message_seq == 0 && !tool.human_shell;
                    let width = if nested {
                        self.columns.saturating_sub(2)
                    } else {
                        self.columns
                    };
                    let row = compact::recorded_row(
                        tool,
                        &mut items,
                        transcript,
                        turn.end.is_some(),
                        declined.contains(tool.call.id.as_str()),
                        width,
                    );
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
