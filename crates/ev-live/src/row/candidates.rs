//! Which cells of a table column a painter must measure to find the
//! column's width.
//!
//! The old viewer measures every cell in the face each of its characters
//! has. A painter on the UI thread cannot read a whole table, and the
//! cell with the most display columns is not always the widest in
//! points: inline code is monospaced, so a cell of fewer characters can
//! be wider. This keeps, per column, the cells that can be the widest:
//!
//! - the [`TOP`] cells with the most display columns, distinct by text,
//!   which covers ties and the variance of proportional glyphs (an `i`
//!   against a `W`);
//! - the Pareto frontier of `(plain columns, code columns)`, at most
//!   [`FRONT`] cells: a cell's width is close to `p * plain + m * code`
//!   for the proportional and monospaced advances `p` and `m`, and a
//!   linear function with positive weights is maximal on the frontier,
//!   whatever the ratio of the weights. So the widest cell in points is
//!   among the candidates, up to the variance of glyphs inside one
//!   face, for any font pair, as long as the frontier is not cut.
//!
//! The frontier is cut only past [`FRONT`] cells (a column whose cells
//! trade prose for code in many steps). Then the cell that is least
//! competitive is dropped: the one whose best score, against the best
//! cell, over the ratios in [`RATIOS`] is lowest. The width of the
//! column is then short by at most what that cell lacks at a ratio the
//! fonts have, which the tests bound at 3 percent for ratios from 0.7 to
//! 1.7 on random tables of up to 30 rows.

use std::ops::Range;
use std::sync::Arc;

use super::model::{Candidate, Span, SpanStyle};

/// Cells kept by display columns.
pub const TOP: usize = 4;
/// Cells kept on the frontier of prose and code columns.
pub const FRONT: usize = 6;
/// What a column of code takes against a column of prose, from a code
/// font much narrower than the prose's to one much wider: the ratios a
/// cut frontier is judged at.
const RATIOS: [f32; 6] = [0.7, 0.85, 1.0, 1.2, 1.4, 1.7];

/// One body cell, as offered.
#[derive(Clone, Copy)]
pub(super) struct Offer<'a> {
    pub text: &'a str,
    /// The spans of the row, over the row's text.
    pub spans: &'a [Span],
    /// The cell's bytes in the row's text.
    pub cell: (u32, u32),
    pub width: u32,
}

impl Offer<'_> {
    /// Display columns of the cell inside inline code.
    fn code(&self) -> u32 {
        let (start, end) = (self.cell.0 as usize, self.cell.1 as usize);
        self.spans
            .iter()
            .filter(|span| span.style.has(SpanStyle::CODE))
            .filter_map(|span| {
                let from = (span.range.start as usize).max(start);
                let to = (span.range.end as usize).min(end);
                (from < to).then(|| self.text.get(from - start..to - start))?
            })
            .map(super::markdown::display_width)
            .sum()
    }
}

/// A cell kept, with its columns of prose and of code.
#[derive(Clone)]
struct Kept<'a> {
    offer: Offer<'a>,
    plain: u32,
    code: u32,
}

impl Kept<'_> {
    fn total(&self) -> u32 {
        self.plain + self.code
    }
}

/// The candidates of one column, as its cells are offered.
#[derive(Default)]
pub(super) struct Picker<'a> {
    top: Vec<Kept<'a>>,
    front: Vec<Kept<'a>>,
}

impl<'a> Picker<'a> {
    pub fn offer(&mut self, offer: Offer<'a>) {
        let code = if offer.spans.is_empty() {
            0
        } else {
            offer.code()
        };
        let kept = Kept {
            offer,
            plain: offer.width.saturating_sub(code),
            code,
        };
        self.offer_top(&kept);
        self.offer_front(kept);
    }

    fn offer_top(&mut self, kept: &Kept<'a>) {
        let full = self.top.len() == TOP;
        // ties keep the first, so a cell must beat the last to enter
        if full && self.top[TOP - 1].total() >= kept.total() {
            return;
        }
        // the same text set in code is another cell
        if self.top.iter().any(|k| same(k, kept)) {
            return;
        }
        let at = self.top.partition_point(|k| k.total() >= kept.total());
        self.top.insert(at, kept.clone());
        self.top.truncate(TOP);
    }

    fn offer_front(&mut self, kept: Kept<'a>) {
        let dominated = |k: &Kept| k.plain >= kept.plain && k.code >= kept.code;
        if self.front.iter().any(dominated) {
            return;
        }
        self.front
            .retain(|k| !(kept.plain >= k.plain && kept.code >= k.code));
        self.front.push(kept);
        if self.front.len() > FRONT {
            let least = self.least_competitive();
            self.front.remove(least);
        }
    }

    /// The frontier cell that comes closest to the best at no ratio.
    fn least_competitive(&self) -> usize {
        // widths of a cell are far below 2^23 columns
        #[allow(clippy::cast_precision_loss)]
        let score = |k: &Kept, r: f32| k.plain as f32 + r * k.code as f32;
        let best: Vec<f32> = RATIOS
            .iter()
            .map(|&r| self.front.iter().map(|k| score(k, r)).fold(0.0, f32::max))
            .collect();
        let closest = |k: &Kept| {
            RATIOS
                .iter()
                .zip(&best)
                .map(|(&r, &best)| score(k, r) / best.max(1.0))
                .fold(0.0, f32::max)
        };
        (0..self.front.len())
            .min_by(|&a, &b| closest(&self.front[a]).total_cmp(&closest(&self.front[b])))
            .unwrap_or(0)
    }

    /// The kept cells, the widest in display columns first, each once.
    pub fn finish(self) -> Arc<[Candidate]> {
        let mut all = self.top;
        for kept in self.front {
            if !all.iter().any(|k| same(k, &kept)) {
                all.push(kept);
            }
        }
        all.sort_by_key(|k| std::cmp::Reverse(k.total()));
        all.iter().map(|k| candidate(&k.offer)).collect()
    }
}

fn same(a: &Kept, b: &Kept) -> bool {
    a.code == b.code && a.offer.text == b.offer.text
}

/// The cell as a text of its own, with its spans moved to it.
pub(super) fn candidate(offer: &Offer) -> Candidate {
    let (start, end) = offer.cell;
    let spans: Vec<Span> = offer
        .spans
        .iter()
        .filter(|span| span.range.start < end && span.range.end > start)
        .map(|span| Span {
            range: clip(&span.range, start, end),
            ..span.clone()
        })
        .collect();
    Candidate {
        text: offer.text.into(),
        spans: spans.into(),
    }
}

fn clip(range: &Range<u32>, start: u32, end: u32) -> Range<u32> {
    range.start.max(start) - start..range.end.min(end) - start
}
