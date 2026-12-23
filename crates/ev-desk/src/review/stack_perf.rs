//! What a long review costs before layout or paint: the split format, a
//! patch built by the worker, a patch let go, and patches that arrive.

use std::{collections::BTreeMap, sync::Arc};

use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::text::{FixedShaper, ShapeCache, Shaper};
use ev_gauge::{Case, Run};
use ev_host::{Appearance, Waker};
use ev_protocol::{
    DiffFacts, Hunk,
    git_review::{File, FileStatus, Patch},
};
use ev_ui::{
    Context,
    surface::{Anchor, Pool},
};

use super::diff::{Diff, PreparedPatch};

mod arrival;
pub(crate) use arrival::CASES as ARRIVAL_CASES;

pub(crate) const CASES: &[Case] = &[
    Case::new("desk.review_split_50", 0, split::<50>).report_only(),
    Case::new("desk.review_split_500", 0, split::<500>).report_only(),
    Case::new("desk.review_split_5000", 0, split::<5000>).report_only(),
    Case::new("desk.review_compare_split_50k", 0, comparison).report_only(),
    Case::new("desk.review_retired_payload", 0, retired_payload).report_only(),
    Case::new("desk.review_worker_adopt", 0, worker_adopt).report_only(),
];

fn context() -> Context {
    let shaper: Arc<dyn Shaper> = Arc::new(FixedShaper);
    let atlas = Atlas::default();
    let arena = Arena::new(Arc::new(HeapBlocks::new()), 1 << 16);
    let pool = Arc::new(Pool::inline(
        Arc::clone(&shaper),
        atlas.clone(),
        arena.clone(),
    ));
    Context {
        shaper,
        shapes: Arc::new(ShapeCache::new(0)),
        atlas,
        arena,
        pool,
        scale: 1.0,
        waker: Waker::new(Arc::default(), Arc::new(|| {})),
        appearance: Appearance::Dark,
    }
}

/// Six context lines, 46 replacements, one row for the line skipped before
/// the hunk, one file header.
fn patch(file: &File) -> PreparedPatch {
    patch_rows(file, 100)
}

fn patch_rows(file: &File, rows: usize) -> PreparedPatch {
    let name = &file.path;
    let edits = (rows - 2) / 2;
    let contexts = (rows - 2) % 2 + if rows == 100 { 6 } else { 0 };
    let edits = edits - contexts / 2;
    let mut lines = Vec::with_capacity(rows - 2);
    lines.extend((0..contexts / 2).map(|line| format!(" leading {line} {name}")));
    lines.extend((0..edits).map(|line| format!("-old {line:02} {name}")));
    lines.extend((0..edits).map(|line| format!("+new {line:02} {name}")));
    lines.extend((contexts / 2..contexts).map(|line| format!(" trailing {line} {name}")));
    PreparedPatch::new(&Patch {
        diff: DiffFacts {
            path: file.path.clone(),
            hunks: vec![Hunk {
                old_start: 2,
                old_lines: (edits + contexts) as u64,
                new_start: 2,
                new_lines: (edits + contexts) as u64,
                section: String::new(),
                lines,
            }],
            more: 0,
        },
        ..Patch::default()
    })
}

fn file(index: usize, edits: usize) -> File {
    File {
        path: format!("file-{index:04}.txt"),
        status: FileStatus::Modified,
        added: edits as u64,
        removed: edits as u64,
        binary: false,
        mode: None,
        unreadable_path: false,
    }
}

/// Changing a stack of 50,000 rows to the split format.
fn split<const N: usize>(run: &mut Run) {
    let cx = context();
    let rows = 50_000 / N;
    let edits = if rows == 100 { 46 } else { (rows - 2) / 2 };
    let files: Vec<_> = (0..=N)
        .map(|i| file(i, if i == 0 { 46 } else { edits }))
        .collect();
    let patches: super::StackPatches = (1..=N).map(|i| (i, patch_rows(&files[i], rows))).collect();
    for _ in 0..41 {
        let mut diff = Diff::new(&cx);
        diff.show_stack(&files, &patches, false, false);
        let heading = diff.heading_id(N / 2).unwrap();
        let surface = diff.view.surface_mut();
        assert_eq!(surface.len(), 50_001);
        surface.set_external_offset(surface.row_content_top(heading).unwrap());
        run.sample(|| diff.show_stack(&files, &patches, true, true));
        assert_eq!(diff.view.surface().len(), 50_001 - N * edits);
    }
}

fn comparison(run: &mut Run) {
    let cx = context();
    let file = file(0, 24_999);
    let patch = patch_rows(&file, 50_000);
    for _ in 0..41 {
        let mut diff = Diff::new(&cx);
        diff.show_selected(&file, &patch, false, None);
        let surface = diff.view.surface_mut();
        assert_eq!(surface.len(), 50_000);
        surface.set_external_offset(100.0);
        let anchor = surface.anchor();
        run.sample(|| diff.show_selected(&file, &patch, true, Some(anchor)));
        assert_eq!(diff.view.surface().len(), 25_001);
    }
}

fn worker_adopt(run: &mut Run) {
    let cx = context();
    let files = [file(0, 24_999)];
    let patches = super::StackPatches::from([(0_usize, patch_rows(&files[0], 50_000))]);
    for _ in 0..41 {
        let mut diff = Diff::new(&cx);
        diff.show_stack(&files, &patches, false, true);
        let old_heading = diff.heading_id(0);
        std::thread::scope(|scope| {
            let (retire, retired) = std::sync::mpsc::sync_channel(1);
            let (publish, ready) = std::sync::mpsc::sync_channel(1);
            let (release, gate) = std::sync::mpsc::sync_channel(0);
            let (cx, files, patches) = (&cx, &files, &patches);
            scope.spawn(move || {
                gate.recv().unwrap();
                let built = Diff::build_stack(cx, files, patches, true, 900.0, 100_000);
                assert!(publish.send(built).is_ok());
                drop(retired.recv().unwrap());
            });
            assert_eq!(diff.view.surface().len(), 50_000);
            release.send(()).unwrap();
            let built = ready.recv().unwrap();
            assert_eq!(diff.heading_id(0), old_heading);
            // Scroll to the first deletion after the build, not before enqueue.
            let first_line = old_heading.unwrap() + 2;
            let surface = diff.view.surface_mut();
            let top = surface.row_content_top(first_line).unwrap();
            surface.set_external_offset(top + 2.0);
            assert_eq!(
                surface.anchor(),
                Anchor::Row {
                    id: first_line,
                    offset: -2.0
                }
            );
            let mut old = None;
            run.sample(|| old = Some(diff.adopt_stack(built)));
            assert!(retire.send(old.unwrap()).is_ok());
            let new_heading = diff.heading_id(0).unwrap();
            assert_ne!(Some(new_heading), old_heading);
            let surface = diff.view.surface();
            assert_eq!(surface.len(), 25_001);
            assert_eq!(
                surface.anchor(),
                Anchor::Row {
                    id: new_heading + 2,
                    offset: 0.0
                }
            );
        });
    }
}

fn retired_payload(run: &mut Run) {
    let cx = context();
    for split in [false, true] {
        let files = [file(0, 24_999), file(1, 24_999)];
        let mut patches = super::StackPatches::from([
            (0_usize, patch_rows(&files[0], 50_000)),
            (1_usize, patch_rows(&files[1], 50_000)),
        ]);
        let budget = 16 * 1024 * 1024;
        let peak: usize = patches.values().map(PreparedPatch::fixture_bytes).sum();
        assert!(peak > budget);
        assert!(patches.values().all(|patch| patch.fixture_bytes() < budget));
        let mut retired = Diff::new(&cx);
        retired.show_stack(&files, &patches, split, true);
        let evicted = patches.remove(&1).unwrap();
        let witnesses: BTreeMap<_, _> = evicted
            .fixture_text()
            .map(|text| {
                let bytes =
                    (text.len() + 2 * size_of::<usize>()).next_multiple_of(size_of::<usize>());
                (
                    Arc::as_ptr(text).cast::<()>(),
                    (Arc::downgrade(text), bytes),
                )
            })
            .collect();
        let live_evicted_text = || {
            witnesses
                .values()
                .filter_map(|(text, bytes)| (text.strong_count() != 0).then_some(*bytes))
                .sum::<usize>()
        };
        let mut active = Diff::new(&cx);
        active.show_stack(&files, &patches, split, true);
        assert!(active.patch_ready(0));
        assert!(!active.patch_ready(1));
        assert!(active.heading_id(1).is_some());
        drop(evicted);
        let retained = live_evicted_text();
        assert!(retained > 0);
        run.sample(|| drop(retired));
        assert_eq!(live_evicted_text(), 0);
        let settled = patches[&0].fixture_bytes();
        assert!(settled < budget);
        let [initial_key, retired_key, settled_key] = if split {
            [
                "split_initial_prepared_bytes",
                "split_retired_text_bytes",
                "split_settled_prepared_bytes",
            ]
        } else {
            [
                "unified_initial_prepared_bytes",
                "unified_retired_text_bytes",
                "unified_settled_prepared_bytes",
            ]
        };
        #[expect(
            clippy::cast_precision_loss,
            reason = "gauge notes report byte counts as f64"
        )]
        let (peak, retained, settled) = (peak as f64, retained as f64, settled as f64);
        run.note(initial_key, peak);
        run.note(retired_key, retained);
        run.note(settled_key, settled);
        patches.insert(1_usize, patch_rows(&files[1], 50_000));
        active.show_stack(&files, &patches, split, false);
        assert!(active.patch_ready(1));
    }
}
