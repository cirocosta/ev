//! The row shown above a row, from the surface: fetching the rows in view
//! costs the same after a nested block of 100 rows as after one of
//! 100,000, open or folded, and a fold that toggles prepares the row after
//! it again in the same frame.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ev_desk::feed::{Before, FeedList, FeedRow, Folds};
use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::geom::{Rect, Scale, Size};
use ev_draw::text::FixedShaper;
use ev_live::row::model::{OutputChunk, OutputKind, Role, ToolLine, ToolState};
use ev_live::{Fold, Row as LiveRow, RowBody, RowId, Tree};
use ev_ui::surface::{Anchor, Change, Pool, Prepare, PrepareCx, Prepared, RowList, Surface};

const VIEW: Rect = Rect::new(0.0, 0.0, 400.0, 300.0);
const BIG: Duration = Duration::from_secs(10);
/// The id of the call that holds the nested block.
const CALL: u64 = 2;

/// What every row is prepared as, and the `Before` each row was last
/// prepared with.
struct Stub {
    seen: Mutex<HashMap<u64, Before>>,
}

impl Prepare for Stub {
    type Row = FeedRow;

    fn estimate(&self, _: &FeedRow, _: f32) -> f32 {
        100.0
    }

    fn prepare(&self, row: &FeedRow, cx: &mut PrepareCx<'_>) -> Prepared {
        self.seen.lock().unwrap().insert(row.row_id(), row.before());
        let chunk = cx.builder.finish(Size::new(cx.width, 100.0), cx.arena);
        Prepared {
            height: 100.0,
            chunk,
        }
    }
}

fn answer(id: u64, text: &str) -> LiveRow {
    let parsed = ev_live::row::internals::parse(text, Role::Answer);
    let block = parsed.blocks.into_iter().next().expect("a block");
    LiveRow {
        id: RowId(id),
        rev: 1,
        depth: 1,
        fold: Fold::None,
        body: Arc::new(RowBody::Text(block)),
    }
}

fn call(id: u64, fold: Fold) -> LiveRow {
    let tool = ToolLine {
        name: "shell".into(),
        verb: "Ran".into(),
        hint: "ls".into(),
        path_hint_line: None,
        file_target: None,
        agent_targets: None,
        state: ToolState::Done,
        reason: None,
        duration_ms: None,
        output_lines: None,
        added: 0,
        removed: 0,
        tests: None,
        process: None,
        process_has_reports: false,
        output_warning: false,
        recorded_edit: None,
    };
    LiveRow {
        id: RowId(id),
        rev: 1,
        depth: 1,
        fold,
        body: Arc::new(RowBody::Tool(tool)),
    }
}

fn output(id: u64) -> LiveRow {
    let chunk = OutputChunk {
        kind: OutputKind::Result,
        source: "line".into(),
        range: 0..4,
        first_line: 1,
        lines: 1,
        preview: false,
        more: false,
        remaining: 0,
    };
    LiveRow {
        id: RowId(id),
        rev: 1,
        depth: 2,
        fold: Fold::None,
        body: Arc::new(RowBody::Output(chunk)),
    }
}

/// An answer, a call with `nested` result rows under it, and 40 answers.
/// Returns the list and the id of the first answer after the block.
fn transcript(nested: u64, fold: Fold) -> (FeedList, u64) {
    let mut rows = vec![answer(1, "before"), call(CALL, fold)];
    rows.extend((0..nested).map(|k| output(3 + k)));
    let after = 3 + nested;
    rows.extend((0..40).map(|k| answer(after + k, "after")));
    let tree: Tree<LiveRow> = rows.into_iter().collect();
    (FeedList::new(tree, Arc::new(Folds::default())), after)
}

struct Rig {
    pool: Pool,
    prepare: Arc<Stub>,
    surface: Surface<FeedList, Stub>,
}

impl Rig {
    fn new() -> Self {
        let heap = Arc::new(HeapBlocks::new());
        let arena = Arena::new(heap, 1 << 16);
        let pool = Pool::inline(Arc::new(FixedShaper), Atlas::default(), arena);
        let prepare = Arc::new(Stub {
            seen: Mutex::new(HashMap::new()),
        });
        let surface = Surface::new(Arc::clone(&prepare), &pool);
        Self {
            pool,
            prepare,
            surface,
        }
    }

    /// Shows `list` as the surface mirrors the folds of the feed tab:
    /// closed rows fold.
    fn show(&mut self, list: &FeedList, closed: &[u64]) {
        self.surface.set_rows(
            list.clone(),
            &[Change {
                old: 0..0,
                new: 0..list.len(),
            }],
        );
        for &id in closed {
            self.surface.set_folded(id, true);
        }
    }

    /// Frames until nothing is left to prepare.
    fn settle(&mut self) {
        for _ in 0..50 {
            let layout = self.surface.layout(VIEW, Scale(1.0), BIG);
            self.pool.run_pending(usize::MAX);
            if !layout.needs_frame && self.pool.queued() == 0 {
                return;
            }
        }
        panic!("the surface did not settle");
    }

    /// The frame that shows a change: the layout that finds a row out of
    /// date queues its prepare, the pool runs it, and the next layout
    /// installs the result. The row draws its old chunk meanwhile.
    fn frame(&mut self) {
        self.surface.layout(VIEW, Scale(1.0), BIG);
        self.pool.run_pending(usize::MAX);
        self.surface.layout(VIEW, Scale(1.0), BIG);
    }

    fn before(&self, id: u64) -> Before {
        self.prepare.seen.lock().unwrap()[&id]
    }
}

/// The reads of the rows' storage that putting `after` at the top of the
/// view and preparing what is around it takes.
fn reads_to_show(nested: u64, fold: Fold) -> (u64, Before) {
    let (list, after) = transcript(nested, fold);
    let mut rig = Rig::new();
    let closed = if fold == Fold::Closed {
        vec![CALL]
    } else {
        vec![]
    };
    rig.show(&list, &closed);
    let loaded = list.reads();
    rig.surface.scroll_to(Anchor::Row {
        id: after,
        offset: 0.0,
    });
    rig.settle();
    (list.reads() - loaded, rig.before(after))
}

#[test]
fn fetching_the_rows_in_view_costs_the_same_after_a_block_of_any_size() {
    let mut failed = Vec::new();
    for fold in [Fold::Open, Fold::Closed] {
        let (small, small_before) = reads_to_show(100, fold);
        let (big, big_before) = reads_to_show(100_000, fold);
        eprintln!("{fold:?}: 100 rows read {small}, 100,000 rows read {big}");
        // the same viewport reads the same rows: the bound is zero, as a
        // read is one lookup in the tree whatever its height
        if small != big || small == 0 {
            failed.push(format!(
                "{fold:?}: {small} reads for 100 rows, {big} for 100,000"
            ));
        }
        // and the row above the answer is the call while it is closed and
        // its last result while it is open
        let want = if fold == Fold::Closed {
            Before::Call
        } else {
            Before::Detail
        };
        assert_eq!(small_before, want, "{fold:?}");
        assert_eq!(big_before, want, "{fold:?}");
    }
    assert!(failed.is_empty(), "reads grew with the block: {failed:?}");
}

#[test]
fn toggling_a_fold_reads_the_same_rows_after_a_block_of_any_size() {
    let mut reads = Vec::new();
    for nested in [100, 100_000] {
        let (list, after) = transcript(nested, Fold::Open);
        let mut rig = Rig::new();
        rig.show(&list, &[]);
        rig.surface.scroll_to(Anchor::Row {
            id: after,
            offset: 0.0,
        });
        rig.settle();
        // the feed tab's toggle: the list under the new folds, the call's
        // row as the change, then the surface's fold
        let folds = list.folds().with(CALL, Fold::Open, false).expect("changes");
        let list = list.with_folds(folds);
        let loaded = list.reads();
        rig.surface.set_rows(
            list.clone(),
            &[Change {
                old: 1..2,
                new: 1..2,
            }],
        );
        rig.surface.set_folded(CALL, true);
        rig.settle();
        reads.push(list.reads() - loaded);
    }
    eprintln!(
        "toggle: 100 rows read {}, 100,000 rows read {}",
        reads[0], reads[1]
    );
    assert_eq!(reads[0], reads[1]);
}

#[test]
fn a_fold_that_toggles_prepares_the_row_after_it_again_in_the_same_frame() {
    let (list, after) = transcript(100, Fold::Open);
    let mut rig = Rig::new();
    rig.show(&list, &[]);
    rig.surface.scroll_to(Anchor::Row {
        id: after,
        offset: 0.0,
    });
    rig.settle();
    assert_eq!(rig.before(after), Before::Detail);
    // close the call: the answer after its result now follows the call
    let closed = list.folds().with(CALL, Fold::Open, false).expect("changes");
    let list = list.with_folds(closed);
    rig.surface.set_rows(
        list.clone(),
        &[Change {
            old: 1..2,
            new: 1..2,
        }],
    );
    rig.surface.set_folded(CALL, true);
    rig.frame();
    assert_eq!(rig.before(after), Before::Call);
    rig.settle();
    // and open again
    let opened = list.folds().with(CALL, Fold::Open, true).expect("changes");
    let list = list.with_folds(opened);
    rig.surface.set_rows(
        list.clone(),
        &[Change {
            old: 1..2,
            new: 1..2,
        }],
    );
    rig.surface.set_folded(CALL, false);
    rig.frame();
    assert_eq!(rig.before(after), Before::Detail);
    // the row is the same row: only what is above it changed
    assert_eq!(
        list.get(list_index(&list, after)).expect("row").row_id(),
        after
    );
}

fn list_index(list: &FeedList, id: u64) -> usize {
    list.rows()
        .iter()
        .position(|r| r.id.0 == id)
        .expect("the row")
}

/// The folds of a feed tab, mirrored into the surface as the tab does.
fn mirror(list: &FeedList, surface: &mut Surface<FeedList, Stub>) {
    for index in 0..list.len() {
        if let Some(fold) = list.fold_at(index)
            && !fold.open
        {
            surface.set_folded(fold.id, true);
        }
    }
}

/// The row above row `i` found by walking back one row at a time: the
/// outermost closed row that ends at `i`, else the row before.
fn walked_above(list: &FeedList, i: usize) -> Option<usize> {
    let depth = |k: usize| list.rows().get(k).expect("row").depth;
    let prev = i.checked_sub(1)?;
    let (mut shown, mut level) = (prev, depth(prev));
    for j in (0..prev).rev() {
        if depth(j) < level {
            level = depth(j);
            if level < depth(i) {
                break;
            }
            if list.fold_at(j).is_some_and(|f| !f.open) {
                shown = j;
            }
        }
    }
    Some(shown)
}

#[test]
fn the_row_a_surface_finds_above_agrees_with_walking_back_to_it() {
    // random feeds of answers and calls with results, calls open or
    // closed by default and by the reader's choice
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = move |n: u64| {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        state.wrapping_mul(0x2545_F491_4F6C_DD1D) % n
    };
    let (mut checked, mut under_a_call) = (0, 0);
    for round in 0..30 {
        let mut rows = Vec::new();
        let mut id = 0;
        while rows.len() < 150 {
            id += 1;
            if next(3) == 0 {
                let fold = if next(2) == 0 {
                    Fold::Open
                } else {
                    Fold::Closed
                };
                rows.push(call(id, fold));
                for _ in 0..next(6) {
                    id += 1;
                    rows.push(output(id));
                }
            } else {
                rows.push(answer(id, "text"));
            }
        }
        let tree: Tree<LiveRow> = rows.into_iter().collect();
        let mut folds = Folds::default();
        for r in &tree {
            if matches!(&*r.body, RowBody::Tool(_)) && next(4) == 0 {
                // the reader flips some calls
                let default = r.fold;
                folds = folds
                    .with(r.id.0, default, default != Fold::Open)
                    .unwrap_or(folds);
            }
        }
        let list = FeedList::new(tree, Arc::new(folds));
        let mut rig = Rig::new();
        rig.surface.set_rows(
            list.clone(),
            &[Change {
                old: 0..0,
                new: 0..list.len(),
            }],
        );
        mirror(&list, &mut rig.surface);
        for index in 0..list.len() {
            let above = rig.surface.shown_above(index);
            let fast = list.get_at(index, above).expect("row");
            let walked = list.get_at(index, walked_above(&list, index)).expect("row");
            assert_eq!(fast.before(), walked.before(), "round {round} row {index}");
            checked += 1;
            under_a_call += usize::from(above.is_some_and(|a| a + 1 != index));
        }
        // and the surface prepares each row it shows with that
        rig.surface.scroll_to_top();
        for _ in 0..50 {
            rig.surface.layout(VIEW, Scale(1.0), BIG);
            rig.pool.run_pending(usize::MAX);
            rig.surface.scroll_by(250.0);
        }
        let seen = rig.prepare.seen.lock().unwrap();
        assert!(!seen.is_empty());
        for (id, before) in seen.iter() {
            let index = list_index(&list, *id);
            let walked = list.get_at(index, walked_above(&list, index));
            assert_eq!(
                *before,
                walked.expect("row").before(),
                "round {round} id {id}"
            );
        }
    }
    assert!(
        checked > 4000 && under_a_call > 100,
        "{checked} {under_a_call}"
    );
}
