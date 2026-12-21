//! The row model: what a feed draws, one row per visible thing.
//!
//! Contract: a [`Row`] has an id that is stable for its life and derived
//! from what the journal fixes (the sequence number that created it, a
//! tool's call id, a turn's id), never from its position. Its `rev` rises
//! when its body, depth or fold default changes. The body is behind an
//! `Arc`, so a snapshot that keeps a row keeps its text without copying
//! it.
//!
//! Rows nest by depth: a turn is depth 0 and its items are deeper; an
//! activity group nests its calls, and a call nests its output, diff or
//! test rows. A row is at most about 40 lines of text, so long content is
//! many rows. See [`model`] for the types and [`dump`] for a plain-text
//! rendering used by tests.
//!
//! `derive` is the one function that reads the transcript.

use std::hash::Hasher;
use std::sync::Arc;

use rustc_hash::FxHasher;

mod blocks;
mod candidates;
mod derive;
mod detail;
pub mod document;
mod dump;
mod edited;
mod entries;
mod groups;
pub(crate) mod hints;
mod items;
mod layout;
mod links;
mod markdown;
#[cfg(feature = "perf")]
pub(crate) use markdown::work as markdown_work;
pub mod model;
mod process;
pub mod setup;
mod shell;
mod stream;
mod surface;
pub(crate) mod tools;
mod turn;
mod waits;

pub use derive::duplicate_id;
pub(crate) use derive::{EntryIndex, derive, turn_key};
pub use detail::changed_words;
pub use dump::dump;
pub(crate) use entries::voice_line;
pub use hints::{scoped_hint, tool_label};
pub(crate) use items::tool_id;
pub use model::*;

/// The feed row of item `item` of entry `entry`, when it is a tool call or
/// a recall of memory: where a memory panel's "in this session" names.
/// Every recall of a turn names its first, the turn's one recall line.
/// The ids are those `items::build` gives the two kinds.
pub(crate) fn memory_place(
    transcript: &ev_protocol::Transcript,
    (entry, item): (usize, usize),
) -> Option<RowId> {
    let ev_protocol::Entry::Turn(turn) = transcript.entries.get(entry)? else {
        return None;
    };
    let key = turn_key(&turn.id, entry);
    match turn.items.get(item)? {
        ev_protocol::Item::Tool(tool) => Some(tool_id(key, &tool.call.id)),
        // the turn's recalls show as the line of its first
        ev_protocol::Item::Memory { .. } => {
            let first = items::first_memory(turn).unwrap_or(item);
            Some(RowId::of(Kind::Note, mix(key, first as u64 + 1)))
        }
        _ => None,
    }
}

/// The words of `src` as one paragraph of inline Markdown shows them,
/// without the marks: what a line that quotes a fact says.
pub fn inline_words(src: &str) -> Arc<str> {
    inline_paragraph(src).map_or_else(|| src.into(), |(text, _)| text)
}

/// `src` read as one paragraph of inline Markdown, by the feed's parser:
/// its text without the marks and the spans of code and emphasis over
/// it. A link shows as its text. `None` when `src` is not one paragraph
/// (a list, a heading, several paragraphs), which shows as it is
/// written, or when it has no span at all.
pub(crate) fn inline_paragraph(src: &str) -> Option<(Arc<str>, Arc<[Span]>)> {
    let parsed = markdown::parse(src, Role::Answer);
    let [block] = parsed.blocks.as_slice() else {
        return None;
    };
    if block.kind != BlockKind::Paragraph {
        return None;
    }
    let spans: Vec<Span> = block
        .spans
        .iter()
        .filter_map(|span| {
            let style = SpanStyle(span.style.0 & !SpanStyle::LINK);
            (style.0 != 0).then(|| Span {
                range: span.range.clone(),
                style,
                link: None,
                target: None,
            })
        })
        .collect();
    if spans.is_empty() && *block.text == *src {
        return None;
    }
    Some((Arc::clone(&block.text), spans.into()))
}

#[doc(hidden)]
pub mod internals {
    //! Pieces the crate's own tests and perf cases reach.
    pub use super::blocks::{MAX_LINES, Parsed, plain};
    pub use super::hints::shared_hint;
    pub use super::markdown::{parse, parse_with_parser};
    pub use super::shell::{preview as shell_preview, title as shell_title};
    pub use super::tools::verb;

    /// The detail rows of a result's text, as a count (for tests and cases).
    pub fn output_rows(text: &str) -> usize {
        let mut out = Vec::new();
        super::detail::output(super::OutputKind::Result, text, 1, &mut out);
        out.len()
    }

    /// The rows of a diff and the changed words they carry (for cases).
    pub fn diff_rows(facts: &ev_protocol::DiffFacts) -> (usize, usize) {
        let mut out = Vec::new();
        super::detail::diff("a.rs", facts, 1, &mut out);
        let marks = out
            .iter()
            .map(|p| match &p.body {
                super::RowBody::Diff(d) => d.marks.len(),
                _ => 0,
            })
            .sum();
        (out.len(), marks)
    }
}

/// The rows of a diff on its own, outside any feed: chunks of at most 40
/// lines at depth 0, the first one folded over the rest when the diff is
/// longer than its preview, as under a call. `base` keeps the ids of two
/// diffs apart; `rev` is every row's revision, so a diff made again for
/// a newer answer replaces what a surface prepared.
pub(crate) fn diff_rows(
    path: &str,
    facts: &ev_protocol::DiffFacts,
    base: u64,
    rev: u32,
) -> Vec<Row> {
    let mut pieces = Vec::new();
    detail::diff(path, facts, 0, &mut pieces);
    pieces
        .into_iter()
        .map(|piece| Row {
            id: RowId::of(Kind::Part, mix(base, piece.key)),
            rev,
            depth: piece.depth,
            fold: piece.fold,
            body: std::sync::Arc::new(piece.body),
        })
        .collect()
}

/// A row's identity, stable while the row lives.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct RowId(pub u64);

/// What kind of thing an id names, so two kinds never collide on a key.
#[derive(Copy, Clone)]
pub(crate) enum Kind {
    Setup,
    TurnStart,
    User,
    /// An assistant message and the stream text that precedes it share
    /// this kind and key, so the recorded message takes the stream's ids.
    Model,
    Thinking,
    Tool,
    TurnEnd,
    Approval,
    Question,
    Note,
    /// A group, keyed by its first member.
    Group,
    /// A part of an item: a text block, a detail row.
    Part,
    Caption,
}

impl RowId {
    /// An id from a kind and a key the journal fixes.
    pub(crate) fn of(kind: Kind, key: u64) -> Self {
        // splitmix64 finalizer over the key and kind.
        let mut x = key.wrapping_add((kind as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        Self(x ^ (x >> 31))
    }

    /// The id of part `key` of the item or message `self`; part 0 is the
    /// item itself.
    pub(crate) fn part(self, key: u64) -> Self {
        if key == 0 {
            self
        } else {
            Self::of(Kind::Part, mix(self.0, key))
        }
    }
}

/// The hash of a string a journal fixes (a call id, a turn id).
pub(crate) fn text_key(text: &str) -> u64 {
    let mut hasher = FxHasher::default();
    hasher.write(text.as_bytes());
    hasher.finish()
}

/// Mixes a second key into a first, so ids keyed by a name that is
/// unique only within a turn (a segment, a call, an approval) differ
/// between turns.
pub(crate) fn mix(turn: u64, name: u64) -> u64 {
    turn.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(23) ^ name
}

/// A row before it has an id, a revision and an absolute depth: a part
/// of an item's rows.
pub(crate) struct Piece {
    /// 0 for the item's own row, else the part's key.
    pub key: u64,
    /// Relative to the item.
    pub depth: u8,
    pub fold: Fold,
    pub body: RowBody,
}
