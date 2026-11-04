//! Derived Git HEAD markers, computed off the UI thread and never in paint.
use std::{collections::HashMap, sync::Arc};

use ev_gui::Context;

use super::FileEditor;

const MAX_BYTES: usize = 2 << 20;
const CELL_BUDGET: usize = 2_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Kind {
    #[default]
    Unchanged,
    Added,
    Modified,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Marker {
    pub kind: Kind,
    pub deleted: bool,
}

#[derive(Default)]
pub(super) struct Changes {
    head: Option<Arc<str>>,
    generation: u64,
    requested: Option<u64>,
    revision: Option<u64>,
    markers: Vec<Marker>,
    task: Option<ev_gui::Task<()>>,
}

impl Changes {
    pub fn marker(&self, row: usize, revision: u64) -> Marker {
        if self.revision == Some(revision) {
            self.markers.get(row).copied().unwrap_or_default()
        } else {
            Marker::default()
        }
    }
}

impl FileEditor {
    #[cfg(any(test, feature = "test-support"))]
    pub fn git_head(&self) -> Option<&str> {
        self.changes.head.as_deref()
    }

    pub fn set_git_head(&mut self, head: Option<String>, cx: &mut Context<Self>) {
        let head = head.filter(|text| text.len() <= MAX_BYTES);
        if self.changes.head.as_deref() == head.as_deref() {
            self.request_changes(cx);
            return;
        }
        let generation = self.changes.generation + 1;
        self.changes = Changes {
            head: head.map(Arc::from),
            generation,
            ..Changes::default()
        };
        self.request_changes(cx);
        cx.notify();
    }

    pub(super) fn request_changes(&mut self, cx: &mut Context<Self>) {
        let revision = self.buffer.revision();
        if self.changes.head.is_none()
            || self.changes.task.is_some()
            || self.changes.requested == Some(revision)
        {
            return;
        }
        if self.text().len() > MAX_BYTES {
            self.changes.markers.clear();
            self.changes.revision = None;
            return;
        }
        let head = self.changes.head.clone().unwrap();
        let generation = self.changes.generation;
        let mut work = (revision, self.text().to_owned());
        self.changes.requested = Some(revision);
        self.changes.task = Some(cx.spawn(async move |editor, cx| {
            loop {
                let (revision, text) = work;
                let baseline = head.clone();
                let markers = cx
                    .background_executor()
                    .spawn(async move { markers(&baseline, &text) })
                    .await;
                let next = editor
                    .update(cx, |editor, cx| {
                        if editor.changes.generation != generation {
                            return None;
                        }
                        let current = editor.buffer.revision();
                        if current == revision {
                            editor.changes.markers = markers;
                            editor.changes.revision = Some(revision);
                            editor.changes.task = None;
                            cx.notify();
                            None
                        } else {
                            // one in-flight calculation, followed only by the latest draft.
                            editor.changes.requested = Some(current);
                            Some((current, editor.text().to_owned()))
                        }
                    })
                    .ok()
                    .flatten();
                match next {
                    Some(next) => work = next,
                    None => break,
                }
            }
        }));
    }
}

fn lines(text: &str) -> Vec<&str> {
    // retain terminators so changing only the final newline is a real edit.
    text.split_inclusive('\n').collect()
}

fn markers(head: &str, draft: &str) -> Vec<Marker> {
    if head.len() > MAX_BYTES || draft.len() > MAX_BYTES {
        return Vec::new();
    }
    let old = lines(head);
    let new = lines(draft);
    let mut result = vec![Marker::default(); new.len().max(1)];
    if head == draft {
        return result;
    }
    let mut budget = CELL_BUDGET;
    if diff(&old, &new, 0, &mut result, &mut budget).is_none() {
        // budget exhaustion is unavailable evidence, never a replacement hunk.
        return Vec::new();
    }
    result
}

fn hunk(removed: usize, added: usize, start: usize, result: &mut [Marker]) {
    let paired = removed.min(added);
    for (index, marker) in result.iter_mut().skip(start).take(added).enumerate() {
        marker.kind = if index < paired {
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

fn diff(
    old: &[&str],
    new: &[&str],
    offset: usize,
    result: &mut [Marker],
    budget: &mut usize,
) -> Option<()> {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let old = &old[prefix..];
    let new = &new[prefix..];
    let offset = offset + prefix;
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let old = &old[..old.len() - suffix];
    let new = &new[..new.len() - suffix];
    if old.is_empty() || new.is_empty() {
        hunk(old.len(), new.len(), offset, result);
        return Some(());
    }
    if old.len().max(new.len()) > 100_000 {
        return None;
    }
    // unique common lines anchor large files before bounded LCS fills small gaps.
    let mut positions = HashMap::new();
    for (i, line) in old.iter().enumerate() {
        positions
            .entry(*line)
            .and_modify(|p| *p = None)
            .or_insert(Some(i));
    }
    let mut counts = HashMap::new();
    for line in new {
        *counts.entry(*line).or_insert(0usize) += 1;
    }
    let candidates: Vec<_> = new
        .iter()
        .enumerate()
        .filter_map(|(j, line)| {
            if counts[line] != 1 {
                return None;
            }
            positions.get(line).copied().flatten().map(|i| (i, j))
        })
        .collect();
    let mut tails: Vec<usize> = Vec::new();
    let mut previous = vec![None; candidates.len()];
    for (index, &(i, _)) in candidates.iter().enumerate() {
        let at = tails.partition_point(|&tail| candidates[tail].0 < i);
        previous[index] = at.checked_sub(1).map(|at| tails[at]);
        if at == tails.len() {
            tails.push(index);
        } else {
            tails[at] = index;
        }
    }
    if let Some(&last) = tails.last() {
        let mut anchors = Vec::new();
        let mut cursor = Some(last);
        while let Some(index) = cursor {
            anchors.push(candidates[index]);
            cursor = previous[index];
        }
        anchors.reverse();
        let (mut a, mut b) = (0, 0);
        for (i, j) in anchors {
            // gaps contain no selected anchors; bounded LCS avoids recursive rescans.
            small_diff(&old[a..i], &new[b..j], offset + b, result, budget)?;
            a = i + 1;
            b = j + 1;
        }
        small_diff(&old[a..], &new[b..], offset + b, result, budget)?;
    } else {
        small_diff(old, new, offset, result, budget)?;
    }
    Some(())
}

fn small_diff(
    old: &[&str],
    new: &[&str],
    offset: usize,
    result: &mut [Marker],
    budget: &mut usize,
) -> Option<()> {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let old = &old[prefix..];
    let new = &new[prefix..];
    let offset = offset + prefix;
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let old = &old[..old.len() - suffix];
    let new = &new[..new.len() - suffix];
    let cells = (old.len() + 1).saturating_mul(new.len() + 1);
    if old.is_empty() || new.is_empty() {
        hunk(old.len(), new.len(), offset, result);
        return Some(());
    }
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
    let (mut i, mut j) = (0, 0);
    let (mut a, mut b) = (0, 0);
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
mod tests {
    use super::*;
    use ev_gui::AppContext as _;

    #[ev_gui::test]
    fn markers_follow_typing_undo_redo_and_save_without_resetting_head(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let editor = cx.new(|cx| {
            let mut editor = FileEditor::new("disk\n".into(), 1, cx);
            editor.set_git_head(Some("HEAD\n".into()), cx);
            editor
        });
        cx.run_until_parked();
        editor.read_with(cx, |e, _| {
            assert!(!e.dirty());
            assert_eq!(
                e.changes.marker(0, e.buffer.revision()).kind,
                Kind::Modified
            );
        });
        editor.update(cx, |e, cx| {
            e.input(Some(0..4), "HEAD", cx);
        });
        cx.run_until_parked();
        editor.read_with(cx, |e, _| {
            assert!(e.dirty());
            assert_eq!(e.changes.marker(0, e.buffer.revision()), Marker::default());
        });
        editor.update(cx, |e, cx| e.sync_command("u", cx));
        cx.run_until_parked();
        editor.read_with(cx, |e, _| {
            assert_eq!(
                e.changes.marker(0, e.buffer.revision()).kind,
                Kind::Modified
            );
        });
        editor.update(cx, |e, cx| e.sync_command("ctrl-r", cx));
        cx.run_until_parked();
        editor.update(cx, |e, cx| {
            e.saved(e.text().to_owned(), cx);
            assert!(!e.dirty());
            assert_eq!(e.changes.marker(0, e.buffer.revision()), Marker::default());
            e.input(Some(0..4), "saved change", cx);
        });
        cx.run_until_parked();
        editor.update(cx, |e, cx| {
            e.saved(e.text().to_owned(), cx);
            assert!(!e.dirty());
            assert_eq!(
                e.changes.marker(0, e.buffer.revision()).kind,
                Kind::Modified
            );
        });
    }

    #[ev_gui::test]
    fn in_flight_results_are_fenced_by_revision_and_replacement(cx: &mut ev_gui::TestAppContext) {
        let editor = cx.new(|cx| FileEditor::new("first".into(), 1, cx));
        editor.update(cx, |e, cx| {
            e.set_git_head(Some("old".into()), cx);
            e.input(Some(0..5), "latest", cx);
            assert_eq!(e.changes.marker(0, e.buffer.revision()), Marker::default());
        });
        cx.run_until_parked();
        editor.read_with(cx, |e, _| {
            assert_eq!(
                e.changes.marker(0, e.buffer.revision()).kind,
                Kind::Modified
            );
        });
        editor.update(cx, |e, cx| {
            e.set_git_head(Some("another".into()), cx);
            e.replace("new file".into(), 1, cx);
        });
        cx.run_until_parked();
        editor.read_with(cx, |e, _| {
            assert!(e.changes.head.is_none());
            assert_eq!(e.changes.marker(0, e.buffer.revision()), Marker::default());
        });
    }

    #[test]
    fn additions_replacements_and_deletions_are_distinct() {
        let result = markers("a\nb\nc\nd\n", "a\nB\nc\nextra\nmore\n");
        assert_eq!(
            result.iter().map(|m| m.kind).collect::<Vec<_>>(),
            [
                Kind::Unchanged,
                Kind::Modified,
                Kind::Unchanged,
                Kind::Modified,
                Kind::Added
            ]
        );
        assert!(!result.iter().any(|m| m.deleted));
    }

    #[test]
    fn deletion_anchors_cover_start_middle_eof_and_empty() {
        for (old, new, row) in [
            ("gone\na\n", "a\n", 0),
            ("a\ngone\nb\n", "a\nb\n", 1),
            ("a\ngone\n", "a\n", 0),
            ("gone\n", "", 0),
        ] {
            let result = markers(old, new);
            assert!(result[row].deleted, "{old:?} -> {new:?}");
            assert_eq!(result.iter().filter(|m| m.deleted).count(), 1);
        }
    }

    #[test]
    fn empty_untracked_and_final_newline() {
        assert_eq!(markers("", ""), vec![Marker::default()]);
        assert_eq!(markers("", "new\n")[0].kind, Kind::Added);
        assert_eq!(markers("same", "same\n")[0].kind, Kind::Modified);
        assert_eq!(markers("same\n", "same")[0].kind, Kind::Modified);
    }

    #[test]
    fn excess_deleted_lines_keep_red_beside_replacement() {
        let result = markers("a\nb\nc\n", "replacement\n");
        assert_eq!(
            result[0],
            Marker {
                kind: Kind::Modified,
                deleted: true
            }
        );
    }

    #[test]
    fn repeated_lines_and_unicode_keep_equal_rows_clear() {
        let result = markers("a\na\nα\na\n", "a\nβ\nα\na\n");
        assert_eq!(result[1].kind, Kind::Modified);
        assert_eq!(result[2], Marker::default());
        assert_eq!(result[3], Marker::default());
    }

    #[test]
    fn large_separated_edits_use_anchors_with_bounded_work() {
        use std::fmt::Write as _;

        let head = (0..20_000).fold(String::new(), |mut text, i| {
            writeln!(text, "line {i}").unwrap();
            text
        });
        let draft = head
            .replace("line 100\n", "changed\n")
            .replace("line 19000\n", "added\nline 19000\n");
        let result = markers(&head, &draft);
        assert_eq!(result[100].kind, Kind::Modified);
        assert_eq!(result[19000].kind, Kind::Added);
        assert_eq!(
            result.iter().filter(|m| m.kind != Kind::Unchanged).count(),
            2
        );
    }

    #[test]
    fn repeated_regions_never_get_false_replacement_markers_on_budget_exhaustion() {
        let repeated = "same\n".repeat(2000);
        let old = format!("old first\n{repeated}old last\n");
        let new = format!("new first\n{repeated}new last\n");
        assert!(
            markers(&old, &new).is_empty(),
            "unresolved diff is unavailable"
        );
    }

    #[test]
    fn large_unchanged_suffix_is_trimmed_before_line_budget() {
        let suffix = "same\n".repeat(100_000);
        let result = markers(&format!("old\n{suffix}"), &format!("new\n{suffix}"));
        assert_eq!(result[0].kind, Kind::Modified);
        assert!(result[1..].iter().all(|m| *m == Marker::default()));
    }

    #[test]
    fn pathological_input_is_unavailable_with_fixed_cell_budget() {
        let mut budget = 16;
        let mut result = vec![Marker::default(); 10_000];
        assert!(
            small_diff(
                &vec!["a"; 10_000],
                &vec!["b"; 10_000],
                0,
                &mut result,
                &mut budget,
            )
            .is_none()
        );
        assert_eq!(budget, 16);
        assert!(result.iter().all(|m| *m == Marker::default()));
        assert_eq!(markers("a", &"b".repeat(MAX_BYTES + 1)), []);
    }
}
