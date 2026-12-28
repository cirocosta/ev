//! Searching the rows of a session: what text a row offers, and the scan
//! that finds a query in all of it. The scan is a plain function over a
//! snapshot's rows, so it runs on a worker thread; [`feed::search`] owns
//! the thread and the results.
//!
//! Matching is exact and case sensitive. A row offers the text it
//! draws: a prompt's or an answer's block (the streaming answer is one),
//! and a tool result's chunk. Rows that fold away are searched too: the
//! scan reads the snapshot, not what the surface shows.
//!
//! [`feed::search`]: crate::feed::search

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use ev_live::row::model::Role;
use ev_live::{Row as LiveRow, RowBody, Tree};

use crate::feed::search::{Match, MatchSet};

/// The text of a row a search reads, if the row has any.
pub fn text_of(body: &RowBody) -> Option<&str> {
    match body {
        RowBody::Text(block)
            if matches!(
                block.role,
                Role::User | Role::Answer | Role::Said | Role::Voice
            ) =>
        {
            Some(&block.text)
        }
        RowBody::Output(chunk) => Some(chunk.text()),
        _ => None,
    }
}

/// How many rows are scanned between two looks at the cancel flag.
const CHECK_EVERY: usize = 256;

/// Every place `query` occurs in the text of `rows`, at most `cap`. `None`
/// when `cancel` was set before the scan ended. `scanned` counts the rows
/// read, so a test can tell the scan did the work. `before` is the set
/// the new one replaces. `prefix` rows have the same text, order, ids
/// and query as before. A capped set may lack matches in those rows.
pub fn scan(
    rows: &Tree<LiveRow>,
    query: &str,
    cap: usize,
    cancel: &AtomicBool,
    scanned: &AtomicU64,
    before: &MatchSet,
    prefix: usize,
) -> Option<MatchSet> {
    let mut found = Vec::new();
    let mut capped = false;
    if !query.is_empty() {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let from = if before.capped() || prefix > rows.len() {
            0
        } else {
            prefix
        };
        if from > 0 {
            found.extend_from_slice(before.before_row(from));
        }
        'rows: for (offset, row) in rows.range(from..rows.len()).enumerate() {
            if offset % CHECK_EVERY == 0 && cancel.load(Ordering::Relaxed) {
                return None;
            }
            scanned.fetch_add(1, Ordering::Relaxed);
            let Some(text) = text_of(&row.body) else {
                continue;
            };
            for (at, _) in text.match_indices(query) {
                if found.len() >= cap {
                    capped = true;
                    break 'rows;
                }
                let start = u32::try_from(at).unwrap_or(u32::MAX);
                let end = u32::try_from(at + query.len()).unwrap_or(u32::MAX);
                found.push(Match {
                    row: row.id.0,
                    index: u32::try_from(from + offset).unwrap_or(u32::MAX),
                    range: start..end,
                });
            }
        }
    }
    (!cancel.load(Ordering::Relaxed)).then(|| MatchSet::new(found, capped, before))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ev_live::row::model::{BlockKind, TextBlock};
    use ev_live::{Fold, RowId};

    use super::*;

    fn block(role: Role, text: &str) -> TextBlock {
        TextBlock {
            role,
            kind: BlockKind::Paragraph,
            indent: 0,
            blank_lines_before: 0,
            spans: Arc::from(Vec::new()),
            text: text.into(),
            live: false,
            interrupted: false,
            from_voice: false,
            opens: false,
            message_offset: 0,
            journal_seq: None,
        }
    }

    fn rows(texts: &[(Role, &str)]) -> Tree<LiveRow> {
        texts
            .iter()
            .enumerate()
            .map(|(n, (role, text))| LiveRow {
                id: RowId(n as u64 + 1),
                rev: 1,
                depth: 1,
                fold: Fold::None,
                body: Arc::new(RowBody::Text(block(*role, text))),
            })
            .collect()
    }

    fn run(rows: &Tree<LiveRow>, query: &str, cap: usize) -> MatchSet {
        let scanned = AtomicU64::new(0);
        scan(
            rows,
            query,
            cap,
            &AtomicBool::new(false),
            &scanned,
            &MatchSet::default(),
            0,
        )
        .expect("not cancelled")
    }

    #[test]
    fn a_match_is_exact_case_sensitive_and_in_row_order_with_its_bytes() {
        let rows = rows(&[
            (Role::User, "a Needle and a needle"),
            (Role::Thinking, "needle in thought"),
            (Role::Answer, "needleneedle"),
        ]);
        let set = run(&rows, "needle", 100);
        let found: Vec<_> = (0..set.len())
            .map(|at| {
                let m = set.get(at).expect("match");
                (m.row, m.index, m.range.clone())
            })
            .collect();
        // thinking is not searched; the second row does not exist for it
        assert_eq!(found, vec![(1, 0, 15..21), (3, 2, 0..6), (3, 2, 6..12)]);
        assert_eq!(
            set.in_row(3).map(|(first, list)| (first, list.len())),
            Some((1, 2))
        );
        assert!(set.in_row(2).is_none());
        assert!(!set.capped());
        assert_eq!(
            set.first_from(1),
            Some(1),
            "the first at or after row index 1"
        );
        assert_eq!(set.first_from(3), None);
    }

    #[test]
    fn the_scan_stops_at_the_cap_and_says_so() {
        let rows = rows(&[(Role::Answer, "x x x x x x x x x x")]);
        let set = run(&rows, "x", 4);
        assert_eq!(set.len(), 4);
        assert!(set.capped());
        assert!(
            !run(&rows, "x", 10).capped(),
            "ten matches fit under a cap of ten"
        );
    }

    #[test]
    fn refreshing_a_suffix_gives_the_same_matches_as_a_full_scan() {
        let was = [
            (Role::User, "x x"),
            (Role::Answer, "x"),
            (Role::Answer, "y"),
        ];
        let cancel = AtomicBool::new(false);
        let scanned = AtomicU64::new(0);
        for cap in 1..=6 {
            let before = run(&rows(&was), "x", cap);
            for prefix in 0..=was.len() {
                // Truncate, replace or grow the tail. An extra match
                // past the cap may appear or disappear in any case.
                for suffix in ["", "y", "xx", "xxyx"] {
                    let mut now = was[..prefix].to_vec();
                    if !suffix.is_empty() {
                        now.push((Role::Answer, suffix));
                    }
                    let snapshot = rows(&now);
                    let full = run(&snapshot, "x", cap);
                    let fresh =
                        scan(&snapshot, "x", cap, &cancel, &scanned, &before, prefix).unwrap();
                    assert_eq!(fresh.capped(), full.capped());
                    assert_eq!(fresh.len(), full.len());
                    for at in 0..full.len() {
                        assert_eq!(fresh.get(at), full.get(at));
                    }
                }
            }
        }
    }

    #[test]
    fn a_scan_that_is_cancelled_stops_early_and_publishes_nothing() {
        let texts: Vec<(Role, &str)> = vec![(Role::Answer, "text"); 5_000];
        let rows = rows(&texts);
        let scanned = AtomicU64::new(0);
        let cancel = AtomicBool::new(true);
        assert!(
            scan(
                &rows,
                "text",
                100_000,
                &cancel,
                &scanned,
                &MatchSet::default(),
                0,
            )
            .is_none()
        );
        assert!(
            scanned.load(Ordering::Relaxed) < 5_000,
            "it did not read every row after the cancel"
        );
        // and a scan that is not cancelled reads them all
        let scanned = AtomicU64::new(0);
        let done = scan(
            &rows,
            "text",
            100_000,
            &AtomicBool::new(false),
            &scanned,
            &MatchSet::default(),
            0,
        );
        assert_eq!(done.map(|set| set.len()), Some(5_000));
        assert_eq!(scanned.load(Ordering::Relaxed), 5_000);
    }
}
