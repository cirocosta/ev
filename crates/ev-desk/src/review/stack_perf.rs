//! What a long review costs before layout or paint: the split format, a
//! patch built by the worker, a patch let go, and patches that arrive.

use std::sync::Arc;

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
    Case::new("desk.review_arrivals_5000.1", 0, arrivals::<1>).report_only(),
    Case::new("desk.review_arrivals_5000.50", 0, arrivals::<50>).report_only(),
    Case::new("desk.review_arrivals_5000.500", 0, arrivals::<500>).report_only(),
    Case::new("desk.review_relist_5000", 0, relist::<5000>).report_only(),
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
fn patch(file: &File) -> Arc<PreparedPatch> {
    patch_rows(file, 100)
}

fn patch_rows(file: &File, rows: usize) -> Arc<PreparedPatch> {
    wide_patch(file, rows, 0)
}

fn wide_patch(file: &File, rows: usize, wide: usize) -> Arc<PreparedPatch> {
    let name = &file.path;
    let edits = (rows - 2) / 2;
    let contexts = (rows - 2) % 2 + if rows == 100 { 6 } else { 0 };
    let edits = edits - contexts / 2;
    let mut lines = Vec::with_capacity(rows - 2);
    lines.extend((0..contexts / 2).map(|line| format!(" leading {line} {name}")));
    lines.extend((0..edits).map(|line| format!("-old {line:02} {name}")));
    lines.extend((0..edits).map(|line| format!("+new {line:02} {name}")));
    lines.extend((contexts / 2..contexts).map(|line| format!(" trailing {line} {name}")));
    for line in &mut lines {
        while line.len() < wide {
            line.push_str(" call(value, 12);");
        }
    }
    Arc::new(PreparedPatch::new(&Patch {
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
    }))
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

impl crate::app::Desk {
    /// Shows a read commit of `files` files with `rows` rows each, whose
    /// lines have at least `wide` bytes, in the window.
    pub(crate) fn stage_stack(&mut self, files: usize, rows: usize, wide: usize) {
        let files: Vec<_> = (0..files).map(|at| file(at, (rows - 2) / 2)).collect();
        let patches = files
            .iter()
            .enumerate()
            .map(|(at, file)| (at, wide_patch(file, rows, wide)))
            .collect();
        let review = super::Review::staged(&self.cx, files.into(), patches);
        let owner = ev_live::SessionKey::new("local", "");
        let body = crate::views::Body::Review(Box::new(review));
        let serial = self.push_view_in(self.panes.command(), &owner, body);
        self.show_view(serial);
    }

    /// The review on screen and its patch.
    pub(crate) fn staged_stack(&mut self) -> Option<StagedStack<'_>> {
        let review = self.views.review_mut(self.views.shown?)?;
        Some(StagedStack(review))
    }
}

pub(crate) struct StagedStack<'a>(&'a mut super::Review);

impl StagedStack<'_> {
    pub(crate) fn toggle(&mut self) {
        self.0.patch.split = !self.0.patch.split;
    }

    pub(crate) fn rows(&self) -> usize {
        self.0.diff.view.surface().len()
    }

    /// Whether the asked format is shown with every row in view prepared.
    pub(crate) fn drawn(&self) -> bool {
        self.0.drawn_split == self.0.patch.split
            && self.0.diff.view.layout().is_some_and(|layout| {
                !layout.rows_in_view.is_empty() && !layout.needs_frame && layout.placeholders == 0
            })
    }
}

impl super::Review {
    /// A commit's tab with everything it shows already read.
    fn staged(cx: &Context, files: Arc<[File]>, patches: super::StackPatches) -> Self {
        let mut review = Self::new(cx, "local".into(), "/fixture".into(), Some("head".into()));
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
        review.patch.files = Some(files);
        review.patch.patches = patches;
        review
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

/// Patches of `K` files, spread over 5,000, that one frame takes in.
fn arrivals<const K: usize>(run: &mut Run) {
    const FILES: usize = 5000;
    let cx = context();
    let files: Vec<_> = (0..FILES).map(|at| file(at, 4)).collect();
    let all = files.iter().map(|file| patch_rows(file, 10));
    let all: super::StackPatches = all.enumerate().collect();
    let late = |at: &usize| at % (FILES / K) == FILES / K / 2;
    let mut read = all.clone();
    read.retain(|at, _| !late(at));
    let changed = (K == 1).then_some(FILES / 2);
    for _ in 0..41 {
        let mut diff = Diff::new(&cx);
        diff.show_stack(&files, &read, false, true);
        assert_eq!(diff.view.surface().len(), 50_000 - 9 * K);
        run.sample(|| diff.show_stack_observed(&files, &all, false, false, changed, || {}));
        assert_eq!(diff.view.surface().len(), 50_000);
    }
}

/// A poll of the worktree that finds one more line in the middle file.
fn relist<const N: usize>(run: &mut Run) {
    let cx = context();
    let rows = 50_000 / N;
    let mut files: Vec<_> = (0..N).map(|at| file(at, (rows - 2) / 2)).collect();
    let patches = files.iter().map(|file| patch_rows(file, rows));
    let patches: super::StackPatches = patches.enumerate().collect();
    let from: Vec<_> = (0..N).map(Some).collect();
    let mut diff = Diff::new(&cx);
    diff.show_stack(&files, &patches, false, true);
    for _ in 0..41 {
        files[N / 2].added += 1;
        assert!(run.sample(|| diff.relist(&files, &from, false)));
        assert_eq!(diff.view.surface().len(), 50_000);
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
        // one of the two fits, both do not
        let budget = patches[&0].fixture_bytes() * 3 / 2;
        let peak: usize = patches.values().map(|patch| patch.fixture_bytes()).sum();
        assert!(peak > budget);
        assert!(patches.values().all(|patch| patch.fixture_bytes() < budget));
        let mut retired = Diff::new(&cx);
        retired.show_stack(&files, &patches, split, true);
        let evicted = patches.remove(&1).unwrap();
        let witness = Arc::downgrade(&evicted);
        let live_evicted = || witness.upgrade().map_or(0, |patch| patch.fixture_bytes());
        let mut active = Diff::new(&cx);
        active.show_stack(&files, &patches, split, true);
        assert!(active.patch_ready(0));
        assert!(!active.patch_ready(1));
        assert!(active.heading_id(1).is_some());
        drop(evicted);
        let retained = live_evicted();
        assert!(retained > 0);
        run.sample(|| drop(retired));
        assert_eq!(live_evicted(), 0);
        let settled = patches[&0].fixture_bytes();
        assert!(settled < budget);
        let [initial_key, retired_key, settled_key] = if split {
            [
                "split_initial_prepared_bytes",
                "split_retired_bytes",
                "split_settled_prepared_bytes",
            ]
        } else {
            [
                "unified_initial_prepared_bytes",
                "unified_retired_bytes",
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
