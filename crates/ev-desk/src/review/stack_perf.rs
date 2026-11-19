//! One prepared patch entering a loaded Pinned or Walk stack. The sample
//! includes the shared Diff and Surface adoption, before layout or paint.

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

pub(crate) const CASES: &[Case] = &[
    Case::new("desk.review_stack_end_1k", 0, adopt::<10, false>).report_only(),
    Case::new("desk.review_stack_above_1k", 0, adopt::<10, true>).report_only(),
    Case::new("desk.review_stack_end_10k", 0, adopt::<100, false>).report_only(),
    Case::new("desk.review_stack_above_10k", 0, adopt::<100, true>).report_only(),
    Case::new("desk.review_stack_end_50k", 0, adopt::<500, false>).report_only(),
    Case::new("desk.review_stack_above_50k", 0, adopt::<500, true>).report_only(),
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
    let name = &file.path;
    let mut lines: Vec<String> = (0..3)
        .map(|line| format!(" leading {line} {name}"))
        .collect();
    lines.extend((0..46).map(|line| format!("-old {line:02} {name}")));
    lines.extend((0..46).map(|line| format!("+new {line:02} {name}")));
    lines.extend((0..3).map(|line| format!(" trailing {line} {name}")));
    PreparedPatch::new(&Patch {
        diff: DiffFacts {
            path: file.path.clone(),
            hunks: vec![Hunk {
                old_start: 1,
                old_lines: 52,
                new_start: 1,
                new_lines: 52,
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
    let mut patches: BTreeMap<_, _> = files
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
