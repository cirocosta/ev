//! A stack that changed step by step against one made afresh, and the
//! split format against one that pairs the unified rows in order.

use super::relist_tests::diff;
use super::*;
use ev_protocol::git_review::ModeChange;
use ev_protocol::{DiffFacts, Hunk};

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        usize::try_from(self.0 >> 33).unwrap() % n
    }
}

/// Runs of removed, added and unchanged lines in any order, with blank and
/// wide-character lines, lines with no sign, and hunks with nothing in them.
fn patch(rng: &mut Rng) -> Arc<PreparedPatch> {
    if rng.below(8) == 0 {
        return Arc::new(PreparedPatch::unavailable("refused"));
    }
    let hunks = (0..rng.below(4))
        .map(|at| Hunk {
            old_start: at as u64 * 100 + 1,
            old_lines: 0,
            new_start: at as u64 * 100 + 1 + rng.below(3) as u64,
            new_lines: rng.below(3) as u64,
            section: ["", "fn é()"][rng.below(2)].into(),
            lines: (0..rng.below(12))
                .map(|_| {
                    let sign = ["-", "+", "+", "-", " ", "\\", ""][rng.below(7)];
                    let text = ["", "let é = 1;", "let é = 22;", "\tx"][rng.below(4)];
                    format!("{sign}{text}")
                })
                .collect(),
        })
        .collect();
    Arc::new(PreparedPatch::new(&Patch {
        diff: DiffFacts {
            path: "a.rs".into(),
            hunks,
            more: rng.below(2) as u64,
        },
        unreadable_text: rng.below(8) == 0,
        no_newline_after: rng.below(4) == 0,
        ..Patch::default()
    }))
}

fn file(rng: &mut Rng, name: usize) -> File {
    File {
        path: format!("{name}.rs"),
        status: [
            FileStatus::Modified,
            FileStatus::Added,
            FileStatus::Conflicted,
        ][rng.below(8).saturating_sub(5)],
        added: 1,
        removed: 0,
        binary: rng.below(6) == 0,
        unreadable_path: rng.below(9) == 0,
        mode: (rng.below(5) == 0).then(|| ModeChange {
            before: "100644".into(),
            after: "100755".into(),
        }),
    }
}

/// The rows as they read, with the file each one is in.
fn read(diff: &Diff) -> Vec<String> {
    let rows = &diff.rows;
    let mut ids = std::collections::HashSet::new();
    (0..rows.len())
        .map(|at| {
            let row = rows.get(at).unwrap();
            assert!(ids.insert(row.id), "row {at} has the id of another one");
            assert_eq!(diff.view.surface().row_index(row.id), Some(at));
            format!("{:?} {:?}", rows.file_at(at), row.content())
        })
        .collect()
}

#[test]
fn a_stack_changed_in_steps_is_one_made_afresh() {
    for seed in 0..60 {
        let rng = &mut Rng(seed);
        let mut names = 0;
        let mut name = || {
            names += 1;
            names
        };
        let mut files: Vec<File> = (0..rng.below(7)).map(|_| file(rng, name())).collect();
        let mut patches = super::super::StackPatches::new();
        let mut split = false;
        let mut moved = diff();
        moved.show_stack_observed(&files, &patches, split, true, None, || {});
        for step in 0..40 {
            let index = rng.below(files.len().max(1));
            match rng.below(5) {
                0 => {
                    split = !split;
                    moved.show_stack_observed(&files, &patches, split, true, None, || {});
                }
                1 if index < files.len() => {
                    let patch = patch(rng);
                    if moved.patch_ready(index) {
                        moved.update_stack_patch(index, &files[index], &patch, split);
                        patches.insert(index, patch);
                    } else {
                        patches.insert(index, patch);
                        let changed = Some(index);
                        moved.show_stack_observed(&files, &patches, split, false, changed, || {});
                    }
                }
                2 => {
                    for index in 0..files.len() {
                        if !moved.patch_ready(index) && rng.below(2) == 0 {
                            patches.insert(index, patch(rng));
                        }
                    }
                    moved.show_stack_observed(&files, &patches, split, false, None, || {});
                }
                3 => {
                    let mut from = Vec::new();
                    let mut next = Vec::new();
                    let mut kept = super::super::StackPatches::new();
                    for (was, file_was) in files.iter().enumerate() {
                        if rng.below(4) == 0 {
                            from.push(None);
                            next.push(file(rng, name()));
                        }
                        if rng.below(4) != 0 {
                            if let Some(patch) = patches.get(&was) {
                                kept.insert(next.len(), Arc::clone(patch));
                            }
                            from.push(Some(was));
                            next.push(File {
                                added: file_was.added + rng.below(2) as u64,
                                ..file_was.clone()
                            });
                        }
                    }
                    assert!(moved.relist(&next, &from, split));
                    (files, patches) = (next, kept);
                }
                _ => moved.show_stack_observed(&files, &patches, split, false, None, || {}),
            }
            let mut fresh = diff();
            fresh.show_stack_observed(&files, &patches, split, true, None, || {});
            assert_eq!(read(&moved), read(&fresh), "seed {seed} step {step}");
            assert_eq!(moved.rows.starts, fresh.rows.starts);
            let (a, b) = (moved.view.surface(), fresh.view.surface());
            assert_eq!(a.len(), b.len());
            assert!((a.content_extent() - b.content_extent()).abs() < 0.01);
            for index in 0..files.len() {
                assert_eq!(moved.patch_ready(index), fresh.patch_ready(index));
            }
        }
    }
}

/// The changes name the rows that went and the ones that came, each in
/// its own list, and every other row is the same one in both.
#[test]
fn the_changes_of_arrivals_turn_the_old_rows_into_the_new() {
    let ids = |rows: &Rows| -> Vec<u64> {
        let ids = (0..rows.len()).map(|at| rows.get(at).unwrap().id);
        ids.collect()
    };
    for seed in 0..300 {
        let rng = &mut Rng(seed);
        let files: Vec<File> = (0..=rng.below(9)).map(|at| file(rng, at)).collect();
        let mut stack = diff();
        let mut patches = super::super::StackPatches::new();
        for round in 0..3 {
            let mut arrived = Vec::new();
            for (at, file) in files.iter().enumerate() {
                if rng.below(2) == 0 {
                    let rows = stack.rows.files.get(at).cloned();
                    let patch = patch(rng);
                    if let Some(rows) = rows {
                        arrived.push((at, stack.with_patch(rows, file, &patch, round == 1)));
                    }
                    patches.insert(at, patch);
                }
            }
            if round == 0 {
                stack.show_stack_observed(&files, &patches, false, true, None, || {});
                continue;
            }
            let old = ids(&stack.rows);
            let changes = stack.rows.replace(arrived);
            let new = ids(&stack.rows);
            let mut rebuilt = Vec::new();
            let mut read = 0;
            for change in &changes {
                rebuilt.extend_from_slice(&old[read..change.old.start]);
                assert_eq!(rebuilt.len(), change.new.start, "seed {seed}");
                rebuilt.extend_from_slice(&new[change.new.clone()]);
                read = change.old.end;
            }
            rebuilt.extend_from_slice(&old[read..]);
            assert_eq!(rebuilt, new, "seed {seed} round {round}");
        }
    }
}

/// Labels are not lines of the patch: a size without them is too small,
/// and the text doubles for the last few.
#[test]
fn a_patch_keeps_no_more_than_it_reads() {
    let line = format!("+{}", "x".repeat(4096));
    let hunks = (1..20_u64).map(|at| Hunk {
        old_start: at * 100,
        old_lines: 0,
        new_start: at * 100,
        new_lines: 1,
        section: "fn main()".into(),
        lines: vec![line.clone()],
    });
    let patch = PreparedPatch::new(&Patch {
        diff: DiffFacts {
            path: "a.rs".into(),
            hunks: hunks.collect(),
            more: 1,
        },
        ..Patch::default()
    });
    let rows = &patch.unified;
    assert!(rows.text.capacity() < rows.text.len() + 1024);
    assert!(rows.rows.capacity() < rows.rows.len() + 8);
}

#[test]
fn the_split_format_pairs_the_unified_rows_in_order() {
    fn flush<'a>(out: &mut Vec<Content<'a>>, sides: &mut [Vec<Line<'a>>; 2]) {
        let [old, new] = sides.each_mut().map(std::mem::take);
        let count = old.len().max(new.len());
        let (mut old, mut new) = (old.into_iter(), new.into_iter());
        out.extend((0..count).map(|_| Content::Split(old.next(), new.next())));
    }
    for seed in 0..500 {
        let patch = patch(&mut Rng(seed));
        let mut expected = Vec::new();
        let mut sides = [Vec::new(), Vec::new()];
        for at in 0..patch.len(false) {
            match patch.content(at, false) {
                Content::Unified(Some(_), None, line) => sides[0].push(line),
                Content::Unified(None, Some(_), line) => sides[1].push(line),
                Content::Unified(_, Some(number), line) => {
                    flush(&mut expected, &mut sides);
                    let after = Line {
                        number,
                        ..line.clone()
                    };
                    expected.push(Content::Split(Some(line), Some(after)));
                }
                other => {
                    flush(&mut expected, &mut sides);
                    expected.push(other);
                }
            }
        }
        flush(&mut expected, &mut sides);
        let split: Vec<_> = (0..patch.len(true))
            .map(|at| patch.content(at, true))
            .collect();
        assert_eq!(split, expected, "seed {seed}");
    }
}

#[test]
fn only_length_neutral_replacements_share_the_file_offsets() {
    let mut stack = diff();
    let title = Arc::new(FileTitle::new(&file(&mut Rng(1), 0), 0));
    let mut rows = |count| {
        stack.file_rows(
            Arc::clone(&title),
            vec![Arc::from("note"); count],
            None,
            false,
        )
    };
    let mut list = Rows::new(vec![rows(1), rows(2), rows(1)]);
    let before = list.clone();
    let changes = list.replace(vec![(0, rows(1)), (2, rows(1))]);
    assert!(Arc::ptr_eq(&before.starts, &list.starts));
    let ranges = |changes: Vec<Change>| {
        changes
            .into_iter()
            .map(|c| (c.old, c.new))
            .collect::<Vec<_>>()
    };
    assert_eq!(ranges(changes), [(1..2, 1..2), (6..7, 6..7)]);
    let changes = list.replace(vec![(0, rows(2)), (2, rows(0))]);
    assert_eq!(ranges(changes), [(1..2, 1..3), (6..7, 7..7)]);
    assert_eq!(&*list.starts, &[0, 3, 6, 7]);
    assert_eq!(&*before.starts, &[0, 2, 5, 7]);
}

#[test]
fn a_rowless_patch_needs_no_buffers_but_notices_still_show() {
    use ev_gauge::alloc::{installed, thread_counts};
    assert!(installed());
    let mut patch = Patch::default();
    let before = thread_counts();
    let prepared = PreparedPatch::new(&patch);
    assert_eq!(thread_counts(), before);
    assert_eq!(prepared.len(false), 0);
    patch.no_newline_after = true;
    assert_eq!(PreparedPatch::new(&patch).len(false), 1);
    patch.diff.more = 9;
    assert_eq!(PreparedPatch::new(&patch).len(false), 2);
    patch.no_newline_after = false;
    assert_eq!(PreparedPatch::new(&patch).len(false), 1);
}

#[test]
fn switching_small_pull_files_reuses_the_surface() {
    use ev_gauge::alloc::{installed, thread_counts};
    assert!(installed());
    let mut stack = diff();
    let mut rng = Rng(1);
    let files = [0, 1].map(|i| {
        let mut rows = PatchRows::new("a.rs");
        rows.line(None, Some(1), b'+', "added", 0..0);
        (
            file(&mut rng, i),
            PullPatch {
                rows: Arc::new(PreparedPatch::of(rows)),
                clipped: false,
            },
        )
    });
    for (file, patch) in files.iter().cycle().take(4) {
        stack.show_pull_patch(file, Some(patch));
    }
    for (file, patch) in &files {
        let before = thread_counts();
        stack.show_pull_patch(file, Some(patch));
        let bytes = thread_counts().1 - before.1;
        assert_eq!(stack.rows.len(), 2);
        // a fresh surface alone would reserve 16 KiB for retirement.
        assert!(bytes < 4096, "{bytes} bytes");
    }
}
