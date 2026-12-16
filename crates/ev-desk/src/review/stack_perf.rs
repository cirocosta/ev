//! One prepared patch entering a loaded Pinned or Walk stack. The sample
//! includes the shared Diff and Surface adoption, before layout or paint.

use std::{collections::BTreeMap, sync::Arc};

use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::text::{FixedShaper, ShapeCache, Shaper};
use ev_gauge::{Case, Run};
use ev_host::{Appearance, Time, Waker};
use ev_protocol::{
    DiffFacts, Hunk,
    git_review::{File, FileStatus, Patch},
};
use ev_ui::{
    Context,
    surface::{Anchor, Pool},
};

use super::diff::{Diff, PreparedPatch};
use super::{Received, Review};

mod arrival;
pub(crate) use arrival::CASES as ARRIVAL_CASES;

pub(crate) const CASES: &[Case] = &[
    Case::new("desk.review_stack_end_1k", 0, adopt::<10, false>).report_only(),
    Case::new("desk.review_stack_above_1k", 0, adopt::<10, true>).report_only(),
    Case::new("desk.review_stack_end_10k", 0, adopt::<100, false>).report_only(),
    Case::new("desk.review_stack_above_10k", 0, adopt::<100, true>).report_only(),
    Case::new("desk.review_stack_end_50k", 0, adopt::<500, false>).report_only(),
    Case::new("desk.review_stack_above_50k", 0, adopt::<500, true>).report_only(),
    Case::new("desk.review_files_50", 0, sweep::<50, false>).report_only(),
    Case::new("desk.review_files_500", 0, sweep::<500, false>).report_only(),
    Case::new("desk.review_files_5000", 0, sweep::<5000, false>).report_only(),
    Case::new("desk.review_split_50", 0, sweep::<50, true>).report_only(),
    Case::new("desk.review_split_500", 0, sweep::<500, true>).report_only(),
    Case::new("desk.review_split_5000", 0, sweep::<5000, true>).report_only(),
    Case::new("desk.review_compare_split_50k", 0, comparison).report_only(),
    Case::new("desk.review_retired_payload", 0, retired_payload).report_only(),
    Case::new("desk.review_worker_adopt", 0, worker_adopt).report_only(),
];

// Six context lines, 46 replacements, one hunk header, one file header.
const ROWS_PER_FILE: u16 = 100;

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
                old_start: 1,
                old_lines: (edits + contexts) as u64,
                new_start: 1,
                new_lines: (edits + contexts) as u64,
                section: String::new(),
                lines,
            }],
            more: 0,
        },
        ..Patch::default()
    })
}

fn adopt<const LOADED: u16, const ABOVE: bool>(run: &mut Run) {
    let cx = context();
    let loaded = usize::from(LOADED);
    let held = if ABOVE { 0 } else { loaded };
    let files: Vec<_> = (0..=loaded)
        .map(|index| File {
            path: if index == held {
                "held.txt".to_owned()
            } else {
                format!("file-{index:04}.txt")
            },
            status: FileStatus::Modified,
            added: 46,
            removed: 46,
            binary: false,
            mode: None,
            unreadable_path: false,
        })
        .collect();
    let mut patches: super::StackPatches = files
        .iter()
        .enumerate()
        .filter(|&(index, _)| index != held)
        .map(|(index, file)| (index, patch(file)))
        .collect();
    let mut arriving = patch(&files[held]);

    // the held file's heading already exists before the patch arrives
    let expected_rows = loaded * usize::from(ROWS_PER_FILE) + 1;
    let added_rows = usize::from(ROWS_PER_FILE - 1);
    for _ in 0..41 {
        let mut diff = Diff::new(&cx);
        diff.show_stack(&files, &patches, false, false);
        assert!(!diff.patch_ready(held));
        let id = diff.heading_id(loaded / 2).expect("middle heading");
        let surface = diff.view.surface_mut();
        assert_eq!(surface.len(), expected_rows);
        let top = surface.row_content_top(id).expect("anchor top");
        surface.set_external_offset(top);
        let anchor = Anchor::Row { id, offset: 0.0 };
        assert_eq!(surface.anchor(), anchor);

        patches.insert(held, arriving);
        run.sample(|| diff.show_stack(&files, &patches, false, false));
        arriving = patches.remove(&held).expect("arriving patch");

        assert!(diff.patch_ready(held));
        let surface = diff.view.surface();
        assert_eq!(surface.len(), expected_rows + added_rows);
        assert_eq!(surface.anchor(), anchor);
        let after = surface.row_content_top(id).expect("surviving anchor top");
        if ABOVE {
            assert!(after > top);
        } else {
            assert!((after - top).abs() < 1e-6);
        }
    }
    run.note(
        "resident_rows",
        f64::from(LOADED) * f64::from(ROWS_PER_FILE) + 1.0,
    );
    run.note("adopted_rows", f64::from(ROWS_PER_FILE - 1));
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

fn sweep<const N: usize, const FORMAT: bool>(run: &mut Run) {
    let cx = context();
    let rows = 50_000 / N;
    let edits = if rows == 100 { 46 } else { (rows - 2) / 2 };
    let files: Vec<_> = (0..=N)
        .map(|i| file(i, if i == 0 { 46 } else { edits }))
        .collect();
    let patches: super::StackPatches = (1..=N).map(|i| (i, patch_rows(&files[i], rows))).collect();
    let bytes: usize = patches.values().map(PreparedPatch::fixture_bytes).sum();
    #[expect(
        clippy::cast_precision_loss,
        reason = "gauge notes report byte counts as f64"
    )]
    let reported_bytes = bytes as f64;
    run.note("prepared_bytes_excluding_map", reported_bytes);
    for _ in 0..41 {
        let mut review = Review::new(&cx, "local".into(), "/fixture".into(), Some("head".into()));
        review.pinned = Some(super::body::PreparedCommit::new(
            ev_protocol::git_review::Commit {
                id: "head".into(),
                parents: Vec::new(),
                author: String::new(),
                date: String::new(),
                subject: String::new(),
                message: String::new(),
            },
        ));
        review.sync_patch();
        review.patch.files = Some(files.clone().into());
        review.patch.patches = patches.clone();
        review.adopt_stack(false, false, || {});
        let heading = review.diff.heading_id(N / 2).unwrap();
        let surface = review.diff.view.surface_mut();
        assert_eq!(surface.len(), 50_001);
        surface.set_external_offset(surface.row_content_top(heading).unwrap());
        let anchor = surface.anchor();
        if FORMAT {
            run.sample(|| {
                review.adopt_stack(true, true, || {});
            });
            assert_eq!(review.diff.view.surface().len(), 50_001 - N * edits);
        } else {
            let arriving = patch(&files[0]);
            review.pending = Some((1, review.patch_request().unwrap()));
            run.sample(|| {
                assert!(review.answer(Time::default(), 1, Ok(Received::Patch(arriving))));
                review.adopt_stack(false, false, || {});
            });
            assert!(review.diff.patch_ready(0));
            assert_eq!(review.diff.view.surface().len(), 50_100);
            assert_eq!(review.diff.view.surface().anchor(), anchor);
        }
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
