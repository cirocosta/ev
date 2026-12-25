//! Lines changed since the Git `HEAD` commit, marked beside the line
//! numbers: added, modified, and a mark where lines were deleted.
//!
//! The application gives the editor the file's text at `HEAD`
//! ([`Changes::set_head`]); a worker diffs it against snapshots of the draft
//! and publishes one [`Marker`] per line. Until an answer arrives the markers
//! shift through each edit ([`Changes::apply`]): the line being typed on
//! reads as modified at once and new lines as added. A text or `HEAD` over
//! 2 MiB, or a diff past its work budget, shows no markers: no evidence is
//! better than a wrong hunk.
//!
//! The diff trims the common start and end, anchors on lines that occur once
//! on each side (a longest increasing subsequence), and fills the gaps with a
//! bounded longest-common-subsequence table.

use std::collections::HashMap;
use std::sync::Arc;

use ev_host::Waker;

use crate::buffer::{Change, Snapshot};
use crate::worker::Worker;

const MAX_BYTES: usize = 2 << 20;
const CELL_BUDGET: usize = 2_000_000;
const MAX_LINES: usize = 100_000;

/// What happened to a line since `HEAD`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    /// The same as at `HEAD`.
    #[default]
    Unchanged,
    /// New since `HEAD`.
    Added,
    /// Different from the line it replaced.
    Modified,
}

/// One line's mark.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Marker {
    /// What happened to the line.
    pub kind: Kind,
    /// Lines were deleted after it.
    pub deleted: bool,
}

struct Request {
    head: Arc<str>,
    text: Snapshot,
    revision: u64,
    generation: u64,
}

struct Answer {
    revision: u64,
    generation: u64,
    markers: Option<Vec<Marker>>,
}

/// The change markers of one open file.
#[derive(Default)]
pub struct Changes {
    head: Option<Arc<str>>,
    generation: u64,
    worker: Option<Worker<Request, Answer>>,
    waker: Option<Waker>,
    markers: Vec<Marker>,
    /// Whether the worker has answered for this HEAD.
    ready: bool,
    asked: Option<u64>,
}

impl Changes {
    /// Sets the waker the worker calls after an answer.
    pub fn set_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Sets the file's text at `HEAD`, or none (not in a repository, or not
    /// tracked: no markers).
    pub fn set_head(&mut self, head: Option<&str>) {
        // the editor keeps the file's final newline out of its buffer, so
        // the head's goes too, or its last line would read as modified
        let head = head
            .filter(|h| h.len() <= MAX_BYTES)
            .map(|h| {
                h.strip_suffix("\r\n")
                    .or_else(|| h.strip_suffix('\n'))
                    .unwrap_or(h)
            })
            .map(Arc::from);
        if self.head.as_deref() == head.as_deref() {
            return;
        }
        self.head = head;
        self.generation += 1;
        self.markers.clear();
        self.ready = false;
        self.asked = None;
    }

    /// Whether a `HEAD` text is set.
    pub fn has_head(&self) -> bool {
        self.head.is_some()
    }

    /// The mark of `line`.
    pub fn marker(&self, line: usize) -> Marker {
        self.markers.get(line).copied().unwrap_or_default()
    }

    /// Shifts the markers through an edit.
    pub fn apply(&mut self, ch: &Change) {
        if !self.ready {
            return;
        }
        if ch.line >= self.markers.len() {
            self.markers.resize(ch.line + 1, Marker::default());
        }
        let l1 = (ch.line + ch.removed_lines).min(self.markers.len() - 1);
        let first = self.markers[ch.line];
        let head = Marker {
            kind: if first.kind == Kind::Unchanged {
                Kind::Modified
            } else {
                first.kind
            },
            deleted: first.deleted,
        };
        // lines vanished: the last new line marks where they were
        let vanished = ch.removed_lines > ch.inserted_lines;
        let count = ch.inserted_lines + 1;
        // an exact-size iterator: `splice` moves the tail once and makes
        // no list of its own
        let new = (0..count).map(|k| {
            let mut marker = if k == 0 {
                head
            } else {
                Marker {
                    kind: Kind::Added,
                    deleted: false,
                }
            };
            marker.deleted |= vanished && k + 1 == count;
            marker
        });
        self.markers.splice(ch.line..=l1, new);
    }

    /// Asks the worker for markers of `text` at `revision`, unless it has
    /// been asked already.
    pub fn request(&mut self, text: Snapshot, revision: u64) {
        let Some(head) = &self.head else { return };
        if self.asked == Some(revision) {
            return;
        }
        if self.worker.is_none() {
            self.worker = Worker::start("ev-edit-changes", self.waker.clone(), |r: Request| {
                let markers = markers(&r.head, &r.text.to_text());
                Answer {
                    revision: r.revision,
                    generation: r.generation,
                    markers,
                }
            });
        }
        if let Some(w) = &self.worker {
            w.ask(Request {
                head: Arc::clone(head),
                text,
                revision,
                generation: self.generation,
            });
            self.asked = Some(revision);
        }
    }

    /// Takes the worker's answer, once. The caller applies the edits since
    /// the answer's revision; this returns that revision.
    pub fn poll(&mut self) -> Option<u64> {
        let answer = self.worker.as_ref()?.take()?;
        if answer.generation != self.generation {
            return None;
        }
        self.markers = answer.markers.unwrap_or_default();
        self.ready = true;
        Some(answer.revision)
    }

    /// Whether the worker's answer waits to be taken.
    pub fn has_answer(&self) -> bool {
        self.worker.as_ref().is_some_and(Worker::has_answer)
    }

    /// Whether the worker has answered for the current HEAD.
    pub fn ready(&self) -> bool {
        self.ready
    }
}

/// A line without its terminator, and whether that is a CRLF: changing
/// only the line ends is a change.
type Line<'a> = (&'a str, bool);

/// The lines of `text`, which comes without its final newline, as the
/// editor holds a file. The last line has no terminator to compare: it
/// counts as one that ends in a CRLF when `crlf`, so a line added after it
/// leaves it as it was. A `\r` at its end is text, with no `\n` after it.
fn lines(text: &str, crlf: bool) -> Vec<Line<'_>> {
    if text.is_empty() {
        return Vec::new();
    }
    let (ended, last) = match text.rsplit_once('\n') {
        Some((ended, last)) => (Some(ended), last),
        None => (None, text),
    };
    ended
        .into_iter()
        .flat_map(|ended| ended.split('\n'))
        .map(|line| line.strip_suffix('\r').map_or((line, false), |l| (l, true)))
        .chain([(last, crlf)])
        .collect()
}

/// Whether the last terminator of `text` is a CRLF, if it has one.
fn crlf(text: &str) -> Option<bool> {
    let at = text.rfind('\n')?;
    Some(text[..at].ends_with('\r'))
}

/// One marker per line of `draft`, or `None` when the diff is too big to
/// trust. Both texts come without their final newline.
pub fn markers(head: &str, draft: &str) -> Option<Vec<Marker>> {
    if head.len() > MAX_BYTES || draft.len() > MAX_BYTES {
        return None;
    }
    if head == draft {
        return Some(vec![Marker::default(); draft.split('\n').count()]);
    }
    let (of_head, of_draft) = (crlf(head), crlf(draft));
    let old = lines(head, of_head.or(of_draft).unwrap_or(false));
    let new = lines(draft, of_draft.or(of_head).unwrap_or(false));
    let mut result = vec![Marker::default(); new.len().max(1)];
    let mut budget = CELL_BUDGET;
    diff(&old, &new, 0, &mut result, &mut budget)?;
    Some(result)
}

/// Marks a hunk that replaced `removed` lines with `added` lines at `start`.
fn hunk(removed: usize, added: usize, start: usize, result: &mut [Marker]) {
    let paired = removed.min(added);
    for (i, m) in result.iter_mut().skip(start).take(added).enumerate() {
        m.kind = if i < paired {
            Kind::Modified
        } else {
            Kind::Added
        };
    }
    if removed > added {
        let row = (start + added).min(result.len() - 1);
        result[row].deleted = true;
    }
}

type Trimmed<'a, 'b> = (&'b [Line<'a>], &'b [Line<'a>], usize);

fn trim<'a, 'b>(
    old: &'b [Line<'a>],
    new: &'b [Line<'a>],
    offset: usize,
    at_eof: bool,
) -> Trimmed<'a, 'b> {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let (old, new) = (&old[prefix..], &new[prefix..]);
    // only the two last buffer lines have no actual terminator. keep the
    // inferred style for matches against terminated lines (append or delete).
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .enumerate()
        .take_while(|(i, (a, b))| a == b || (at_eof && *i == 0 && a.0 == b.0))
        .count();
    (
        &old[..old.len() - suffix],
        &new[..new.len() - suffix],
        offset + prefix,
    )
}

fn diff(
    old: &[Line],
    new: &[Line],
    offset: usize,
    result: &mut [Marker],
    budget: &mut usize,
) -> Option<()> {
    let (old, new, offset) = trim(old, new, offset, true);
    if old.is_empty() || new.is_empty() {
        hunk(old.len(), new.len(), offset, result);
        return Some(());
    }
    if old.len().max(new.len()) > MAX_LINES {
        return None;
    }
    // lines that occur once on each side anchor the diff
    let mut positions: HashMap<Line, Option<usize>> = HashMap::new();
    for (i, line) in old.iter().enumerate() {
        positions
            .entry(*line)
            .and_modify(|p| *p = None)
            .or_insert(Some(i));
    }
    let mut counts: HashMap<Line, usize> = HashMap::new();
    for line in new {
        *counts.entry(*line).or_insert(0) += 1;
    }
    let candidates: Vec<(usize, usize)> = new
        .iter()
        .enumerate()
        .filter_map(|(j, line)| {
            if counts[line] != 1 {
                return None;
            }
            positions.get(line).copied().flatten().map(|i| (i, j))
        })
        .collect();
    // the longest run of anchors that keeps both sides in order
    let mut tails: Vec<usize> = Vec::new();
    let mut previous = vec![None; candidates.len()];
    for (index, &(i, _)) in candidates.iter().enumerate() {
        let at = tails.partition_point(|&t| candidates[t].0 < i);
        previous[index] = at.checked_sub(1).map(|a| tails[a]);
        if at == tails.len() {
            tails.push(index);
        } else {
            tails[at] = index;
        }
    }
    let Some(&last) = tails.last() else {
        return small_diff(old, new, offset, result, budget);
    };
    let mut anchors = Vec::new();
    let mut cursor = Some(last);
    while let Some(index) = cursor {
        anchors.push(candidates[index]);
        cursor = previous[index];
    }
    anchors.reverse();
    let (mut a, mut b) = (0, 0);
    for (i, j) in anchors {
        small_diff(&old[a..i], &new[b..j], offset + b, result, budget)?;
        a = i + 1;
        b = j + 1;
    }
    small_diff(&old[a..], &new[b..], offset + b, result, budget)
}

/// A longest-common-subsequence diff of two short runs of lines.
fn small_diff(
    old: &[Line],
    new: &[Line],
    offset: usize,
    result: &mut [Marker],
    budget: &mut usize,
) -> Option<()> {
    let (old, new, offset) = trim(old, new, offset, false);
    if old.is_empty() || new.is_empty() {
        hunk(old.len(), new.len(), offset, result);
        return Some(());
    }
    let cells = (old.len() + 1).saturating_mul(new.len() + 1);
    if cells > *budget {
        return None;
    }
    *budget -= cells;
    let width = new.len() + 1;
    let mut lcs = vec![0u32; cells];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            lcs[i * width + j] = if old[i] == new[j] {
                1 + lcs[(i + 1) * width + j + 1]
            } else {
                lcs[(i + 1) * width + j].max(lcs[i * width + j + 1])
            };
        }
    }
    let (mut i, mut j, mut a, mut b) = (0, 0, 0, 0);
    while i < old.len() && j < new.len() {
        if old[i] == new[j] {
            hunk(i - a, j - b, offset + b, result);
            i += 1;
            j += 1;
            a = i;
            b = j;
        } else if lcs[(i + 1) * width + j] >= lcs[i * width + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    hunk(old.len() - a, new.len() - b, offset + b, result);
    Some(())
}

#[cfg(test)]
#[allow(clippy::assert_is_empty, clippy::format_collect)]
mod tests {
    use super::*;
    use crate::buffer::Buffer;

    fn kinds(head: &str, draft: &str) -> Vec<(Kind, bool)> {
        markers(head, draft)
            .unwrap()
            .iter()
            .map(|m| (m.kind, m.deleted))
            .collect()
    }

    #[test]
    fn added_modified_and_deleted_lines() {
        use Kind::{Added, Modified, Unchanged};
        assert_eq!(
            kinds("a\nb\nc", "a\nB\nc\nd"),
            vec![
                (Unchanged, false),
                (Modified, false),
                (Unchanged, false),
                (Added, false)
            ]
        );
        assert_eq!(
            kinds("a\nb\nc", "a\nc"),
            vec![(Unchanged, false), (Unchanged, true)]
        );
        assert_eq!(kinds("a", "a"), vec![(Unchanged, false)]);
        assert_eq!(kinds("", "a\nb"), vec![(Added, false), (Added, false)]);
        assert_eq!(kinds("a\nb", ""), vec![(Unchanged, true)]);
    }

    #[test]
    fn a_change_at_the_end_leaves_the_line_before_it() {
        use Kind::{Added, Modified, Unchanged};
        let (same, added) = ((Unchanged, false), (Added, false));
        for eol in ["\n", "\r\n"] {
            let kinds = |head: &str, draft: &str| {
                kinds(&head.replace('\n', eol), &draft.replace('\n', eol))
            };
            assert_eq!(kinds("a\nb", "a\nb\nc"), [same, same, added]);
            assert_eq!(kinds("a", "a\nb\nc"), [same, added, added]);
            // an empty line is a line
            assert_eq!(kinds("a\nb", "a\nb\n"), [same, same, added]);
            // the mark of a deleted last line is on the line above it
            assert_eq!(kinds("a\nb\nc", "a\nb"), [same, (Unchanged, true)]);
            assert_eq!(kinds("a\nb", "a"), [(Unchanged, true)]);
        }
        // a carriage return that no line feed follows is text
        assert_eq!(kinds("a\nb", "a\nb\r"), [same, (Modified, false)]);
        assert_eq!(kinds("a\r\nb\r", "a\r\nb"), [same, (Modified, false)]);
        assert_eq!(kinds("a\r", "a"), [(Modified, false)]);
        // other line ends are a change, but the last buffer line has none
        assert_eq!(kinds("a\nb", "a\r\nb"), [(Modified, false), same]);
        assert_eq!(
            kinds("a\nb\nc", "a\r\nb\nc"),
            [(Modified, false), same, same]
        );
    }

    #[test]
    fn scattered_edits_in_a_big_file_are_found_with_anchors() {
        let head: String = (0..5000).map(|i| format!("line {i}\n")).collect();
        let mut draft = head.clone();
        draft = draft
            .replace("line 100\n", "changed\n")
            .replace("line 4000\n", "");
        let m = markers(&head, &draft).unwrap();
        assert_eq!(m[100].kind, Kind::Modified);
        // the mark sits on the line that took the deleted line's place
        assert!(m[4000].deleted);
        assert_eq!(m[2000].kind, Kind::Unchanged);
    }

    #[test]
    fn markers_shift_through_edits_until_the_answer_arrives() {
        let mut c = Changes::default();
        c.set_head(Some("a\nb\nc\n"));
        c.markers = vec![Marker::default(); 4];
        c.ready = true;
        let mut b = Buffer::new("a\nb\nc\n");
        let r = b.revision();
        b.replace(2..2, "x");
        for ch in b.changes_since(r).unwrap() {
            c.apply(ch);
        }
        assert_eq!(c.marker(1).kind, Kind::Modified);
        let r = b.revision();
        b.replace(0..0, "new\n");
        for ch in b.changes_since(r).unwrap() {
            c.apply(ch);
        }
        assert_eq!(c.marker(0).kind, Kind::Modified);
        assert_eq!(c.marker(1).kind, Kind::Added);
        assert_eq!(c.marker(2).kind, Kind::Modified);
    }

    #[test]
    fn the_head_loses_only_its_final_newline_as_a_document_does() {
        for text in ["a\n", "a\r\n", "a\r", "a\n\r", "a", "a\r\r\n"] {
            let mut c = Changes::default();
            c.set_head(Some(text));
            let body = crate::doc::Document::new(text).buffer().contents();
            assert_eq!(c.head.as_deref(), Some(&*body), "{text:?}");
        }
    }

    #[test]
    fn the_worker_marks_edits_without_counting_the_heads_final_newline() {
        let mut c = Changes::default();
        c.set_head(Some("a\nb\n"));
        // the editor's buffer holds the file without its final newline
        let b = Buffer::new("A\nb");
        c.request(b.snapshot(), b.revision());
        let t = std::time::Instant::now();
        while c.poll().is_none() {
            assert!(t.elapsed() < std::time::Duration::from_secs(5));
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(c.markers.len(), 2);
        assert_eq!(c.marker(0).kind, Kind::Modified);
        assert_eq!(c.marker(1).kind, Kind::Unchanged);
    }
}
