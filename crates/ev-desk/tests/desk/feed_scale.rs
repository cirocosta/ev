//! The feed's scale, pinned on every row of the fixture journals: the
//! leftmost text of a row sits on the 24 point grid, up to the
//! third rung for deeply nested work. A change that drifts a row off
//! the grid fails here. Chevrons and marks hang in the gutter of their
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
    let journals = names.into_iter().map(|name| {
        let text = std::fs::read_to_string(format!("{dir}/{name}.jsonl")).expect("fixture");
        (name, text)
    });
    let groups = ev_desk::staged_feed::journal(ev_desk::staged_feed::FeedWorld::Groups);
    journals
        .chain([("staged groups".to_owned(), groups.text())])
        .map(|(name, text)| {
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

// gutter and line numbers are small whole counts
#[allow(clippy::cast_possible_truncation)]
#[test]
fn every_row_starts_on_the_bounded_activity_grid() {
    let heap = Arc::new(HeapBlocks::new());
    let arena = Arena::new(heap.clone(), 1 << 16);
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
            // a prompt's bubble sits at the column's right edge, as in the
            // iOS app: its text starts where its width puts it
            if matches!(row.body(), ev_live::RowBody::Text(b) if b.role == ev_live::row::model::Role::User)
            {
                continue;
            }
            // a turn's end is blank until the pointer is on its answer
            let row = row.with_pointer();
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
            // glyphs in a gutter: the icons left of where the text starts,
            // and the glyph characters set in the gutter (a test case's
            // mark); one to a 24 point gutter on a line
            let text_left = prepared
                .chunk
                .texts()
                .iter()
                .map(|t| t.origin.x)
                .filter(|x| *x < COLUMN + 100.0)
                .fold(f32::MAX, f32::min);
            let mut gutters = std::collections::BTreeMap::<(i32, i32), u32>::new();
            for icon in prepared
                .chunk
                .fore_ranges()
                .flat_map(|range| heap.read(range))
                .filter(|i| i.glyph_slot().is_some() && i.rect().x + i.rect().w <= text_left + 0.5)
            {
                let r = icon.rect();
                let gutter = ((r.x + r.w / 2.0 - (COLUMN - 24.0)) / 24.0).floor() as i32;
                *gutters.entry((gutter, (r.y / 8.0) as i32)).or_default() += 1;
            }
            if matches!(row.body(), ev_live::RowBody::Thinking(_)) && !gutters.is_empty() {
                off.push(format!("{name} row {at}: thought drew a gutter icon"));
            }
            if gutters.values().any(|n| *n > 1) {
                off.push(format!("{name} row {at}: two glyphs in one gutter"));
            }
            let Some(left) = texts.reduce(f32::min) else {
                continue;
            };
            checked += 1;
            let from = left - COLUMN;
            let edges = if row.nesting() >= 3 {
                &[0.0, 24.0, 48.0, 72.0][..]
            } else {
                &[0.0, 24.0, 48.0][..]
            };
            if !edges.iter().any(|l| (from - l).abs() < 0.6) {
                let what: String = format!("{:?}", row.body()).chars().take(48).collect();
                off.push(format!("{name} row {at} {what}: {from}"));
            }
        }
    }
    assert!(checked > 100, "{checked} rows");
    assert_eq!(off, Vec::<String>::new());
}

/// The rows that are a fixed number of lines high are estimated exactly,
/// gap above included: a feed that was built on a worker from estimates
/// does not jump when such a row is first drawn.
#[test]
fn the_one_line_rows_are_estimated_to_the_point() {
    use ev_live::RowBody;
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
            if !matches!(
                row.body(),
                RowBody::Tool(_)
                    | RowBody::Group(_)
                    | RowBody::Turn(_)
                    | RowBody::TurnEnd(_)
                    | RowBody::Thinking(_)
            ) {
                continue;
            }
            let mut builder = ChunkBuilder::new();
            let mut cx = PrepareCx {
                builder: &mut builder,
                shaper: &FixedShaper,
                atlas: &atlas,
                arena: &arena,
                scale: Scale(2.0),
                width: WIDTH,
            };
            let painted = prepare.prepare(&row, &mut cx).height;
            let estimate = prepare.estimate(&row, WIDTH);
            checked += 1;
            if (painted - estimate).abs() > 0.01 {
                off.push(format!(
                    "{name} row {at}: painted {painted}, estimated {estimate}"
                ));
            }
        }
    }
    assert!(checked > 20, "{checked} rows");
    assert_eq!(off, Vec::<String>::new());
}
