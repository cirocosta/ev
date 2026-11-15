//! The feed's scale, pinned on every row of the fixture journals: the
//! leftmost text of a row sits at one of three lefts from the column's
//! edge (0, 24 or 48), so a change that drifts a row onto another edge
//! fails here. Chevrons and marks hang in the 24 point gutter of their
//! level and are not text edges.

use std::sync::Arc;
use std::time::Duration;

use ev_desk::feed::{FeedList, FeedPrepare, Folds};
use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::chunk::ChunkBuilder;
use ev_draw::geom::Scale;
use ev_draw::text::{FixedShaper, ShapeCache};
use ev_live::{Folder, Signal};
use ev_protocol::Event;
use ev_ui::surface::{Prepare, PrepareCx, RowList};

/// The window width the rows are painted at: the column is 684 wide,
/// starting at 48.
const WIDTH: f32 = 780.0;
const COLUMN: f32 = 48.0;

fn lists() -> Vec<(String, FeedList)> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("fixtures")
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            name.strip_suffix(".jsonl").map(str::to_owned)
        })
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let text = std::fs::read_to_string(format!("{dir}/{name}.jsonl")).expect("fixture");
            let events: Vec<Event> = text
                .lines()
                .map(|line| serde_json::from_str(line).expect("an event"))
                .collect();
            let mut folder = Folder::new(Arc::from("s"));
            folder.apply(events.into_iter().map(|e| Signal::Event(Box::new(e))));
            let snap = folder.snapshot(Duration::ZERO);
            (name, FeedList::new(snap.rows, Arc::new(Folds::default())))
        })
        .collect()
}

#[test]
fn every_row_starts_at_zero_24_or_48_from_the_columns_edge() {
    let heap = Arc::new(HeapBlocks::new());
    let arena = Arena::new(heap, 1 << 16);
    let atlas = Atlas::default();
    let prepare = FeedPrepare::new(
        ev_desk::theme::Styles::new(&FixedShaper),
        Arc::new(ShapeCache::new(1 << 24)),
    );
    let mut checked = 0;
    let mut off = Vec::new();
    for (name, list) in lists() {
        for at in 0..list.len() {
            let Some(row) = list.get(at) else { continue };
            let mut builder = ChunkBuilder::new();
            let mut cx = PrepareCx {
                builder: &mut builder,
                shaper: &FixedShaper,
                atlas: &atlas,
                arena: &arena,
                scale: Scale(1.0),
                width: WIDTH,
            };
            let prepared = prepare.prepare(&row, &mut cx);
            // right-aligned words (a pill, a status) are not where a line starts
            let texts = prepared
                .chunk
                .texts()
                .iter()
                .map(|t| t.origin.x)
                .filter(|x| *x < COLUMN + 100.0);
            let Some(left) = texts.reduce(f32::min) else {
                continue;
            };
            checked += 1;
            let from = left - COLUMN;
            if ![0.0, 24.0, 48.0].iter().any(|l| (from - l).abs() < 0.6) {
                let what: String = format!("{:?}", row.body()).chars().take(48).collect();
                off.push(format!("{name} row {at} {what}: {from}"));
            }
        }
    }
    assert!(checked > 100, "{checked} rows");
    assert_eq!(off, Vec::<String>::new());
}
