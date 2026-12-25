//! The files a turn changed, as its end lists them: each once, with the
//! lines it gained and lost from before the turn's first edit to after its
//! last. An agent often edits a file again, so the counts of its calls do
//! not add up to what a diff shows. The recorded hunks do: a line that one
//! edit added and a later one took out is in neither count.

use std::ops::Range;
use std::sync::Arc;

use ev_protocol::{DiffFacts, EditFacts, Facts, Item, ToolResult, Turn};

use super::hints::workspace_path;
use super::model::{DiffChunk, EditedFile, Row, RowBody};
use crate::Tree;

/// The recorded edits behind one file on a turn's Edited files card.
#[derive(Debug)]
pub struct RecordedFile {
    pub file: EditedFile,
    /// In call order. An empty patch means that call recorded no hunks.
    pub patches: Vec<Vec<DiffChunk>>,
}

/// Takes the evidence for one presented turn, even inside an inline child.
/// Folded details are still in the tree. No new parsing or reads are needed.
pub fn recorded_files(rows: &Tree<Row>, end: usize) -> Option<Vec<RecordedFile>> {
    let tail = rows.get(end)?;
    let RowBody::TurnEnd(summary) = &*tail.body else {
        return None;
    };
    let start = (0..end)
        .rev()
        .find(|&i| rows.get(i).is_some_and(|row| row.depth < tail.depth))?;
    if !matches!(&*rows.get(start)?.body, RowBody::Turn(_)) {
        return None;
    }
    let indices: rustc_hash::FxHashMap<_, _> = summary
        .edited
        .iter()
        .enumerate()
        .map(|(i, file)| (&*file.path, i))
        .collect();
    let mut files: Vec<_> = summary
        .edited
        .iter()
        .map(|file| RecordedFile {
            file: file.clone(),
            patches: Vec::new(),
        })
        .collect();
    let mut child = None;
    let mut patch = None;
    for row in rows.range(start + 1..end) {
        if child.is_some_and(|depth| row.depth > depth) {
            continue;
        }
        child = None;
        if let Some((depth, _)) = patch
            && row.depth <= depth
        {
            patch = None;
        }
        match &*row.body {
            RowBody::Child(_) => {
                child = Some(row.depth);
            }
            RowBody::Tool(call) => {
                patch = None;
                if let Some(edit) = &call.recorded_edit
                    && let Some(&index) = indices.get(&*edit.path)
                {
                    files[index].patches.push(Vec::new());
                    if edit.has_patch {
                        patch = Some((row.depth, index));
                    }
                }
            }
            RowBody::Diff(chunk) => {
                if let Some((depth, index)) = patch
                    && row.depth == depth + 1
                    && chunk.path == files[index].file.path
                {
                    files[index]
                        .patches
                        .last_mut()
                        .expect("current patch")
                        .push(chunk.clone());
                }
            }
            _ => {}
        }
    }
    Some(files)
}

/// One file while its edits are walked.
struct Net<'a> {
    path: &'a str,
    first: &'a str,
    last: &'a str,
    /// Every edit so far started from what the one before it left.
    whole: bool,
    /// The lines added so far that are still there, by their number now.
    ours: Vec<Range<u64>>,
    /// Counts of edits the lines can no longer be followed through.
    settled: u64,
    removed: u64,
}

impl Net<'_> {
    fn added(&self) -> u64 {
        self.settled + self.ours.iter().map(|r| r.end - r.start).sum::<u64>()
    }

    /// Counts what is known so far as it is, and follows lines from here.
    fn settle(&mut self) {
        self.settled = self.added();
        self.ours.clear();
    }

    fn apply(&mut self, edit: &EditFacts, diff: Option<&DiffFacts>) {
        let Some(diff) = diff.filter(|diff| diff.more == 0 && !diff.hunks.is_empty()) else {
            self.settle();
            self.settled += edit.added;
            self.removed += edit.removed;
            return;
        };
        let mut next = Vec::with_capacity(self.ours.len() + diff.hunks.len());
        // the first line, before and after, that no block has passed
        let (mut old, mut new) = (1, 1);
        for (cut, put) in blocks(diff) {
            carry(&self.ours, old..cut.start, new, &mut next);
            let ours: u64 = self.ours.iter().map(|r| shared(r, &cut)).sum();
            self.removed += (cut.end - cut.start).saturating_sub(ours);
            if !put.is_empty() {
                next.push(put.clone());
            }
            (old, new) = (cut.end, put.end);
        }
        carry(&self.ours, old..u64::MAX, new, &mut next);
        self.ours = next;
    }
}

fn shared(a: &Range<u64>, b: &Range<u64>) -> u64 {
    a.end.min(b.end).saturating_sub(a.start.max(b.start))
}

/// The parts of `ours` in the unchanged lines `kept`, where they are now:
/// the first of `kept` is line `at`.
fn carry(ours: &[Range<u64>], kept: Range<u64>, at: u64, out: &mut Vec<Range<u64>>) {
    for r in ours {
        let (start, end) = (r.start.max(kept.start), r.end.min(kept.end));
        if start < end {
            out.push(start - kept.start + at..end - kept.start + at);
        }
    }
}

/// Each run of changed lines: the lines it took out, by their old number,
/// and those it put in, by their new one.
fn blocks(diff: &DiffFacts) -> Vec<(Range<u64>, Range<u64>)> {
    let mut out: Vec<(Range<u64>, Range<u64>)> = Vec::new();
    for hunk in &diff.hunks {
        // an empty side is numbered by the line before it
        let mut old = hunk.old_start + u64::from(hunk.old_lines == 0);
        let mut new = hunk.new_start + u64::from(hunk.new_lines == 0);
        let mut open = false;
        for line in &hunk.lines {
            let (cut, put) = match line.as_bytes().first() {
                Some(b'-') => (1, 0),
                Some(b'+') => (0, 1),
                _ => {
                    (old, new, open) = (old + 1, new + 1, false);
                    continue;
                }
            };
            if !open {
                out.push((old..old, new..new));
                open = true;
            }
            (old, new) = (old + cut, new + put);
            if let Some(last) = out.last_mut() {
                (last.0.end, last.1.end) = (old, new);
            }
        }
    }
    out
}

/// Evidence of a successful edit, shared by the card and its review.
pub(super) fn evidence(result: Option<&ToolResult>) -> Option<(&EditFacts, &Facts)> {
    let facts = super::tools::facts(super::tools::succeeded(result)?)?;
    Some((facts.edit.as_ref()?, facts))
}

/// The files the calls of `turn` changed, in the order they were first
/// changed. A file that ended as it began is not one of them.
pub(super) fn files(turn: &Turn, cwd: &str) -> Arc<[EditedFile]> {
    let mut nets: Vec<Net> = Vec::new();
    for item in &turn.items {
        let Item::Tool(call) = item else { continue };
        let Some((edit, facts)) = evidence(call.result.as_ref()) else {
            continue;
        };
        let at = nets
            .iter()
            .position(|net| net.path == edit.path)
            .unwrap_or_else(|| {
                nets.push(Net {
                    path: &edit.path,
                    first: &edit.before_hash,
                    last: &edit.before_hash,
                    whole: true,
                    ours: Vec::new(),
                    settled: 0,
                    removed: 0,
                });
                nets.len() - 1
            });
        let net = &mut nets[at];
        if net.last != edit.before_hash {
            // someone else changed it in between: lines moved unseen
            net.whole = false;
            net.settle();
        }
        net.last = &edit.after_hash;
        net.apply(edit, facts.diff.as_ref());
    }
    nets.iter()
        .filter(|net| !(net.whole && !net.first.is_empty() && net.first == net.last))
        .map(|net| EditedFile {
            path: net.path.into(),
            shown: workspace_path(net.path, cwd)
                .trim_start_matches("./")
                .into(),
            added: net.added(),
            removed: net.removed,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::Hunk;

    fn hunk(old: (u64, u64), new: (u64, u64), lines: &[&str]) -> Hunk {
        Hunk {
            old_start: old.0,
            old_lines: old.1,
            new_start: new.0,
            new_lines: new.1,
            section: String::new(),
            lines: lines.iter().map(ToString::to_string).collect(),
        }
    }

    /// The net of edits that each start from what the last one left.
    fn net(edits: &[Vec<Hunk>]) -> (u64, u64) {
        let mut net = Net {
            path: "a",
            first: "",
            last: "",
            whole: true,
            ours: Vec::new(),
            settled: 0,
            removed: 0,
        };
        for hunks in edits {
            let diff = DiffFacts {
                path: "a".into(),
                hunks: hunks.clone(),
                more: 0,
            };
            net.apply(&EditFacts::default(), Some(&diff));
        }
        (net.added(), net.removed)
    }

    #[test]
    fn a_line_put_in_and_changed_again_counts_once() {
        let first = vec![hunk((1, 2), (1, 4), &[" a", "+b", "+c", " d"])];
        assert_eq!(net(std::slice::from_ref(&first)), (2, 0));
        let again = vec![hunk((2, 1), (2, 1), &["-b", "+B"])];
        assert_eq!(net(&[first.clone(), again]), (2, 0));
        let gone = vec![hunk((2, 2), (1, 0), &["-b", "-c"])];
        assert_eq!(net(&[first, gone]), (0, 0));
    }

    #[test]
    fn lines_are_followed_past_an_edit_above_them() {
        let below = vec![hunk((10, 0), (11, 1), &["+x"])];
        let above = vec![hunk((1, 2), (1, 5), &["-a", "+1", "+2", "+3", "+4", " b"])];
        // `x` was line 11 and is line 14 now
        let x = vec![hunk((14, 1), (13, 0), &["-x"])];
        assert_eq!(net(&[below.clone(), above.clone()]), (5, 1));
        assert_eq!(net(&[below, above, x]), (4, 1));
    }

    #[test]
    fn an_insertion_inside_added_lines_leaves_them_added() {
        let first = vec![hunk((0, 0), (1, 4), &["+a", "+b", "+c", "+d"])];
        let inside = vec![hunk((2, 0), (3, 1), &["+x"])];
        let all = vec![hunk((1, 5), (0, 0), &["-a", "-b", "-x", "-c", "-d"])];
        assert_eq!(net(&[first.clone(), inside.clone()]), (5, 0));
        assert_eq!(net(&[first, inside, all]), (0, 0));
    }
}
