//! The row painters, headless: rows from the data plane's fixture
//! journals, the fixed-metrics shaper, and the resolved draw list of each
//! chunk (its rectangles, its texts, and its hit regions), not pixels.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use ev_desk::feed::hit::Hit;
use ev_desk::feed::{FeedList, FeedPrepare, FeedRow, Folds};
use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::chunk::{Chunk, ChunkBuilder};
use ev_draw::geom::{Point, Scale};
use ev_draw::instance::Instance;
use ev_draw::text::{FixedShaper, ShapeCache};
use ev_live::row::model::{
    BlockKind, DiffKind, NoteKind, OutputKind, Role, SpanStyle, ToolState, TurnState,
};
use ev_live::{Fold, Folder, RowBody, Signal};
use ev_protocol::Event;
use ev_ui::surface::{Prepare, PrepareCx, RowList};

mod image_fetch;

fn fixtures() -> Vec<(String, FeedList)> {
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

/// One chunk, resolved.
struct Painted {
    height: f32,
    chunk: Chunk,
    back: Vec<Instance>,
    fore: Vec<Instance>,
}

impl Painted {
    /// The text of every placed text, from the glyph ids the fixed shaper
    /// makes (a glyph is its character).
    fn texts(&self) -> Vec<String> {
        self.chunk
            .texts()
            .iter()
            .map(|t| {
                t.shaped
                    .glyphs()
                    .iter()
                    .filter_map(|g| char::from_u32(g.glyph))
                    .collect()
            })
            .collect()
    }

    fn has_text(&self, needle: &str) -> bool {
        self.texts().iter().any(|t| t.contains(needle))
    }

    fn ink_of(&self, words: &str) -> Option<ev_draw::color::Paint> {
        let text = self.chunk.texts().iter().find(|t| {
            t.shaped
                .glyphs()
                .iter()
                .filter_map(|g| char::from_u32(g.glyph))
                .eq(words.chars())
        })?;
        let glyph = text.shaped.glyphs().first()?;
        Some(text.shaped.style(glyph.run).paint)
    }

    /// The distinct hit ids over the chunk, found by probing a grid.
    fn hits(&self) -> BTreeSet<u64> {
        let size = self.chunk.size();
        let mut found = BTreeSet::new();
        let mut y = 1.0;
        while y < size.h {
            let mut x = 1.0;
            while x < size.w {
                if let Some(id) = self.chunk.hit(Point::new(x, y)) {
                    found.insert(id);
                }
                x += 4.0;
            }
            y += 4.0;
        }
        found
    }

    fn can_hit(&self, hit: Hit) -> bool {
        self.hits().contains(&hit.id())
    }
}

struct Bench {
    heap: Arc<HeapBlocks>,
    arena: Arena,
    atlas: Atlas,
    prepare: FeedPrepare,
}

impl Bench {
    fn new() -> Self {
        Self::with_block_capacity(1 << 16)
    }

    fn with_block_capacity(capacity: u32) -> Self {
        let heap = Arc::new(HeapBlocks::new());
        let arena = Arena::new(heap.clone(), capacity);
        let shaper = FixedShaper;
        Self {
            heap,
            arena,
            atlas: Atlas::default(),
            prepare: FeedPrepare::new(
                ev_desk::theme::Styles::new(&shaper),
                Arc::new(ShapeCache::new(1 << 24)),
            ),
        }
    }

    fn paint(&self, row: &FeedRow, width: f32, scale: f32) -> Painted {
        let mut builder = ChunkBuilder::new();
        let mut cx = PrepareCx {
            builder: &mut builder,
            shaper: &FixedShaper,
            atlas: &self.atlas,
            arena: &self.arena,
            scale: Scale(scale),
            width,
        };
        let prepared = self.prepare.prepare(row, &mut cx);
        let back = prepared
            .chunk
            .back_ranges()
            .flat_map(|range| self.heap.read(range))
            .collect();
        let fore = prepared
            .chunk
            .fore_ranges()
            .flat_map(|range| self.heap.read(range))
            .collect();
        Painted {
            height: prepared.height,
            chunk: prepared.chunk,
            back,
            fore,
        }
    }

    fn estimate(&self, row: &FeedRow, width: f32) -> f32 {
        self.prepare.estimate(row, width)
    }
}

/// The first row of any fixture that `pick` likes, with its list.
fn find(pick: impl Fn(&FeedRow) -> bool) -> FeedRow {
    for (_, list) in fixtures() {
        for index in 0..list.len() {
            let row = list.get(index).expect("a row");
            if pick(&row) {
                return row;
            }
        }
    }
    panic!("no fixture row matches");
}

fn opened(list: &FeedList, id_of: &FeedRow) -> FeedList {
    let id = id_of.row_id();
    let mut folds = (**list.folds()).clone();
    folds.expanded.insert(id);
    list.with_folds(folds)
}

#[test]
fn every_row_of_every_fixture_prepares_at_every_width_and_scale() {
    let bench = Bench::new();
    let mut checked = 0;
    let mut worst: Vec<(f32, String)> = Vec::new();
    let long = "A long answer, with several sentences that wrap a few times at the narrow \
widths and not at all at the wide ones, so the guess has to count bytes and the width. "
        .repeat(6);
    let mut lists = fixtures();
    lists.push(("sample".into(), markdown(SAMPLE, Role::Answer)));
    lists.push(("long".into(), markdown(&long, Role::Answer)));
    lists.push(("user".into(), markdown("one\n\ntwo\n\nthree", Role::User)));
    for (name, list) in lists {
        for index in 0..list.len() {
            let row = list.get(index).expect("a row");
            for width in [320.0, 780.0, 1600.0] {
                let estimate = bench.estimate(&row, width);
                for scale in [1.0, 2.0] {
                    let painted = bench.paint(&row, width, scale);
                    assert!(painted.height >= 1.0, "{name}#{index} has a height");
                    assert!(
                        painted.height.is_finite() && estimate.is_finite(),
                        "{name}#{index}"
                    );
                    let ratio = painted.height / estimate;
                    worst.push((
                        ratio.max(1.0 / ratio),
                        format!("{name}#{index} {:?} w{width} {ratio:.2}", kind(&row)),
                    ));
                    checked += 1;
                }
            }
        }
    }
    worst.sort_by(|a, b| b.0.total_cmp(&a.0));
    assert!(checked > 500, "{checked} rows");
    let bad: Vec<_> = worst.iter().filter(|(r, _)| *r > 2.0).collect();
    assert!(bad.is_empty(), "estimates off by more than 2x: {bad:#?}");
}

#[test]
fn a_wide_table_estimates_the_wrapped_token_separately_from_prose() {
    let token = "abcdef".repeat(32);
    let prose =
        "Check the service logs and restart only the workers that did not drain. ".repeat(2);
    let table =
        format!("| ID | Recommendation | N |\n|---|---|---|\n| `{token}` | {prose} | 1 |\n");
    let list = markdown(&table, Role::Answer);
    let row = list.get(1).expect("body row");
    let bench = Bench::new();
    let estimate = bench.estimate(&row, 1600.0);
    let painted = bench.paint(&row, 1600.0, 1.0);
    assert!(
        painted.height >= 65.0,
        "token should wrap: {}",
        painted.height
    );
    assert!(
        (painted.height - estimate).abs() <= 19.0,
        "estimated {estimate} pt before painting a {} pt row",
        painted.height
    );
}

fn kind(row: &FeedRow) -> &'static str {
    match row.body() {
        RowBody::Setup(_) => "setup",
        RowBody::Turn(_) => "turn",
        RowBody::Text(_) => "text",
        RowBody::Thinking(_) => "thinking",
        RowBody::Tool(_) => "tool",
        RowBody::Output(_) => "output",
        RowBody::Diff(_) => "diff",
        RowBody::Group(_) => "group",
        RowBody::Approval(_) => "approval",
        RowBody::Question(_) => "question",
        RowBody::AsyncQuestion(_) => "question card",
        RowBody::Plan(_) => "plan",
        RowBody::Tests(_) => "tests",
        RowBody::TestFile(_) => "test file",
        RowBody::TestCase(_) => "test case",
        RowBody::Child(_) => "child",
        RowBody::Originals(_) => "originals",
        RowBody::Attachments(_) => "attachments",
        RowBody::Note(_) => "note",
        RowBody::TurnEnd(_) => "turn end",
    }
}

/// `row`, a turn header, folded.
fn folded(row: &FeedRow) -> FeedRow {
    let RowBody::Turn(head) = row.body() else {
        panic!("a turn header");
    };
    FeedRow::standalone(
        ev_live::Row {
            id: ev_live::RowId(1),
            rev: 1,
            depth: 0,
            fold: Fold::Open,
            body: Arc::new(ev_live::RowBody::Turn(ev_live::row::model::TurnHead {
                human_shell: head.human_shell,
                number: head.number,
                start: head.start,
                state: head.state,
                prompt: head.prompt.clone(),
            })),
        },
        false,
        false,
        ev_desk::feed::model::Next::Other,
    )
}

#[test]
fn an_open_turn_has_no_header_and_a_folded_one_shows_its_prompt_and_state() {
    let bench = Bench::new();
    let row = find(|r| matches!(r.body(), RowBody::Turn(t) if t.state == TurnState::Interrupted));
    assert!(row.open());
    // as in the iOS app: the prompt's bubble starts an open turn
    let open = bench.paint(&row, 780.0, 1.0);
    assert!(open.texts().is_empty(), "{:?}", open.texts());
    assert!(!open.can_hit(Hit::Fold) && !open.can_hit(Hit::Context));
    assert!(content(&row, &open) < 1.01);
    let RowBody::Turn(head) = row.body() else {
        unreachable!()
    };
    let shut = folded(&row);
    let painted = bench.paint(&shut, 780.0, 1.0);
    assert!(!painted.has_text("Turn 1"), "{:?}", painted.texts());
    assert!(painted.has_text("interrupted"));
    assert!(painted.can_hit(Hit::Fold));
    let first: String = head.prompt.chars().take(8).collect();
    assert!(painted.has_text(&first), "{:?}", painted.texts());
}

#[test]
fn a_shell_turn_header_has_no_model_prompt_control() {
    let bench = Bench::new();
    let row = FeedRow::standalone(
        ev_live::Row {
            id: ev_live::RowId(1),
            rev: 1,
            depth: 0,
            fold: Fold::Open,
            body: Arc::new(RowBody::Turn(ev_live::row::model::TurnHead {
                human_shell: true,
                number: 2,
                start: chrono::DateTime::UNIX_EPOCH.fixed_offset(),
                state: TurnState::Done,
                prompt: "printf hello".into(),
            })),
        },
        false,
        false,
        ev_desk::feed::model::Next::Other,
    );
    let painted = bench.paint(&row, 780.0, 1.0);
    assert!(painted.has_text("Shell"));
    assert!(!painted.can_hit(Hit::Context));
    assert!(painted.can_hit(Hit::Fold));
}

#[test]
fn a_turn_header_shows_the_start_in_the_readers_zone_not_the_records() {
    let bench = Bench::new();
    // recorded at +14:00, a zone no reader of this test sits in
    let start = chrono::DateTime::parse_from_rfc3339("2026-10-18T09:00:00+14:00").expect("a time");
    let row = FeedRow::standalone(
        ev_live::Row {
            id: ev_live::RowId(1),
            rev: 1,
            depth: 0,
            fold: Fold::Open,
            body: Arc::new(ev_live::RowBody::Turn(ev_live::row::model::TurnHead {
                human_shell: false,
                number: 1,
                start,
                state: TurnState::Done,
                prompt: "p".into(),
            })),
        },
        false,
        false,
        ev_desk::feed::model::Next::Other,
    );
    let painted = bench.paint(&row, 780.0, 1.0);
    let local = ev_desk::zone::local(start, "%H:%M");
    assert!(painted.has_text(&local), "{local}: {:?}", painted.texts());
    let own = start.format("%H:%M").to_string();
    if own != local {
        assert!(!painted.has_text(&own), "{own} is the record's own zone");
    }
}

#[test]
fn a_turn_end_shows_its_label_tokens_and_cost_and_the_error_in_the_failure_color() {
    let bench = Bench::new();
    let row = find(|r| matches!(r.body(), RowBody::TurnEnd(e) if e.error.is_some()));
    let painted = bench.paint(&row, 780.0, 1.0);
    let texts = painted.texts();
    assert!(
        texts.iter().any(|t| t.starts_with("Worked for")),
        "{texts:?}"
    );
    assert!(painted.has_text("in \u{b7}"), "tokens: {texts:?}");
    assert!(painted.has_text("model refused"), "the error: {texts:?}");
    let RowBody::TurnEnd(end) = row.body() else {
        unreachable!()
    };
    assert_eq!(end.state, TurnState::Failed);
    // the error ends the line, as in the old viewer: one line high
    let y = |needle: &str| {
        painted
            .chunk
            .texts()
            .iter()
            .zip(&texts)
            .find(|(_, t)| t.contains(needle))
            .map(|(p, _)| (p.origin.y, p.lines.lines.len()))
    };
    assert_eq!(y("model refused"), y("Worked for"));
    assert_eq!(y("model refused").map(|(_, n)| n), Some(1));
}

/// The rows of Markdown `src`, as a list.
fn markdown(src: &str, role: Role) -> FeedList {
    let parsed = ev_live::row::internals::parse(src, role);
    list_of(parsed.blocks)
}

fn list_of(blocks: Vec<ev_live::row::model::TextBlock>) -> FeedList {
    let rows: ev_live::Tree<ev_live::Row> = blocks
        .into_iter()
        .enumerate()
        .map(|(n, block)| ev_live::Row {
            id: ev_live::RowId(n as u64 + 1),
            rev: 1,
            depth: 1,
            fold: Fold::None,
            body: Arc::new(RowBody::Text(block)),
        })
        .collect();
    FeedList::new(rows, Arc::new(Folds::default()))
}

const SAMPLE: &str = "# Title\n\nA paragraph with **bold**, *italic*, `code`, ~~gone~~ and a [link](https://example.com/x).\n\n> quoted text\n\n- one\n- two\n  - nested\n\n1. first\n2. second\n\n- [x] done\n- [ ] todo\n\n| a | b |\n|---|--:|\n| 1 | 2 |\n\n---\n\n![alt text](https://example.com/i.png)\n\n```rust\nfn main() {}\n```\n";

fn painted_rows(list: &FeedList, bench: &Bench, width: f32) -> Vec<(FeedRow, Painted)> {
    (0..list.len())
        .map(|i| {
            let row = list.get(i).expect("row");
            let painted = bench.paint(&row, width, 1.0);
            (row, painted)
        })
        .collect()
}

/// A painted row's height below its gap.
fn content(row: &FeedRow, painted: &Painted) -> f32 {
    painted.height - ev_desk::feed::paint::gap_above(row)
}

fn block_of(row: &FeedRow) -> &ev_live::row::model::TextBlock {
    let RowBody::Text(block) = row.body() else {
        panic!("a text row");
    };
    block
}

#[test]
fn a_paragraph_wraps_and_a_link_carries_a_hit_region() {
    let bench = Bench::new();
    let list = markdown(SAMPLE, Role::Answer);
    let rows = painted_rows(&list, &bench, 780.0);
    let (row, wide) = rows
        .iter()
        .find(|(r, _)| block_of(r).spans.iter().any(|s| s.link.is_some()))
        .expect("the paragraph with a link");
    let narrow = bench.paint(row, 320.0, 1.0);
    assert!(narrow.height > wide.height, "narrow wraps more");
    let block = block_of(row);
    let index = block
        .spans
        .iter()
        .position(|s| s.link.is_some())
        .expect("link");
    assert!(
        wide.can_hit(Hit::Link(u32::try_from(index).expect("small"))),
        "{:?}",
        wide.hits()
    );
    assert_eq!(
        block.spans[index].link.as_deref(),
        Some("https://example.com/x")
    );
    assert!(block.spans.iter().any(|s| s.style.has(SpanStyle::BOLD)));
    assert!(block.spans.iter().any(|s| s.style.has(SpanStyle::STRIKE)));
    // the link's glyphs are in the link color and underlined: a quad
    // under them is in the fore, so check that the text paints
    assert!(wide.has_text("link"));
}

#[test]
fn headings_lists_quotes_tables_rules_and_images_paint_their_marks() {
    let bench = Bench::new();
    let list = markdown(SAMPLE, Role::Answer);
    let rows = painted_rows(&list, &bench, 780.0);
    let by = |pick: &dyn Fn(&BlockKind) -> bool| {
        rows.iter()
            .find(|(r, _)| pick(&block_of(r).kind))
            .unwrap_or_else(|| panic!("a row"))
    };
    let (_, heading) = by(&|k| matches!(k, BlockKind::Heading(1)));
    let (_, body) = by(&|k| matches!(k, BlockKind::Paragraph));
    assert!(
        heading.height > body.height - 8.0,
        "a heading is taller than its line"
    );
    let (_, bullet) = by(&|k| {
        matches!(
            k,
            BlockKind::ListItem {
                ordered: None,
                task: None,
                level: 0
            }
        )
    });
    assert!(bullet.has_text("\u{2022}") && bullet.has_text("one"));
    let (_, nested) = by(&|k| matches!(k, BlockKind::ListItem { level: 1, .. }));
    // the old viewer sets the same bullet at every level
    assert!(nested.has_text("\u{2022}") && !nested.has_text("\u{25E6}"));
    let (_, ordered) = by(&|k| {
        matches!(
            k,
            BlockKind::ListItem {
                ordered: Some(2),
                ..
            }
        )
    });
    assert!(ordered.has_text("2."));
    let (_, task) = by(&|k| {
        matches!(
            k,
            BlockKind::ListItem {
                task: Some(true),
                ..
            }
        )
    });
    assert!(
        task.has_text("\u{2713}"),
        "a checked box: {:?}",
        task.texts()
    );
    let (_, todo) = by(&|k| {
        matches!(
            k,
            BlockKind::ListItem {
                task: Some(false),
                ..
            }
        )
    });
    assert!(!todo.has_text("\u{2713}"));
    assert_task_colors(task, todo);
    let (_, quote) = by(&|k| matches!(k, BlockKind::Quote { .. }));
    assert!(
        quote.back.iter().any(|q| (q.rect().w - 2.0).abs() < 0.01),
        "the bar, 2 points wide as in the old viewer"
    );
    let (_, header) = by(&|k| matches!(k, BlockKind::TableRow { header: true, .. }));
    let (_, cells) = by(&|k| matches!(k, BlockKind::TableRow { header: false, .. }));
    assert_eq!(header.chunk.texts().len(), 2, "a text per cell");
    // equal shares: the second column starts at the same x in both rows
    let starts = |p: &Painted| {
        p.chunk
            .texts()
            .iter()
            .map(|t| t.origin.x)
            .collect::<Vec<_>>()
    };
    assert!((starts(header)[1] - starts(cells)[1]).abs() < 0.01);
    let (_, rule) = by(&|k| matches!(k, BlockKind::Rule));
    assert!(
        rule.back
            .iter()
            .any(|q| (q.rect().h - 1.0).abs() < 0.01 && q.rect().w > 600.0)
    );
    let (_, image) = by(&|k| matches!(k, BlockKind::Image { .. }));
    // a feed message shows the alt text of an image, not the picture
    assert!(image.has_text("alt text") && !image.has_text("https://example.com/i.png"));
    let (_, code) = by(&|k| matches!(k, BlockKind::Code { .. }));
    // the old viewer shows no language label in a feed
    assert!(code.has_text("fn main") && !code.has_text("rust"));
}

fn assert_task_colors(task: &Painted, todo: &Painted) {
    use ev_desk::theme::role;
    use ev_draw::color::Paint;

    let checkbox = |painted: &Painted| {
        painted
            .back
            .iter()
            .find(|q| (q.rect().w - 13.0).abs() < 0.01 && (q.rect().h - 13.0).abs() < 0.01)
            .copied()
            .expect("the task checkbox")
    };
    assert_eq!(checkbox(task).fill_paint(), Paint::indexed(role::TEXT));
    let tick = task
        .chunk
        .texts()
        .iter()
        .find_map(|text| {
            let glyph = text
                .shaped
                .glyphs()
                .iter()
                .find(|g| g.glyph == u32::from('\u{2713}'))?;
            Some(text.shaped.style(glyph.run).paint)
        })
        .expect("the checked task's tick");
    assert_eq!(tick, Paint::indexed(role::BG));
    assert_eq!(checkbox(todo).fill_paint(), Paint::indexed(role::BG));
    assert_eq!(
        checkbox(task).corner_radius(),
        checkbox(todo).corner_radius()
    );
}

#[test]
fn a_table_aligns_its_columns_whatever_the_cells_hold() {
    let bench = Bench::new();
    let src = "| a | b |\n|:--|--:|\n| short | x |\n| a much longer cell here | y |\n";
    let list = markdown(src, Role::Answer);
    let rows = painted_rows(&list, &bench, 780.0);
    let seconds: Vec<f32> = rows
        .iter()
        .map(|(_, p)| p.chunk.texts()[1].origin.x)
        .collect();
    assert!(seconds.len() >= 3, "a header and two rows: {seconds:?}");
    assert!(
        seconds.windows(2).all(|w| (w[0] - w[1]).abs() < 0.01),
        "{seconds:?}"
    );
}

/// The x of each cell of every row of the table in `src`, painted at
/// `width`.
fn table_edges(src: &str, width: f32) -> Vec<Vec<f32>> {
    let bench = Bench::new();
    let list = markdown(src, Role::Answer);
    painted_rows(&list, &bench, width)
        .iter()
        .map(|(_, p)| p.chunk.texts().iter().map(|t| t.origin.x).collect())
        .collect()
}

#[test]
fn a_table_fits_its_content_and_every_row_shares_the_column_edges() {
    // narrow cells: the columns are as wide as they need, not equal shares
    let rows = table_edges("| a | b | c |\n|--|--|--|\n| 1 | 2 | 3 |\n", 780.0);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0], rows[1], "header and row agree: {rows:?}");
    let (first, second, third) = (rows[0][0], rows[0][1], rows[0][2]);
    assert!(second - first < 60.0 && third - second < 60.0, "{rows:?}");
    // the same shape with a wide cell widens only its column
    let rows = table_edges(
        "| a | b | c |\n|--|--|--|\n| a longer cell | 2 | 3 |\n",
        780.0,
    );
    assert_eq!(rows[0], rows[1]);
    assert!(rows[0][1] - rows[0][0] > 80.0, "{rows:?}");
    assert!(rows[0][2] - rows[0][1] < 60.0, "{rows:?}");
}

#[test]
fn a_column_stops_at_240_and_a_table_at_860_points() {
    // a word the room cannot hold breaks at the cap
    let long = "w".repeat(400);
    let src = format!("| a | b |\n|--|--|\n| {long} | x |\n");
    let rows = table_edges(&src, 1400.0);
    // 8 of padding sits between the columns, which the cap includes
    assert!(rows[0][1] - rows[0][0] <= 240.0 + 8.0 + 0.5, "{rows:?}");
    // one the spare room holds stays whole, past the cap
    let path = "w".repeat(50);
    let src = format!("| a | b |\n|--|--|\n| {path} | x |\n");
    let rows = table_edges(&src, 1400.0);
    assert!(rows[0][1] - rows[0][0] > 240.0 + 8.0 + 0.5, "{rows:?}");
    // five wide columns would take 5 x 240: they share 860
    let wide = "w".repeat(60);
    let src = format!(
        "| a | b | c | d | e |\n|--|--|--|--|--|\n| {wide} | {wide} | {wide} | {wide} | {wide} |\n"
    );
    let rows = table_edges(&src, 1400.0);
    let last = *rows[0].last().expect("a cell");
    assert!(last - rows[0][0] < 860.0, "{rows:?}");
    assert!(
        rows[0].windows(2).all(|w| w[1] - w[0] >= 100.0),
        "no column falls below its floor: {rows:?}"
    );
}

#[test]
fn prompt_bubble_joins_land_on_device_pixels_at_fractional_scale() {
    let bench = Bench::new();
    let list = markdown("first\n\nsecond paragraph\n\nthird", Role::User);
    for scale in [1.0, 1.5, 2.0] {
        let mut next_top: Option<f32> = None;
        let mut row_top = 0.0;
        for index in 0..list.len() {
            let row = list.get(index).expect("prompt row");
            let painted = bench.paint(&row, 780.0, scale);
            let rect = painted
                .back
                .iter()
                .find(|quad| quad.rect().w > 600.0)
                .expect("prompt background")
                .rect();
            let top = row_top + rect.y * scale;
            if let Some(expected) = next_top {
                assert!((top - expected).abs() < 0.01, "gap at row {index}");
            }
            let bottom = top + rect.h * scale;
            assert!(
                (bottom - bottom.round()).abs() < 0.01,
                "scale {scale}: {bottom}"
            );
            next_top = Some(bottom);
            row_top += painted.height * scale;
        }
    }
}

#[test]
fn spoken_words_are_outlined_until_the_main_thread_has_them() {
    let bench = Bench::new();
    let painted = |role, words: &str, from_voice| {
        let list = markdown(words, role);
        let row = list.get(0).expect("a row");
        let block = ev_live::row::model::TextBlock {
            from_voice,
            ..block_of(&row).clone()
        };
        let row = list_of(vec![block]).get(0).expect("a row");
        let painted = bench.paint(&row, 780.0, 1.0);
        let bubble = painted
            .back
            .iter()
            .find(|q| (q.end_radius(true) - 20.0).abs() < 0.1);
        let bubble = bubble.map(|q| (q.rect(), q.border_width() > 0.0));
        (bubble, painted.height)
    };
    let words = "run it";
    let (typed, _) = painted(Role::User, words, false);
    let (delegated, _) = painted(Role::User, words, true);
    let (said, _) = painted(Role::Said, words, false);
    let (voice, _) = painted(Role::Voice, words, false);
    let (typed, delegated, said) = (typed.unwrap(), delegated.unwrap(), said.unwrap());
    assert_eq!((typed.1, delegated.1, said.1), (false, false, true));
    let across = |r: ev_draw::geom::Rect| (r.x, r.w, r.h);
    assert_eq!(
        across(delegated.0),
        across(said.0),
        "nothing moves when it is handed over"
    );
    let edge = |r: ev_draw::geom::Rect| r.x + r.w;
    assert!((edge(typed.0) - edge(said.0)).abs() < 0.5);
    assert!(said.0.w > typed.0.w + 13.0, "room for the waveform");
    assert_eq!(voice, None, "the voice has no bubble");
    // long words wrap inside the bubble, beside the mark
    let long = "words that go on ".repeat(20);
    let (bubble, height) = painted(Role::Said, &long, false);
    assert!(bubble.unwrap().0.w <= 720.0 && height > 60.0);
}

#[test]
fn a_user_bubble_spans_its_rows_and_rounds_only_its_ends() {
    let bench = Bench::new();
    let list = markdown(
        "first paragraph\n\nsecond paragraph\n\nthird paragraph",
        Role::User,
    );
    assert_eq!(list.len(), 3);
    let rows = painted_rows(&list, &bench, 780.0);
    // the bubble is the one quad as wide as the column
    let bubble = |p: &Painted| {
        p.back
            .iter()
            .filter(|q| q.rect().w > 600.0)
            .map(|q| {
                (
                    q.rect().y,
                    q.rect().h,
                    q.end_radius(true),
                    q.end_radius(false),
                )
            })
            .collect::<Vec<_>>()
    };
    let (head, middle, tail) = (bubble(&rows[0].1), bubble(&rows[1].1), bubble(&rows[2].1));
    assert_eq!(
        head.len(),
        1,
        "overlapping fills darken the first row: {head:?}"
    );
    assert_eq!(
        tail.len(),
        1,
        "overlapping fills darken the last row: {tail:?}"
    );
    // the first starts below the top (the 16 above the message) and
    // reaches the row's bottom edge; the middle fills the row; the last
    // ends at the row's bottom: a gap is above a row, never below
    let (y, h, top, bottom) = head[0];
    assert_eq!((top, bottom), (20.0, 0.0));
    assert!(
        y > 1.0 && (y + h - rows[0].1.height).abs() < 0.5,
        "{head:?}"
    );
    assert_eq!(middle.len(), 1);
    assert!(
        middle[0].0.abs() < 0.5 && (middle[0].1 - rows[1].1.height).abs() < 0.5,
        "{middle:?}"
    );
    assert_eq!((middle[0].2, middle[0].3), (0.0, 0.0));
    let (y, h, top, bottom) = tail[0];
    assert_eq!((top, bottom), (0.0, 20.0));
    assert!(
        y.abs() < 0.5 && (y + h - rows[2].1.height).abs() < 0.5,
        "{tail:?}"
    );
    // and a single-block message is one rounded bubble below its gap
    let one = markdown("just one", Role::User);
    let single = painted_rows(&one, &bench, 780.0);
    // which hugs its one line at the column's right edge with the iOS
    // app's 20 point corners
    let column_right = 780.0 - 48.0;
    let hugging: Vec<_> = single[0]
        .1
        .back
        .iter()
        .filter(|q| q.rect().h > 30.0 && q.corner_radius() > 0.0)
        .map(|q| (q.rect().y, q.rect().w, q.corner_radius(), q.rect().x))
        .collect();
    assert_eq!(hugging.len(), 1, "{hugging:?}");
    let (y, w, radius, x) = hugging[0];
    assert!(
        y > 1.0 && w < 200.0 && (radius - 20.0).abs() < 0.01,
        "{hugging:?}"
    );
    assert!((x + w - column_right).abs() < 0.5, "{hugging:?}");
    // its text ends 14 inside the bubble's right edge
    let right = single[0]
        .1
        .chunk
        .texts()
        .iter()
        .map(|t| t.origin.x + t.lines.size.w)
        .fold(0.0_f32, f32::max);
    assert!((column_right - 14.0 - right).abs() < 0.5, "{right}");
    // and a wrapped one takes the whole reach, 48 short of the column
    let long = markdown(&"word ".repeat(80), Role::User);
    let wide = painted_rows(&long, &bench, 780.0);
    let reach = (780.0 - 96.0) - 48.0;
    assert!(
        wide[0]
            .1
            .back
            .iter()
            .any(|q| (q.rect().w - reach).abs() < 0.5
                && (q.rect().x + q.rect().w - column_right).abs() < 0.5),
        "{:?}",
        wide[0]
            .1
            .back
            .iter()
            .map(Instance::rect)
            .collect::<Vec<_>>()
    );
}

#[test]
fn split_chunks_keep_inline_code_backgrounds_and_glyphs_in_order() {
    let row = markdown("use `one` before `two`", Role::Answer)
        .get(0)
        .unwrap();
    let contiguous = Bench::new().paint(&row, 780.0, 1.0);
    let split = Bench::with_block_capacity(1).paint(&row, 780.0, 1.0);
    assert!(split.chunk.back_ranges().len() > 1);
    assert!(split.chunk.fore_ranges().len() > 1);
    assert_eq!(split.back, contiguous.back);
    assert_eq!(split.fore, contiguous.fore);
}

#[test]
fn inline_code_gets_a_tinted_run_background() {
    let bench = Bench::new();
    let row = find(|r| {
        matches!(r.body(), RowBody::Text(t) if matches!(t.kind, BlockKind::Paragraph)
            && t.spans.iter().any(|s| s.style.has(SpanStyle::CODE)))
    });
    let painted = bench.paint(&row, 780.0, 1.0);
    // the run background is a quad in the back as tall as a line
    assert!(
        painted
            .back
            .iter()
            .any(|q| q.rect().h >= 16.0 && q.rect().w > 4.0 && q.rect().w < 700.0),
        "{:?}",
        painted.back.iter().map(Instance::rect).collect::<Vec<_>>()
    );
}

#[test]
fn code_chunks_join_and_fit_their_text_with_no_language_label() {
    let bench = Bench::new();
    let row = find(|r| {
        matches!(r.body(), RowBody::Text(t)
        if matches!(&t.kind, BlockKind::Code { lang, first_line: 1 } if !lang.is_empty()))
    });
    let painted = bench.paint(&row, 780.0, 1.0);
    let RowBody::Text(block) = row.body() else {
        unreachable!()
    };
    let BlockKind::Code { lang, .. } = &block.kind else {
        unreachable!()
    };
    assert!(!painted.has_text(lang), "{:?}", painted.texts());
    // the box is as wide as its longest line plus 12 points on each side,
    // not the column
    assert!(
        painted
            .back
            .iter()
            .any(|q| q.rect().w > 24.0 && q.rect().w < 600.0 && q.corner_radius() > 0.0),
        "{:?}",
        painted.back.iter().map(Instance::rect).collect::<Vec<_>>()
    );
}

#[test]
fn a_split_preview_fence_has_one_width_and_square_joins() {
    use ev_desk::theme::{bleed, palette, slots};
    use ev_draw::color::{Paint, PaletteIndex};

    let mut bench = Bench::new();
    bench.prepare.document = true;
    let source = format!(
        "```rust\n// The first chunk has a wider line\n{}x\n```\n",
        "x\n".repeat(79),
    );
    let width = 400.0;
    let rows = painted_rows(&markdown(&source, Role::Answer), &bench, width);
    assert_eq!(rows.len(), 3);
    let (left, measure) = bench.prepare.column(width);
    let slot = slots::PREVIEW_CODE_BG;
    for dark in [false, true] {
        assert_eq!(palette(dark).get(PaletteIndex(slot)).a, 255);
    }
    for (index, (_, row)) in rows.iter().enumerate() {
        assert_eq!(row.back.len(), 1);
        let quad = row.back[0];
        let rect = quad.rect();
        assert_eq!(quad.fill_paint(), Paint::indexed(slot));
        assert!((rect.x - (left - bleed::READING)).abs() < 0.01);
        assert!((rect.w - (measure + bleed::READING)).abs() < 0.01);
        let top = if index == 0 { 8.0 } else { 0.0 };
        let bottom = if index == 2 { 8.0 } else { 0.0 };
        assert!((quad.end_radius(true) - top).abs() < 0.01);
        assert!((quad.end_radius(false) - bottom).abs() < 0.01);
        if index > 0 {
            assert!(rect.y.abs() < 0.01);
        }
        if index < 2 {
            assert!((rect.y + rect.h - row.height).abs() < 0.01);
        }
    }
}

#[test]
fn a_call_is_an_18_point_line_with_icons_in_the_gutter_of_its_level() {
    let bench = Bench::new();
    let nested = find(|r| matches!(r.body(), RowBody::Tool(_)) && r.nesting() == 2);
    let painted = bench.paint(&nested, 780.0, 1.0);
    // one label line, with the 4 of a group's rows above it
    assert!((content(&nested, &painted) - 18.0).abs() < 0.01);
    // the call's one glyph is its kind icon, 16 points, centered in the
    // 24 point gutter of its level: one level (24) in from the column's
    // edge (48) for a call in a group, so 4 points into the gutter; no
    // chevron beside it
    let icons: Vec<(f32, f32)> = painted
        .fore
        .iter()
        .filter(|i| i.glyph_slot().is_some() && i.rect().w >= 10.0)
        .map(|i| (i.rect().x, i.rect().w))
        .collect();
    assert_eq!(
        icons,
        [(48.0 + 24.0 + 4.0, 16.0)],
        "one glyph in the gutter"
    );
    // no rule hangs beside the rows: the indentation carries the structure
    assert!(
        painted.back.iter().all(|q| q.rect().w > 2.0),
        "{:?}",
        painted.back.iter().map(Instance::rect).collect::<Vec<_>>()
    );
    let top = find(|r| matches!(r.body(), RowBody::Tool(_)) && r.nesting() == 1 && !r.open());
    // a lone call is one line too: the gaps around it are the rows'
    let lone = bench.paint(&top, 780.0, 1.0);
    assert!((content(&top, &lone) - 18.0).abs() < 0.01);
}

/// Whether `text` is a duration: `4.2s`, `2m 5s`, `40ms`.
fn took(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_digit())
        && text
            .chars()
            .all(|c| c.is_ascii_digit() || " .hms".contains(c))
}

#[test]
fn a_tool_line_shows_its_verb_hint_reason_and_facts() {
    let bench = Bench::new();
    let row = find(
        |r| matches!(r.body(), RowBody::Tool(t) if t.state == ToolState::Failed && t.reason.is_some() && t.duration_ms.is_some_and(|ms| ms >= 1000)),
    );
    let painted = bench.paint(&row, 1200.0, 1.0);
    let RowBody::Tool(line) = row.body() else {
        unreachable!()
    };
    let texts = painted.texts();
    assert!(texts.iter().any(|t| t.contains(&*line.verb)), "{texts:?}");
    let reason = line.reason.as_deref().expect("reason");
    let head: String = reason.chars().take(6).collect();
    assert!(painted.has_text(&head), "{head} in {texts:?}");
    let timed = |texts: &[String]| texts.iter().any(|t| took(t));
    assert!(timed(&texts), "{texts:?}");
    // a call that took no time worth reading does not say so
    let quick = find(|r| {
        matches!(r.body(), RowBody::Tool(t) if t.duration_ms.is_some_and(|ms| ms < 1000)
            && t.tests.is_none())
    });
    let texts = bench.paint(&quick, 1200.0, 1.0).texts();
    assert!(!timed(&texts), "{texts:?}");
    // a call with detail folds on click; its hint is cut with an ellipsis
    // when the width is short
    let folding = find(|r| matches!(r.body(), RowBody::Tool(_)) && r.foldable());
    assert!(bench.paint(&folding, 780.0, 1.0).can_hit(Hit::Fold));
    let long = find(|r| matches!(r.body(), RowBody::Tool(t) if t.hint.chars().count() > 60));
    let narrow = bench.paint(&long, 360.0, 1.0);
    assert!(narrow.has_text("\u{2026}"), "{:?}", narrow.texts());
    assert!((narrow.height - bench.paint(&long, 1600.0, 1.0).height).abs() < 0.5);
}

#[test]
fn a_long_result_offers_the_full_output_and_joined_chunks_have_one_block() {
    let bench = Bench::new();
    let preview = find(
        |r| matches!(r.body(), RowBody::Output(o) if o.preview && o.lines >= 15 && o.kind == OutputKind::Result),
    );
    let painted = bench.paint(&preview, 780.0, 1.0);
    assert!(
        painted.has_text("Show full output"),
        "{:?}",
        painted.texts()
    );
    assert!(painted.can_hit(Hit::ShowMore));
    // a short result has no affordance
    let short = find(|r| matches!(r.body(), RowBody::Output(o) if o.preview && o.lines < 15));
    let painted = bench.paint(&short, 780.0, 1.0);
    assert!(!painted.has_text("Show full output"));
    assert!(!painted.can_hit(Hit::ShowMore));
}

#[test]
fn a_result_has_no_rule_and_no_fill() {
    let bench = Bench::new();
    let row = find(|r| matches!(r.body(), RowBody::Output(o) if o.preview && o.lines >= 15));
    let painted = bench.paint(&row, 780.0, 1.0);
    assert!(
        painted.back.is_empty(),
        "no rule and no filled block: {:?}",
        painted.back.iter().map(Instance::rect).collect::<Vec<_>>()
    );
}

#[test]
fn a_diff_has_20_point_tinted_lines_with_bars_and_no_path_header() {
    let bench = Bench::new();
    let row = find(
        |r| matches!(r.body(), RowBody::Diff(d) if !d.more && d.hidden == 0 && d.lines.iter().any(|l| l.kind == DiffKind::Added)),
    );
    let painted = bench.paint(&row, 780.0, 1.0);
    let RowBody::Diff(chunk) = row.body() else {
        unreachable!()
    };
    // the old diff has no path row: the call's line names the file
    assert!(!painted.can_hit(Hit::OpenFile));
    assert!(!painted.has_text(&chunk.path[chunk.path.len().saturating_sub(10)..]));
    let tints = painted
        .back
        .iter()
        .filter(|q| (q.rect().h - 20.0).abs() < 0.1 && q.rect().w > 500.0)
        .count();
    let changed = chunk
        .lines
        .iter()
        .filter(|l| matches!(l.kind, DiffKind::Added | DiffKind::Removed))
        .count();
    assert_eq!(tints, changed, "one band per added or removed line");
    // the signs of the changed lines are in the gutter
    assert!(
        painted
            .texts()
            .iter()
            .any(|t| t.contains('+') || t.contains('-')),
        "{:?}",
        painted.texts()
    );
}

#[test]
fn the_changed_words_of_a_line_pair_sit_on_a_stronger_tint() {
    use ev_live::row::model::{DiffChunk, DiffLine, DiffMark};
    let bench = Bench::new();
    let texts = ["let a = 1;", "let a = 22;", "same"];
    let kinds = [DiffKind::Removed, DiffKind::Added, DiffKind::Context];
    let mut text = String::new();
    let mut lines = Vec::new();
    for (t, kind) in texts.iter().zip(kinds) {
        let start = u32::try_from(text.len()).expect("small");
        text.push_str(t);
        lines.push(DiffLine {
            kind,
            old: 1,
            new: 1,
            range: start..u32::try_from(text.len()).expect("small"),
        });
    }
    let chunk = DiffChunk {
        path: "a.rs".into(),
        text: text.into(),
        lines: lines.into(),
        marks: vec![
            DiffMark {
                line: 0,
                range: 8..9,
            },
            DiffMark {
                line: 1,
                range: 8..10,
            },
        ]
        .into(),
        ..DiffChunk::default()
    };
    let row = FeedRow::standalone(
        ev_live::Row {
            id: ev_live::RowId(1),
            rev: 1,
            depth: 1,
            fold: Fold::None,
            body: Arc::new(RowBody::Diff(chunk)),
        },
        false,
        false,
        ev_desk::feed::model::Next::Other,
    );
    let painted = bench.paint(&row, 780.0, 1.0);
    let words: Vec<_> = painted
        .back
        .iter()
        .filter(|q| (q.rect().h - 20.0).abs() < 0.1 && (5.0..100.0).contains(&q.rect().w))
        .map(Instance::rect)
        .collect();
    // one rectangle per marked line, as wide as the words: 1 and 2 columns
    // of 7.2 points, starting 8 columns into the code
    assert_eq!(words.len(), 2, "{words:?}");
    assert!((words[0].w * 2.0 - words[1].w).abs() < 0.5, "{words:?}");
    assert!((words[0].x - words[1].x).abs() < 0.01);
    // each lies on the tint of its own line
    assert!(words[1].y > words[0].y);
}

#[test]
fn a_long_diff_shows_ten_lines_and_says_how_many_it_hides() {
    let bench = Bench::new();
    let row = find(|r| matches!(r.body(), RowBody::Diff(d) if !d.more && d.hidden > 0));
    let RowBody::Diff(chunk) = row.body() else {
        unreachable!()
    };
    // folded by default: the old viewer's ten lines and its control
    assert!(!row.open());
    let closed = bench.paint(&row, 780.0, 1.0);
    let words = format!("Show {} more lines", chunk.hidden);
    assert!(closed.has_text(&words), "{:?}", closed.texts());
    assert!(closed.can_hit(Hit::ShowMore));
    // opened it shows every line and no control
    let (_, list) = fixtures()
        .into_iter()
        .find(|(_, l)| (0..l.len()).any(|i| l.get(i).is_some_and(|r| r.row_id() == row.row_id())))
        .expect("its list");
    let list = opened(&list, &row);
    let at = (0..list.len())
        .find(|&i| list.get(i).is_some_and(|r| r.row_id() == row.row_id()))
        .expect("its row");
    let full = bench.paint(&list.get(at).expect("the row"), 780.0, 1.0);
    assert!(!full.has_text("more lines"), "{:?}", full.texts());
    let line = 20.0;
    let cut = f32::from(u16::try_from(chunk.lines.len() - 10).expect("a chunk"));
    // the closed block trades the lines it hides for the control: 4 and
    // an 18 point line
    assert!(
        (full.height - closed.height - (cut * line - 22.0)).abs() < 0.5,
        "{} vs {}",
        full.height,
        closed.height
    );
}

#[test]
fn a_group_header_shows_its_label_failures_and_folds() {
    let bench = Bench::new();
    let row = find(|r| matches!(r.body(), RowBody::Group(g) if g.failed > 0));
    let painted = bench.paint(&row, 900.0, 1.0);
    let RowBody::Group(head) = row.body() else {
        unreachable!()
    };
    assert!(painted.has_text(&head.label), "{:?}", painted.texts());
    assert!(painted.has_text("failed"), "{:?}", painted.texts());
    assert!(painted.can_hit(Hit::Fold));
    // a quiet line as on iOS, like the lone calls beside it: no frame
    assert!(
        painted.back.iter().all(|i| i.border_width() == 0.0),
        "no boxed header"
    );
}

#[test]
fn nested_rows_indent_one_level_and_carry_no_guide() {
    let bench = Bench::new();
    let nested = find(|r| r.nesting() >= 2 && matches!(r.body(), RowBody::Tool(_)));
    let top = find(|r| r.nesting() == 1 && matches!(r.body(), RowBody::Tool(_)));
    let (a, b) = (
        bench.paint(&nested, 780.0, 1.0),
        bench.paint(&top, 780.0, 1.0),
    );
    let guide = |p: &Painted| {
        p.back
            .iter()
            .any(|q| (q.rect().w - 1.0).abs() < 0.01 && q.rect().h >= p.height - 0.5)
    };
    assert!(!guide(&a) && !guide(&b));
    let x = |p: &Painted| {
        p.chunk
            .texts()
            .iter()
            .map(|t| t.origin.x)
            .fold(f32::MAX, f32::min)
    };
    assert!(x(&a) > x(&b));
}

#[test]
fn approvals_and_questions_show_the_request_and_then_the_outcome() {
    let bench = Bench::new();
    let approval = find(|r| matches!(r.body(), RowBody::Approval(_)));
    let painted = bench.paint(&approval, 780.0, 1.0);
    let RowBody::Approval(a) = approval.body() else {
        unreachable!()
    };
    assert!(painted.has_text(&a.tool));
    assert!(
        painted.has_text("Approved")
            || painted.has_text("Denied")
            || painted.has_text("Requested approval")
    );
    let (list, at) = fixtures()
        .into_iter()
        .find_map(|(_, list)| {
            let at = (0..list.len()).find(|&at| {
                matches!(list.get(at).expect("row").body(),
            RowBody::Question(q) if q.state == ev_live::row::model::QuestionState::Answered)
            })?;
            Some((list, at))
        })
        .expect("answered fixture");
    let answered = list.get(at).expect("answered row");
    let painted = bench.paint(&answered, 780.0, 1.0);
    assert!(painted.has_text("Asked"), "{:?}", painted.texts());
    assert!(answered.open() && answered.foldable());
    let expanded = opened(&list, &answered)
        .get(at)
        .expect("explicitly opened answer");
    let painted = bench.paint(&expanded, 780.0, 1.0);
    let RowBody::Question(q) = expanded.body() else {
        unreachable!()
    };
    for query in &q.queries {
        assert!(painted.has_text(&query.question));
        assert!(painted.has_text(if query.answer.is_empty() {
            "No answer"
        } else {
            &query.answer
        }));
    }
}

/// Estimate the words actually painted, not the hidden URL in a question.
#[test]
fn answered_question_estimates_the_displayed_words() {
    let answered = |words: &str| {
        let fixture = include_str!("../../../ev-protocol/tests/fixtures/question.jsonl");
        let mut folder = Folder::new(Arc::from("s"));
        folder.apply(fixture.lines().map(|line| {
            let mut event: serde_json::Value = serde_json::from_str(line).unwrap();
            if event["seq"] == 5 {
                event["message"]["tool_calls"][0]["arguments"]["questions"][0]["question"] =
                    serde_json::json!(words);
            } else if event["seq"] == 6 {
                event["question"]["questions"][0]["question"] = serde_json::json!(words);
            }
            Signal::Event(Box::new(serde_json::from_value(event).unwrap()))
        }));
        let list = FeedList::new(
            folder.snapshot(Duration::ZERO).rows,
            Arc::new(Folds::default()),
        );
        let at = (0..list.len())
            .find(|&at| matches!(list.get(at).unwrap().body(), RowBody::Question(q) if q.state == ev_live::row::QuestionState::Answered))
            .expect("answered question");
        let row = list.get(at).unwrap();
        opened(&list, &row).get(at).unwrap()
    };
    let plain = answered("See report?");
    let linked = answered(&format!(
        "See [report](https://example.com/{})?",
        "a".repeat(300)
    ));
    assert!(ev_desk::feed::copy::row_text(linked.body()).contains("https://example.com/"));
    let bench = Bench::new();
    for width in [320.0, 780.0] {
        let direct = bench.paint(&plain, width, 2.0);
        let formatted = bench.paint(&linked, width, 2.0);
        assert!(formatted.has_text("See report?"));
        assert_eq!(formatted.texts(), direct.texts());
        assert_eq!(formatted.height, direct.height);
        assert_eq!(
            bench.estimate(&linked, width),
            bench.estimate(&plain, width),
            "the URL is not painted at width {width}"
        );
    }
}

#[test]
fn a_plan_has_a_kind_icon_left_and_disclosure_right() {
    let bench = Bench::new();
    let plan = find(|r| matches!(r.body(), RowBody::Plan(_)));
    for width in [320.0, 780.0] {
        let drawn = bench.paint(&plan, width, 1.0);
        let icons = drawn.fore.iter().filter(|i| i.glyph_slot().is_some());
        assert!(
            icons.clone().any(|i| {
                let rect = i.rect();
                rect.x < 100.0 && (rect.w - 16.0).abs() < 0.01
            }),
            "the checklist icon is in the leading gutter at width {width}"
        );
        assert!(
            icons.clone().any(|i| {
                let rect = i.rect();
                rect.x > width - 70.0 && (rect.w - 12.0).abs() < 0.01
            }),
            "the disclosure is next to progress at width {width}"
        );
        assert!(drawn.can_hit(Hit::Fold));
    }
}

#[test]
fn plans_tests_children_notes_and_the_setup_line_paint() {
    let bench = Bench::new();
    let plan = find(|r| matches!(r.body(), RowBody::Plan(_)));
    let closed = bench.paint(&plan, 780.0, 1.0);
    let RowBody::Plan(plan) = plan.body() else {
        unreachable!()
    };
    let progress = format!("{}/{}", plan.done, plan.steps.len());
    assert_eq!(
        closed.ink_of(&progress),
        Some(ev_draw::color::Paint::indexed(ev_ui::slot::TEXT_DIM))
    );
    let tests = find(|r| matches!(r.body(), RowBody::Tests(_)));
    assert!(bench.paint(&tests, 780.0, 1.0).has_text("Ran"));
    let case = find(
        |r| matches!(r.body(), RowBody::TestCase(c) if c.status == ev_live::row::model::CaseStatus::Fail && !c.message.is_empty()),
    );
    let painted = bench.paint(&case, 780.0, 1.0);
    let RowBody::TestCase(failing) = case.body() else {
        unreachable!()
    };
    assert!(painted.has_text(&failing.name), "{:?}", painted.texts());
    let message: String = failing.message.chars().take(8).collect();
    assert!(
        painted.has_text(&message),
        "{message}: {:?}",
        painted.texts()
    );
    let child = find(|r| matches!(r.body(), RowBody::Child(_)));
    let painted = bench.paint(&child, 780.0, 1.0);
    assert!(painted.has_text("Open") && painted.can_hit(Hit::OpenChild));
    let note = find(|r| matches!(r.body(), RowBody::Note(n) if n.kind == NoteKind::Close));
    assert!(bench.paint(&note, 780.0, 1.0).height > 10.0);
}

#[test]
fn the_same_row_at_the_same_width_is_the_same_chunk() {
    let bench = Bench::new();
    let row = find(|r| matches!(r.body(), RowBody::Text(_)));
    let (a, b) = (bench.paint(&row, 780.0, 1.0), bench.paint(&row, 780.0, 1.0));
    assert!((a.height - b.height).abs() < f32::EPSILON);
    assert_eq!(a.texts(), b.texts());
    assert_eq!(
        a.back.iter().map(Instance::rect).collect::<Vec<_>>(),
        b.back.iter().map(Instance::rect).collect::<Vec<_>>()
    );
}

/// `list` with the rows of `cuts` (id, kind) cut, all of one message
/// that starts at row 1; the last of them is the message's last.
fn cut(list: &FeedList, cuts: &[(u64, ev_desk::feed::clip::ClipKind)]) -> FeedList {
    let mut clips = ev_desk::feed::clip::Clips::default();
    for (n, &(id, kind)) in cuts.iter().enumerate() {
        clips.set(
            id,
            Some(ev_desk::feed::clip::Clip {
                kind,
                head: 1,
                last: n + 1 == cuts.len(),
                open_by_default: false,
            }),
        );
    }
    list.with_clips(Arc::new(clips))
}

#[test]
fn a_cut_prompt_paints_six_lines_and_show_more_and_an_open_one_ends_with_show_less() {
    use ev_desk::feed::clip::ClipKind;
    let bench = Bench::new();
    let text = (1..=12)
        .map(|n| format!("line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let blocks = ev_live::row::internals::plain(&text, Role::User).blocks;
    assert_eq!(blocks.len(), 1);
    let list = cut(
        &list_of(blocks),
        &[(
            1,
            ClipKind::Cut {
                lines: 6,
                hidden: 6,
            },
        )],
    );
    let closed = bench.paint(&list.get(0).expect("row"), 780.0, 1.0);
    assert!(closed.has_text("line 6"), "{:?}", closed.texts());
    assert!(
        !closed.has_text("line 7"),
        "only the first 6 lines: {:?}",
        closed.texts()
    );
    assert!(
        closed.has_text("Show more (6 lines)"),
        "{:?}",
        closed.texts()
    );
    assert!(closed.can_hit(Hit::Clip));
    let mut folds = Folds::default();
    folds.expanded.insert(1);
    let open = bench.paint(&list.with_folds(folds).get(0).expect("row"), 780.0, 1.0);
    assert!(open.has_text("line 12"), "{:?}", open.texts());
    assert!(open.has_text("Show less") && !open.has_text("Show more"));
    assert!(open.can_hit(Hit::Clip));
    assert!(open.height > closed.height, "the whole prompt is taller");
}

#[test]
fn a_cut_answer_says_view_more_under_the_cut_row_and_view_less_under_the_last() {
    use ev_desk::feed::clip::ClipKind;
    let bench = Bench::new();
    let list = markdown("one\n\ntwo\n\nthree", Role::Answer);
    assert_eq!(list.len(), 3);
    let list = cut(
        &list,
        &[
            (
                2,
                ClipKind::Cut {
                    lines: u32::MAX,
                    hidden: 0,
                },
            ),
            (3, ClipKind::Tail),
        ],
    );
    let closed = bench.paint(&list.get(1).expect("row"), 780.0, 1.0);
    assert!(closed.has_text("View more"), "{:?}", closed.texts());
    assert!(closed.can_hit(Hit::Clip));
    let mut folds = Folds::default();
    folds.expanded.insert(1);
    let open = list.with_folds(folds);
    let cut_row = bench.paint(&open.get(1).expect("row"), 780.0, 1.0);
    assert!(
        !cut_row.has_text("View") && !cut_row.can_hit(Hit::Clip),
        "not the last row"
    );
    let tail = bench.paint(&open.get(2).expect("row"), 780.0, 1.0);
    assert!(tail.has_text("View less"), "{:?}", tail.texts());
    assert!(tail.can_hit(Hit::Clip));
}

#[test]
fn a_turn_end_has_no_prompt_control_the_prompts_bar_has_it() {
    let bench = Bench::new();
    let row = find(|r| matches!(r.body(), RowBody::TurnEnd(_)));
    let painted = bench.paint(&row, 780.0, 1.0);
    assert!(!painted.has_text("Context"), "{:?}", painted.texts());
    assert!(!painted.can_hit(Hit::Context));
}

#[test]
fn a_folded_turn_is_one_18_point_row_with_a_plain_prompt_text_and_an_svg_chevron() {
    let bench = Bench::new();
    let row = folded(&find(|r| matches!(r.body(), RowBody::Turn(_)) && r.open()));
    let painted = bench.paint(&row, 780.0, 1.0);
    // one label line below the 16 a first row has (24 after a turn)
    assert!((content(&row, &painted) - 18.0).abs() < 0.01);
    // no boxes: the only quad is a state's dot
    assert!(
        painted.back.iter().all(|q| q.rect().h <= 6.0),
        "{:?}",
        painted.back.iter().map(Instance::rect).collect::<Vec<_>>()
    );
    // the chevron is a vector icon, not a text glyph
    assert!(!painted.has_text("\u{25BE}") && !painted.has_text("\u{25B8}"));
    assert!(
        painted
            .fore
            .iter()
            .any(|i| i.glyph_slot().is_some() && (i.rect().w - 12.0).abs() < 0.01),
        "a 12 point icon"
    );
}

#[test]
fn a_search_match_gets_a_run_background_and_the_current_one_changes_the_revision() {
    use ev_desk::feed::search::{Look, Match, MatchSet};
    use ev_ui::surface::Row as _;
    let bench = Bench::new();
    let list = markdown("find the needle in here and the other needle", Role::Answer);
    let plain = list.get(0).expect("row");
    let set = Arc::new(MatchSet::new(
        vec![
            Match {
                row: 1,
                index: 0,
                range: 9..15,
            },
            Match {
                row: 1,
                index: 0,
                range: 38..44,
            },
        ],
        false,
        &MatchSet::default(),
    ));
    let on_first = plain.clone().found_in(&Look {
        set: Arc::clone(&set),
        current: Some(0),
    });
    let on_second = plain.clone().found_in(&Look {
        set: Arc::clone(&set),
        current: Some(1),
    });
    let before = bench.paint(&plain, 780.0, 1.0);
    let after = bench.paint(&on_first, 780.0, 1.0);
    // two matches: two run backgrounds more, as tall as a line
    let quads = |p: &Painted| {
        p.back
            .iter()
            .filter(|q| q.rect().h >= 16.0 && q.rect().w < 200.0)
            .count()
    };
    assert_eq!(
        quads(&after),
        quads(&before) + 2,
        "{:?}",
        after.back.iter().map(Instance::rect).collect::<Vec<_>>()
    );
    assert_eq!(
        after.height, before.height,
        "a highlight does not change the layout"
    );
    // the row prepares again when the matches or the current one change
    assert_ne!(plain.rev(), on_first.rev());
    assert_ne!(on_first.rev(), on_second.rev());
}

fn approval_row(effect: &str, subject: &str, decision: ev_live::row::model::Decision) -> FeedRow {
    approval_open(effect, subject, decision, false)
}

fn approval_open(
    effect: &str,
    subject: &str,
    decision: ev_live::row::model::Decision,
    open: bool,
) -> FeedRow {
    FeedRow::standalone(
        ev_live::Row {
            id: ev_live::RowId(1),
            rev: 1,
            depth: 1,
            fold: Fold::None,
            body: Arc::new(RowBody::Approval(ev_live::row::model::ApprovalRow {
                tool: "shell".into(),
                effect: effect.into(),
                call_id: "c1".into(),
                call: None,
                subject: subject.into(),
                required: false,
                decision,
                reason: "".into(),
            })),
        },
        open,
        false,
        ev_desk::feed::model::Next::Other,
    )
}

impl Painted {
    /// Where the first text that holds `needle` starts.
    fn origin_of(&self, needle: &str) -> Option<Point> {
        self.chunk
            .texts()
            .iter()
            .find(|t| {
                let text: String = t
                    .shaped
                    .glyphs()
                    .iter()
                    .filter_map(|g| char::from_u32(g.glyph))
                    .collect();
                text.contains(needle)
            })
            .map(|t| t.origin)
    }

    /// How many placed texts hold `needle`.
    fn count_of(&self, needle: &str) -> usize {
        self.texts().iter().filter(|t| t.contains(needle)).count()
    }
}

#[test]
fn a_waiting_approval_is_a_line_the_effect_and_two_buttons_approve_first() {
    use ev_live::row::model::Decision;
    let bench = Bench::new();
    let row = approval_row("run make test in /w", "make test", Decision::Pending);
    let painted = bench.paint(&row, 780.0, 1.0);
    // not a card: nothing is framed with a border
    assert!(
        painted.back.iter().all(|i| i.border_width() == 0.0),
        "no boxed card"
    );
    // the command shows once: the effect says it, so the subject does not
    // repeat it
    assert_eq!(painted.count_of("make test"), 1, "{:?}", painted.texts());
    assert!(painted.has_text("Requested approval"));
    let (approve, deny) = (
        painted.origin_of("Approve").expect("Approve"),
        painted.origin_of("Deny").expect("Deny"),
    );
    assert!(approve.x < deny.x && (approve.y - deny.y).abs() < 0.5);
    assert!(painted.can_hit(Hit::Decide(true)) && painted.can_hit(Hit::Decide(false)));
    // 18 for the line, 4 and 18 for the effect, 8, and a 28-point button
    // row (the control height every button has)
    assert!(
        (content(&row, &painted) - 76.0).abs() < 0.5,
        "{}",
        content(&row, &painted)
    );
    assert!(painted.height <= bench.estimate(&row, 780.0) + 20.0);
}

#[test]
fn a_subject_the_effect_does_not_say_follows_it_once() {
    use ev_live::row::model::Decision;
    let bench = Bench::new();
    let row = approval_row(
        "runs a command in the workspace",
        "cargo test -p ev-desk",
        Decision::Pending,
    );
    let painted = bench.paint(&row, 780.0, 1.0);
    assert_eq!(painted.count_of("cargo test -p ev-desk"), 1);
    assert_eq!(painted.count_of("runs a command"), 1);
}

#[test]
fn a_long_effect_shows_four_lines_and_a_link_for_the_rest() {
    use ev_live::row::model::Decision;
    let bench = Bench::new();
    let effect = (1..=20)
        .map(|n| format!("echo line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let row = approval_row(&effect, "", Decision::Pending);
    let folded = bench.paint(&row, 780.0, 1.0);
    assert!(
        folded.has_text("Show all (16 more lines)"),
        "{:?}",
        folded.texts()
    );
    assert!(folded.has_text("echo line 4") && !folded.has_text("echo line 5"));
    assert!(folded.can_hit(Hit::Fold));
    let open = approval_open(&effect, "", Decision::Pending, true);
    let all = bench.paint(&open, 780.0, 1.0);
    assert!(all.has_text("echo line 20") && all.has_text("Show less"));
    assert!(all.has_text("Approve"), "the buttons stay under it");
}

#[test]
fn a_note_under_the_buttons_says_what_answering_asks() {
    use ev_live::row::model::Decision;
    let bench = Bench::new();
    let row = approval_row("run ls in /w", "ls", Decision::Pending)
        .with_note("Answering takes control from another viewer\nSending");
    let painted = bench.paint(&row, 780.0, 1.0);
    assert!(painted.has_text("Answering takes control from another viewer"));
    assert!(painted.has_text("Sending"));
}

#[test]
fn a_decided_approval_is_one_18_point_line() {
    use ev_live::row::model::Decision;
    let bench = Bench::new();
    for (decision, word) in [
        (Decision::Approved, "Approved"),
        (Decision::Denied, "Denied"),
    ] {
        let row = approval_row("run ls in /w\nand more", "ls", decision);
        let painted = bench.paint(&row, 780.0, 1.0);
        assert!((content(&row, &painted) - 18.0).abs() < 0.5);
        assert!(painted.has_text(word));
        assert!(
            painted.has_text("shell \u{b7} run ls in /w ..."),
            "{:?}",
            painted.texts()
        );
        assert!(!painted.can_hit(Hit::Decide(true)));
    }
}

// ---- merged shell surfaces ----

/// The list of the fixture `name`.
fn fixture(name: &str) -> FeedList {
    fixtures()
        .into_iter()
        .find(|(n, _)| n == name)
        .unwrap_or_else(|| panic!("no fixture {name}"))
        .1
}

/// The row at `index` of `list`.
fn at(list: &FeedList, index: usize) -> FeedRow {
    list.get(index).expect("a row")
}

/// The index of the first row of `list` that `pick` likes.
fn index_of(list: &FeedList, pick: impl Fn(&FeedRow) -> bool) -> usize {
    (0..list.len())
        .find(|&i| pick(&at(list, i)))
        .expect("a row matches")
}

#[test]
fn shell_activity_paints_completion_and_warning_ahead_of_optional_metadata() {
    use ev_desk::staged_feed::{FeedWorld, journal};
    use ev_ui::surface::Row as _;

    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(
        journal(FeedWorld::ShellActivity)
            .text()
            .lines()
            .map(|line| Signal::Event(Box::new(serde_json::from_str::<Event>(line).unwrap()))),
    );
    let list = FeedList::new(
        folder.snapshot(Duration::ZERO).rows,
        Arc::new(Folds::default()),
    );
    let row = at(
        &list,
        index_of(
            &list,
            |r| matches!(r.body(), RowBody::Tool(t) if t.process.is_some()),
        ),
    );
    let bench = Bench::new();
    for width in [330.0, 900.0] {
        let painted = bench.paint(&row, width, 1.0);
        assert!(painted.has_text("Completed"), "{:?}", painted.texts());
        assert!(painted.has_text("Check output"), "{:?}", painted.texts());
        assert_eq!(
            painted.has_text("8.2s"),
            width > 330.0,
            "{:?}",
            painted.texts()
        );
        for place in painted.chunk.texts() {
            assert!(place.origin.x >= 0.0 && place.origin.x + place.lines.size.w <= width);
        }
    }
    let group = at(
        &list,
        index_of(&list, |r| matches!(r.body(), RowBody::Group(_))),
    );
    let mail = at(
        &list,
        index_of(&list, |r| matches!(r.body(), RowBody::Note(_))),
    );
    assert_eq!(mail.depth(), group.depth() + 1);
    assert_eq!(
        mail.depth(),
        row.depth(),
        "mail is a sibling of the command"
    );
    let painted = bench.paint(&mail, 900.0, 1.0);
    assert!(painted.has_text("Mail from session bbbbbbbbbbbb"));
    assert!(!painted.has_text("The dependency checks passed."));
    assert!(painted.can_hit(Hit::Fold));
    let folds = Folds::default()
        .with(mail.fold_key(), mail.default_fold(), true)
        .expect("expand mail");
    let opened = at(
        &list.with_folds(folds),
        index_of(&list, |r| matches!(r.body(), RowBody::Note(_))),
    );
    assert!(
        bench
            .paint(&opened, 900.0, 1.0)
            .has_text("The dependency checks passed.")
    );

    let head = index_of(&list, |r| matches!(r.body(), RowBody::Originals(_)));
    assert!(
        bench
            .paint(&at(&list, head), 900.0, 1.0)
            .has_text("43 observations · 10 older not shown")
    );
    assert!(
        bench
            .paint(&at(&list, head + 1), 900.0, 1.0)
            .has_text("Check output")
    );
    assert!(
        bench
            .paint(&at(&list, head + 2), 900.0, 1.0)
            .has_text("warning: unused variable")
    );
}

fn process_line(process: Option<ev_live::row::ProcessStatus>) -> ev_live::row::ToolLine {
    ev_live::row::ToolLine {
        name: "shell".into(),
        verb: "Ran".into(),
        hint: "cargo test".into(),
        path_hint_line: None,
        file_target: None,
        agent_targets: None,
        state: ToolState::Done,
        reason: Some("exit 101".into()),
        duration_ms: None,
        output_lines: None,
        added: 0,
        removed: 0,
        tests: None,
        process,
        process_has_reports: false,
        output_warning: false,
        recorded_edit: None,
    }
}

#[test]
fn calls_without_process_reports_show_their_status_at_the_right() {
    let bench = Bench::new();
    for (state, expected, ink) in [
        (ToolState::Running, "Running", ev_ui::slot::TEXT_DIM),
        (ToolState::Failed, "Failed", ev_desk::theme::slots::FAILED),
        (
            ToolState::Interrupted,
            "Interrupted",
            ev_desk::theme::slots::FAILED,
        ),
    ] {
        let mut line = process_line(None);
        line.name = "grep_files".into();
        line.verb = "Search".into();
        line.hint = "really long search preview · +10 more".into();
        line.state = state;
        line.reason = None;
        let row = FeedRow::standalone(
            ev_live::Row {
                id: ev_live::RowId(1),
                rev: 1,
                depth: 1,
                fold: Fold::Closed,
                body: Arc::new(RowBody::Tool(line)),
            },
            false,
            false,
            ev_desk::feed::model::Next::Other,
        );
        for width in [240.0, 840.0] {
            let painted = bench.paint(&row, width, 1.0);
            assert_eq!(
                painted.ink_of(expected),
                Some(ev_draw::color::Paint::indexed(ink)),
                "{width}: {:?}",
                painted.texts()
            );
            assert_eq!(
                painted
                    .texts()
                    .iter()
                    .filter(|label| label.as_str() == expected)
                    .count(),
                1
            );
        }
    }
}

#[test]
fn a_call_keeps_its_diagnostic_visible_without_overlapping_timing() {
    let bench = Bench::new();
    for (state, reason) in [
        (
            ToolState::Interrupted,
            "Worker stopped before reporting an outcome",
        ),
        (
            ToolState::Failed,
            "The worker could not open the requested workspace",
        ),
    ] {
        let mut line = process_line(None);
        line.name = "grep_files".into();
        line.verb = "Search all source files and generated documentation".into();
        line.hint = "API_VERSION".into();
        line.state = state;
        line.reason = Some(reason.into());
        line.duration_ms = Some(12_000);
        let row = FeedRow::standalone(
            ev_live::Row {
                id: ev_live::RowId(1),
                rev: 1,
                depth: 2,
                fold: Fold::None,
                body: Arc::new(RowBody::Tool(line)),
            },
            false,
            false,
            ev_desk::feed::model::Next::Other,
        );
        let wide = bench.paint(&row, 900.0, 1.0);
        assert!(
            wide.texts().iter().any(|text| text.contains(reason)),
            "{:?}",
            wide.texts()
        );
        for width in [230.0, 270.0, 340.0, 430.0] {
            let narrow = bench.paint(&row, width, 1.0);
            let mut spans: Vec<_> = narrow
                .chunk
                .texts()
                .iter()
                .map(|place| (place.origin.x, place.origin.x + place.lines.lines[0].width))
                .collect();
            spans.sort_by(|a, b| a.0.total_cmp(&b.0));
            assert!(
                spans.windows(2).all(|pair| pair[0].1 <= pair[1].0 + 0.1),
                "{width}: {:?}",
                narrow.texts()
            );
        }
    }
}

#[test]
fn a_skipped_call_does_not_look_completed_at_narrow_widths() {
    let bench = Bench::new();
    for hint in ["API_VERSION", "API_VERSION · +10 more"] {
        for reason in [Some("skipped for new input"), Some("  "), None] {
            let mut line = process_line(None);
            line.name = "grep_files".into();
            line.verb = "Search all source files and generated documentation".into();
            line.hint = hint.into();
            line.state = ToolState::Skipped;
            line.reason = reason.map(Into::into);
            line.duration_ms = Some(12_000);
            let row = FeedRow::standalone(
                ev_live::Row {
                    id: ev_live::RowId(1),
                    rev: 1,
                    depth: 2,
                    fold: Fold::None,
                    body: Arc::new(RowBody::Tool(line)),
                },
                false,
                false,
                ev_desk::feed::model::Next::Other,
            );
            for width in [230.0, 270.0, 900.0] {
                let painted = bench.paint(&row, width, 1.0);
                let texts = painted.texts();
                let status = texts
                    .iter()
                    .find(|label| label.starts_with("skipped") || label.as_str() == "Skipped");
                assert!(status.is_some(), "{width}: {texts:?}");
                if width.to_bits() == 900.0_f32.to_bits() && reason == Some("skipped for new input")
                {
                    assert_eq!(status.map(String::as_str), reason);
                }
                let mut spans: Vec<_> = painted
                    .chunk
                    .texts()
                    .iter()
                    .map(|place| (place.origin.x, place.origin.x + place.lines.lines[0].width))
                    .collect();
                spans.sort_by(|a, b| a.0.total_cmp(&b.0));
                assert!(
                    spans.windows(2).all(|pair| pair[0].1 <= pair[1].0 + 0.1),
                    "{width}: {texts:?}"
                );
            }
        }
    }
}

#[test]
fn a_completed_edit_drops_counts_that_would_overlap_its_verb() {
    let bench = Bench::new();
    let mut line = process_line(None);
    line.name = "edit_file".into();
    line.verb = "Edited".into();
    line.hint = "src/lib.rs".into();
    line.reason = None;
    line.added = 1_234_567_890;
    line.removed = 9_876_543_210;
    let row = FeedRow::standalone(
        ev_live::Row {
            id: ev_live::RowId(1),
            rev: 1,
            depth: 2,
            fold: Fold::None,
            body: Arc::new(RowBody::Tool(line)),
        },
        false,
        false,
        ev_desk::feed::model::Next::Other,
    );
    let narrow = bench.paint(&row, 230.0, 1.0);
    assert!(narrow.has_text("Edited"));
    assert!(!narrow.has_text("+1234567890"), "{:?}", narrow.texts());
    let wide = bench.paint(&row, 900.0, 1.0);
    assert!(wide.has_text("+1234567890"));
    assert!(wide.has_text("-9876543210"));
}

#[test]
fn a_process_surface_says_where_the_process_stands_unless_it_completed() {
    use ev_live::row::ProcessStatus;
    let bench = Bench::new();
    for (status, words) in [
        (ProcessStatus::Failed(101), "Failed \u{b7} exit 101"),
        (ProcessStatus::Running, "Running when last observed"),
        (ProcessStatus::NotReported, "Status not reported"),
        (ProcessStatus::Awaiting, "Awaiting observation"),
    ] {
        let row = FeedRow::standalone(
            ev_live::Row {
                id: ev_live::RowId(1),
                rev: 1,
                depth: 1,
                fold: Fold::Closed,
                body: Arc::new(RowBody::Tool(process_line(Some(status)))),
            },
            false,
            false,
            ev_desk::feed::model::Next::Other,
        );
        let painted = bench.paint(&row, 900.0, 1.0);
        let expected = if matches!(status, ProcessStatus::Failed(_)) {
            ev_desk::theme::slots::FAILED
        } else {
            ev_ui::slot::TEXT_DIM
        };
        assert_eq!(
            painted.ink_of(words),
            Some(ev_draw::color::Paint::indexed(expected)),
            "{words}: {:?}",
            painted.texts()
        );
    }
    // a failed surface does not say its exit twice
    let failed = FeedRow::standalone(
        ev_live::Row {
            id: ev_live::RowId(1),
            rev: 1,
            depth: 1,
            fold: Fold::Closed,
            body: Arc::new(RowBody::Tool(process_line(Some(ProcessStatus::Failed(
                101,
            ))))),
        },
        false,
        false,
        ev_desk::feed::model::Next::Other,
    );
    let texts = bench.paint(&failed, 900.0, 1.0).texts();
    assert_eq!(
        texts.iter().filter(|t| t.contains("exit 101")).count(),
        1,
        "{texts:?}"
    );
}

#[test]
fn narrowing_a_long_filename_does_not_hide_then_restore_its_line() {
    let filename = "deliberately_long_report:123_and_suffix.rs";
    let hint = format!("/src/{filename}:98765");
    let mut line = process_line(None);
    line.name = "read_file".into();
    line.verb = "Read".into();
    line.hint = hint.clone().into();
    line.path_hint_line = Some(98765);
    line.reason = None;
    let row = FeedRow::standalone(
        ev_live::Row {
            id: ev_live::RowId(1),
            rev: 1,
            depth: 0,
            fold: Fold::None,
            body: Arc::new(RowBody::Tool(line)),
        },
        false,
        false,
        ev_desk::feed::model::Next::Other,
    );
    let bench = Bench::new();
    let mut lost_at = None;
    let mut saw_shortened = false;
    for width in (160_u16..=700).rev().step_by(2) {
        let painted = bench.paint(&row, f32::from(width), 1.0);
        let texts = painted.texts();
        if width == 700 {
            assert!(texts.contains(&hint), "{texts:?}");
        }
        if let Some(label) = texts.iter().find(|label| label.ends_with(":98765")) {
            assert!(
                lost_at.is_none(),
                "line disappeared at {lost_at:?} and reappeared at {width}: {label}"
            );
            saw_shortened |= label.contains('…') && !label.contains(filename);
        } else {
            lost_at.get_or_insert(width);
        }
    }
    assert!(
        saw_shortened,
        "the filename should shorten before losing the line"
    );
}

#[test]
fn one_shot_process_activity_stays_inside_narrow_rows() {
    use ev_live::row::ProcessStatus;
    let bench = Bench::new();
    for (process, state, verb, label) in [
        (
            ProcessStatus::Running,
            ToolState::Background,
            "Started experiment:",
            "Running when last observed",
        ),
        (
            ProcessStatus::Awaiting,
            ToolState::Running,
            "Requested command",
            "Awaiting observation",
        ),
    ] {
        let mut line = process_line(Some(process));
        line.state = state;
        line.verb = verb.into();
        line.duration_ms = Some(12_000);
        let row = FeedRow::standalone(
            ev_live::Row {
                id: ev_live::RowId(1),
                rev: 1,
                depth: 2,
                fold: Fold::Closed,
                body: Arc::new(RowBody::Tool(line)),
            },
            false,
            false,
            ev_desk::feed::model::Next::Other,
        );
        let width = 216.0;
        let (left, content) = ev_desk::feed::paint::column(width);
        let narrow = bench.paint(&row, width, 1.0);
        assert!(narrow.has_text("…"), "{:?}", narrow.texts());
        assert!(!narrow.has_text("12s"));
        for place in narrow.chunk.texts() {
            let right = place.origin.x + place.lines.size.w;
            assert!(
                place.origin.x >= left && right <= left + content + 0.5,
                "right edge {right}: {:?}",
                narrow.texts()
            );
        }
        assert_eq!(
            bench.paint(&row, 440.0, 1.0).ink_of(label),
            Some(ev_draw::color::Paint::indexed(ev_ui::slot::TEXT_DIM))
        );
    }
}

#[test]
fn shell_activity_prioritizes_failure_and_interruption_at_narrow_widths() {
    use ev_live::row::ProcessStatus;
    let bench = Bench::new();
    for (process, state, expected) in [
        (
            ProcessStatus::Failed(101),
            ToolState::Failed,
            "Failed · exit 101",
        ),
        (
            ProcessStatus::Completed,
            ToolState::Interrupted,
            "Interrupted",
        ),
    ] {
        let mut line = process_line(Some(process));
        line.state = state;
        line.process_has_reports = true;
        line.output_warning = true;
        let row = FeedRow::standalone(
            ev_live::Row {
                id: ev_live::RowId(1),
                rev: 1,
                depth: 1,
                fold: Fold::Closed,
                body: Arc::new(RowBody::Tool(line)),
            },
            false,
            false,
            ev_desk::feed::model::Next::Other,
        );
        let narrow = bench.paint(&row, 270.0, 1.0);
        assert_eq!(
            narrow.ink_of(expected),
            Some(ev_draw::color::Paint::indexed(
                ev_desk::theme::slots::FAILED
            )),
            "{:?}",
            narrow.texts()
        );
        assert!(!narrow.has_text("Completed"));
        for place in narrow.chunk.texts() {
            assert!(place.origin.x >= 0.0 && place.origin.x + place.lines.size.w <= 270.0);
        }
        let wide = bench.paint(&row, 900.0, 1.0);
        assert!(wide.has_text("Check output"));
        assert!(!wide.has_text("Completed"));
    }
    // a clean one-shot that ended well needs no status at the right
    let completed = FeedRow::standalone(
        ev_live::Row {
            id: ev_live::RowId(1),
            rev: 1,
            depth: 1,
            fold: Fold::Closed,
            body: Arc::new(RowBody::Tool(process_line(Some(ProcessStatus::Completed)))),
        },
        false,
        false,
        ev_desk::feed::model::Next::Other,
    );
    let texts = bench.paint(&completed, 900.0, 1.0).texts();
    assert!(
        !texts
            .iter()
            .any(|t| t.contains("Completed") || t.contains("exit 101")),
        "{texts:?}"
    );
}

#[test]
fn a_terminal_preview_that_leaves_bytes_out_offers_them_in_the_products_words() {
    let bench = Bench::new();
    let list = fixture("continuous-shell");
    let preview = index_of(
        &list,
        |r| matches!(r.body(), RowBody::Output(o) if o.kind == OutputKind::Terminal && o.preview && o.remaining > 0),
    );
    let row = at(&list, preview);
    let RowBody::Output(chunk) = row.body() else {
        unreachable!()
    };
    assert_eq!(chunk.lines, 12, "the product previews 12 lines");
    let words = format!("Show more \u{b7} {} bytes hidden", chunk.remaining);
    assert_eq!(
        row.default_fold(),
        Fold::Closed,
        "the rest of the kept output is hidden until asked"
    );
    let closed = bench.paint(&row, 900.0, 1.0);
    assert!(closed.has_text(&words), "{:?}", closed.texts());
    assert!(closed.can_hit(Hit::ShowMore));
    // open: the preview and the kept output join, and the last says so
    let list = opened(&list, &row);
    let open = at(&list, preview);
    assert!(open.open());
    assert!(!bench.paint(&open, 900.0, 1.0).has_text(&words));
    let tail = at(&list, preview + 1);
    assert!(matches!(tail.body(), RowBody::Output(o) if o.more));
    assert!(bench.paint(&tail, 900.0, 1.0).has_text("Show less"));
}

#[test]
fn the_command_the_output_and_the_omitted_note_of_a_surface_paint_as_blocks() {
    use ev_live::row::model::OutputChunk;
    let bench = Bench::new();
    let list = fixture("continuous-shell");
    let command = at(
        &list,
        index_of(
            &list,
            |r| matches!(r.body(), RowBody::Output(o) if o.kind == OutputKind::Command),
        ),
    );
    let RowBody::Output(chunk) = command.body() else {
        unreachable!()
    };
    assert!(bench.paint(&command, 900.0, 1.0).has_text(chunk.text()));
    // output that starts after earlier output says so
    let omitted = FeedRow::standalone(
        ev_live::Row {
            id: ev_live::RowId(9),
            rev: 1,
            depth: 2,
            fold: Fold::None,
            body: Arc::new(RowBody::Output(OutputChunk {
                kind: OutputKind::Omitted,
                source: "".into(),
                range: 0..0,
                first_line: 1,
                lines: 0,
                preview: true,
                more: false,
                remaining: 0,
            })),
        },
        false,
        false,
        ev_desk::feed::model::Next::Other,
    );
    let painted = bench.paint(&omitted, 900.0, 1.0);
    assert_eq!(
        painted.ink_of("Earlier output omitted"),
        Some(ev_draw::color::Paint::indexed(ev_ui::slot::TEXT_DIM)),
        "{:?}",
        painted.texts()
    );
    assert!(painted.height > 20.0);
}

#[test]
fn original_observations_are_a_folded_group_of_the_calls_that_reported() {
    let bench = Bench::new();
    let list = fixture("continuous-shell");
    let head = index_of(&list, |r| matches!(r.body(), RowBody::Originals(_)));
    let row = at(&list, head);
    let RowBody::Originals(originals) = row.body() else {
        unreachable!()
    };
    assert_eq!(row.default_fold(), Fold::Closed, "folded to start");
    let painted = bench.paint(&row, 900.0, 1.0);
    assert!(painted.has_text("Original observations"));
    assert!(
        painted.has_text(&format!("{} observations", originals.count)),
        "{:?}",
        painted.texts()
    );
    assert!(painted.can_hit(Hit::Fold));
    // the calls are rows one level deeper, which the surface hides while
    // the head is closed
    let next = at(&list, head + 1);
    assert!(matches!(next.body(), RowBody::Tool(_)));
    assert_eq!(next.nesting(), row.nesting() + 1);
}

#[test]
fn a_group_starts_open_or_closed_as_the_data_plane_says_for_the_compact_setting() {
    let list = fixture("continuous-shell");
    let group = index_of(&list, |r| matches!(r.body(), RowBody::Group(_)));
    let row = at(&list, group);
    let RowBody::Group(head) = row.body() else {
        unreachable!()
    };
    assert_eq!(
        (head.compact_on, head.compact_off),
        (Fold::Closed, Fold::Open)
    );
    assert_eq!(row.default_fold(), head.compact_off);
    let compact = list.with_compact(true);
    assert_eq!(at(&compact, group).default_fold(), head.compact_on);
    assert_eq!(compact.fold_at(group).map(|f| f.open), Some(false));
}

// ---- attachments ----

fn attachments_row(items: Vec<ev_live::row::model::AttachmentRef>) -> FeedRow {
    FeedRow::standalone(
        ev_live::Row {
            id: ev_live::RowId(5),
            rev: 1,
            depth: 1,
            fold: Fold::None,
            body: Arc::new(RowBody::Attachments(ev_live::row::model::AttachmentsRow {
                opens: false,
                journal_seq: None,
                source: None,
                items: items.into(),
            })),
        },
        false,
        false,
        ev_desk::feed::model::Next::Other,
    )
}

fn attachment(
    name: &str,
    mime: &str,
    size: u64,
    (width, height): (u32, u32),
) -> ev_live::row::model::AttachmentRef {
    ev_live::row::model::AttachmentRef {
        name: name.into(),
        mime: mime.into(),
        size,
        width,
        height,
        blob: format!("{name:0>64}").into(),
    }
}

#[test]
fn images_are_thumbnails_of_the_size_the_metadata_gives_and_other_files_are_chips() {
    let mut bench = Bench::new();
    let held = image_fetch::Hold::new(&mut bench);
    let row = attachments_row(vec![
        attachment("one.png", "image/png", 20_480, (640, 480)),
        attachment("two.png", "image/png", 9_100, (3000, 100)),
        attachment("notes.txt", "text/plain", 1_536, (0, 0)),
        attachment("tiny.png", "image/png", 90, (40, 30)),
    ]);
    let painted = bench.paint(&row, 900.0, 2.0);
    let sizes: Vec<(f32, f32)> = painted
        .chunk
        .images()
        .iter()
        .map(|d| (d.rect.w, d.rect.h))
        .collect();
    assert_eq!(sizes.len(), 3, "a draw for each image, none for the chip");
    assert!((sizes[0].0 - 80.0 * 640.0 / 480.0).abs() < 0.01 && (sizes[0].1 - 80.0).abs() < 0.01);
    assert_eq!(sizes[1], (240.0, 80.0), "a wide picture is cut at 240");
    assert_eq!(sizes[2], (40.0, 30.0), "a small one keeps its own size");
    // the chip says what the file is and how big
    assert!(
        painted.has_text("notes.txt \u{b7} 1 KB"),
        "{:?}",
        painted.texts()
    );
    // each thumbnail opens the preview; the chip opens nothing
    assert!(painted.can_hit(Hit::Preview(0)));
    assert!(painted.can_hit(Hit::Preview(1)));
    assert!(!painted.can_hit(Hit::Preview(2)));
    assert!(painted.can_hit(Hit::Preview(3)));
    // the row's height is the guess's height
    let guess = bench.estimate(&row, 900.0);
    assert!(
        (painted.height - guess).abs() < 1.0,
        "{} vs {guess}",
        painted.height
    );
    held.finish(&bench);
}

#[test]
fn thumbnails_wrap_to_the_next_line_when_the_column_is_full() {
    let mut bench = Bench::new();
    let held = image_fetch::Hold::new(&mut bench);
    let items: Vec<_> = (0..8)
        .map(|n| attachment(&format!("s{n}.png"), "image/png", 100, (640, 480)))
        .collect();
    let row = attachments_row(items);
    let wide = bench.paint(&row, 1600.0, 1.0);
    let narrow = bench.paint(&row, 400.0, 1.0);
    assert_eq!(wide.chunk.images().len(), 8);
    assert_eq!(narrow.chunk.images().len(), 8);
    assert!(
        narrow.height > wide.height + 80.0,
        "{} {}",
        narrow.height,
        wide.height
    );
    for d in narrow.chunk.images() {
        assert!(d.rect.x + d.rect.w <= 400.0, "{:?}", d.rect);
    }
    held.finish(&bench);
}

#[test]
fn an_image_that_cannot_load_says_so_in_its_place_once_the_store_has_failed_it() {
    use ev_desk::theme::{role, slots};
    use ev_draw::color::Paint;

    let mut bench = Bench::new();
    let held = image_fetch::Hold::new(&mut bench);
    let row = attachments_row(vec![attachment("gone.png", "image/png", 100, (640, 480))]);
    // the first paint holds a placeholder and the draw
    let first = bench.paint(&row, 900.0, 1.0);
    assert_eq!(first.chunk.images().len(), 1);
    // refusal follows the placeholder assertion, never racing it.
    held.finish(&bench);
    let failed = bench.paint(&row, 900.0, 1.0);
    assert!(
        failed.chunk.images().is_empty(),
        "nothing is drawn in its place"
    );
    assert_eq!(
        failed.ink_of("Image failed"),
        Some(Paint::indexed(role::TEXT))
    );
    let reason = failed
        .texts()
        .into_iter()
        .find(|text| text.starts_with("no blobs"))
        .expect("visible failure reason");
    assert_eq!(
        failed.ink_of(&reason),
        Some(Paint::indexed(role::TEXT_2)),
        "{:?}",
        failed.texts()
    );
    assert!(failed.back.iter().any(|i| {
        i.fill_paint() == Paint::indexed(slots::CODE_BG)
            && i.border_paint() == Paint::indexed(slots::FAILED)
            && i.border_width() > 0.0
    }));
    assert!(!failed.can_hit(Hit::Preview(0)));
}

// ---- diagrams, SVG pictures and images in answers ----

const FLOW: &str = "```mermaid\nflowchart LR\n  A[Start] --> B[Parse] --> C[Check]\n```\n";
const WIDE: &str = "```mermaid\nflowchart LR\n  A[First step] --> B[Second step] --> C[Third step] --> D[Fourth step] --> E[Fifth step] --> F[Sixth step] --> G[Seventh step]\n```\n";
const BROKEN: &str = "```mermaid\npie title Nothing\n  \"a\" : 1\n```\n";
const SVG: &str = "```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"200\" height=\"100\"><rect width=\"200\" height=\"100\" fill=\"#3366cc\"/></svg>\n```\n";

/// The only row of a one-block answer.
fn only(list: &FeedList) -> FeedRow {
    assert_eq!(list.len(), 1, "one block");
    at(list, 0)
}

/// Paints `row`, waits for the layout or raster the first paint started,
/// and paints it again.
fn settled(bench: &Bench, row: &FeedRow, width: f32) -> Painted {
    let _first = bench.paint(row, width, 2.0);
    assert!(
        bench
            .prepare
            .pictures
            .store()
            .wait_idle(std::time::Duration::from_secs(20)),
        "the worker finished"
    );
    bench.paint(row, width, 2.0)
}

#[test]
fn a_mermaid_diagram_guesses_a_height_then_draws_tiles_in_the_current_theme() {
    let bench = Bench::new();
    let row = only(&markdown(FLOW, Role::Answer));
    // the first paint does not know the layout: a panel and its label
    let first = bench.paint(&row, 780.0, 2.0);
    assert!(first.has_text("mermaid"));
    assert_eq!(first.chunk.images().len(), 0);
    let drawn = settled(&bench, &row, 780.0);
    // the ready header's words float over places the chunk keeps
    assert!(!drawn.has_text("mermaid") && !drawn.has_text("Source"));
    assert!(drawn.can_hit(Hit::Source));
    let tiles = drawn.chunk.images();
    assert_ne!(tiles.len(), 0, "the diagram is tiles");
    assert_ne!(
        drawn.height, first.height,
        "the real size replaced the guess"
    );
    // the tiles are of the dark theme (the default) with the light
    // theme's as what stands in until they are made
    bench.prepare.pictures.set_dark(false);
    let light = bench.paint(&row, 780.0, 2.0);
    assert_eq!(light.chunk.images().len(), tiles.len());
    assert_ne!(
        light.chunk.images()[0].key,
        tiles[0].key,
        "new keys for the new colors"
    );
    assert_eq!(
        light.chunk.images()[0].fallback,
        tiles[0].key,
        "the old tiles stand in until the new ones are ready"
    );
}

#[test]
fn the_source_switch_shows_the_fence_text_and_diagram_brings_the_drawing_back() {
    let bench = Bench::new();
    let row = only(&markdown(FLOW, Role::Answer));
    let drawing = settled(&bench, &row, 780.0);
    let source = bench.paint(&row.clone().showing_source(), 780.0, 2.0);
    assert!(source.has_text("flowchart LR"), "{:?}", source.texts());
    assert!(source.has_text("Diagram"), "the switch back");
    assert_eq!(source.chunk.images().len(), 0);
    assert!(source.can_hit(Hit::Source));
    assert!(!drawing.has_text("flowchart LR"));
}

#[test]
fn a_diagram_that_does_not_parse_shows_its_source_with_the_reason_under_it() {
    use ev_desk::theme::{role, slots};
    use ev_draw::color::Paint;

    let bench = Bench::new();
    let row = only(&markdown(BROKEN, Role::Answer));
    let painted = settled(&bench, &row, 780.0);
    assert!(
        painted.has_text("pie title Nothing"),
        "{:?}",
        painted.texts()
    );
    let reason = painted
        .texts()
        .into_iter()
        .find(|t| t.starts_with("mermaid: "))
        .unwrap_or_else(|| panic!("the reason: {:?}", painted.texts()));
    assert!(reason.to_lowercase().contains("pie"), "{reason}");
    assert_eq!(painted.ink_of(&reason), Some(Paint::indexed(role::TEXT_2)));
    assert!(painted.back.iter().any(|i| {
        i.fill_paint() == Paint::indexed(slots::CODE_BG)
            && i.border_paint() == Paint::indexed(slots::FAILED)
            && i.border_width() > 0.0
    }));
    assert_eq!(painted.chunk.images().len(), 0);
    assert_eq!(
        painted
            .chunk
            .texts()
            .iter()
            .filter(|t| t.selection_start == Some(0))
            .count(),
        1
    );
}

#[test]
fn ready_feed_mermaid_chrome_is_quiet_and_keeps_controls_separate() {
    // the diagram body's hit marker
    const BODY: u64 = ev_ui::LINK | (14 << 32);
    const EXPAND: u64 = ev_ui::LINK | (16 << 32);

    let bench = Bench::new();
    let row = only(&markdown(WIDE, Role::Answer));
    for width in [260.0, 420.0, 780.0] {
        let drawn = settled(&bench, &row, width);
        // the words float over the places only while the reader is there
        for words in ["mermaid", "Fit", "Source", "Expand", "Scroll sideways"] {
            assert!(!drawn.has_text(words), "{words} at {width}");
        }
        assert!(!drawn.back.iter().any(|i| i.border_width() > 0.0));
        let controls: Vec<_> = [Hit::Fit.id(), Hit::Source.id(), EXPAND]
            .into_iter()
            .map(|id| drawn.chunk.hit_rect(id).expect("conventional control"))
            .collect();
        let body = drawn.chunk.hit_rect(BODY).expect("diagram body");
        for (n, a) in controls.iter().enumerate() {
            assert!(a.w >= 24.0 && a.h >= 24.0, "{a:?}");
            assert!(a.x >= 0.0 && a.x + a.w <= width, "{a:?}");
            assert!(a.y + a.h <= body.y, "{a:?} above the body {body:?}");
            for b in &controls[n + 1..] {
                let overlap = a.intersect(*b);
                assert!(overlap.w <= 0.0 || overlap.h <= 0.0, "{a:?} overlaps {b:?}");
            }
        }
        // no footer: the row ends one inset below the drawing
        assert!(
            drawn.height - (body.y + body.h) <= 13.0,
            "{} after {body:?}",
            drawn.height
        );
    }
    let fits = settled(&bench, &only(&markdown(FLOW, Role::Answer)), 780.0);
    assert!(fits.can_hit(Hit::Fit) && fits.chunk.hit_rect(EXPAND).is_some());
}

#[test]
fn a_ready_preview_diagram_is_as_quiet_as_the_feeds() {
    const BODY: u64 = ev_ui::LINK | (14 << 32);
    const EXPAND: u64 = ev_ui::LINK | (16 << 32);
    const WIDTH: f32 = 500.0;
    const DIAGRAM: &str =
        "```mermaid\nflowchart LR\nA[Start] --> B[Parse] --> C[Check] --> D[Publish]\n```";

    let mut bench = Bench::new();
    let row = only(&markdown(DIAGRAM, Role::Answer));
    let feed = settled(&bench, &row, WIDTH);
    bench.prepare.document = true;
    let preview = settled(&bench, &row, WIDTH);
    for words in ["mermaid", "Source", "\u{2039}", "\u{203A}"] {
        assert!(!preview.has_text(words), "{words}");
    }
    assert!(!preview.back.iter().any(|i| i.border_width() > 0.0));
    assert_eq!(preview.back.len(), feed.back.len(), "no filled panel");
    let feed_body = feed.chunk.hit_rect(BODY).expect("feed body");
    assert_eq!((feed_body.x, feed_body.w), (48.0, 392.0));
    let body = preview.chunk.hit_rect(BODY).expect("preview body");
    assert_eq!((body.x, body.w), (20.0, 460.0));
    let content = preview.chunk.image_content().unwrap();
    let (native_w, native_h) = content
        .layout::<ev_raster::diagram::Diagram>()
        .unwrap()
        .size();
    assert!(native_w > feed_body.w && native_w <= body.w, "{native_w}");
    assert_eq!((content.size.w, content.size.h), (native_w, native_h));
    assert!(
        feed.height < preview.height,
        "more room means less downscaling"
    );
    for id in [Hit::Fit.id(), Hit::Source.id(), EXPAND] {
        let control = preview.chunk.hit_rect(id).expect("preview control");
        assert!(control.x >= body.x && control.x + control.w <= body.x + body.w);
        assert!(control.y + control.h <= body.y);
    }
    assert!((preview.height - bench.estimate(&row, WIDTH)).abs() <= 0.5);
    // whole tiles: presentation moves them under the body's clip
    assert_ne!(preview.chunk.images(), []);
    assert!(
        preview
            .chunk
            .images()
            .iter()
            .all(|tile| tile.src == ev_draw::geom::Rect::new(0.0, 0.0, 1.0, 1.0))
    );
}

#[test]
fn a_wide_diagram_scales_to_three_quarters_then_scrolls_sideways() {
    let bench = Bench::new();
    let row = only(&markdown(WIDE, Role::Answer));
    let wide = settled(&bench, &row, 420.0);
    let size = bench
        .prepare
        .pictures
        .laid_out_size(match row.body() {
            RowBody::Text(t) => &t.text,
            _ => unreachable!(),
        })
        .expect("laid out");
    // the panel is as tall as the diagram at 75 percent plus its header
    assert!(
        size.0 * 0.75 > 420.0 - 48.0,
        "the diagram is wider than the column"
    );
    let tiles = wide.chunk.images();
    assert_ne!(tiles.len(), 0);
    // retain the hidden geometry; feed presentation supplies the fixed clip
    // that gestures move the drawing under.
    assert!(tiles.iter().any(|tile| tile.rect.x + tile.rect.w > 420.0));
    assert!(
        tiles
            .iter()
            .all(|tile| tile.src == ev_draw::geom::Rect::new(0.0, 0.0, 1.0, 1.0))
    );
}

#[test]
fn an_svg_fence_is_a_picture_with_its_label_and_a_source_switch() {
    let bench = Bench::new();
    let row = only(&markdown(SVG, Role::Answer));
    let drawn = bench.paint(&row, 780.0, 2.0);
    assert!(drawn.has_text("svg") && drawn.has_text("Source"));
    assert_eq!(drawn.chunk.images().len(), 1);
    // its own size, 200 by 100 points, on a panel
    let rect = drawn.chunk.images()[0].rect;
    assert!(
        (rect.w - 200.0).abs() < 0.01 && (rect.h - 100.0).abs() < 0.01,
        "{rect:?}"
    );
    let source = bench.paint(&row.clone().showing_source(), 780.0, 2.0);
    assert!(source.has_text("<svg"), "{:?}", source.texts());
    assert_eq!(source.chunk.images().len(), 0);
    assert_eq!(
        source
            .chunk
            .texts()
            .iter()
            .filter(|t| t.selection_start == Some(0))
            .count(),
        1
    );
    // a picture shows at most 600 points tall
    let tall = "```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100\" height=\"2000\"><rect width=\"100\" height=\"2000\"/></svg>\n```\n";
    let tall = only(&markdown(tall, Role::Answer));
    let rect = bench.paint(&tall, 780.0, 2.0).chunk.images()[0].rect;
    assert!((rect.h - 600.0).abs() < 0.01 && rect.w < 100.0, "{rect:?}");
    // a picture in a narrow column is no wider than it
    let narrow = bench.paint(&row, 220.0, 2.0);
    assert!(narrow.chunk.images()[0].rect.w <= 220.0 - 32.0 - 24.0 + 0.01);
}

#[test]
fn svg_rasters_share_source_and_reload_until_the_last_pane_releases_them() {
    use ev_draw::color::Rgba;
    use ev_draw::frame::{Frame, Slot};
    use ev_draw::geom::{Rect, Size};
    use ev_draw::image::{Budgets, FrameImages};

    let bench = Bench::new();
    let start = r##"<svg xmlns="http://www.w3.org/2000/svg" width="1400" height="700"><rect width="1400" height="700" fill="#3366cc"/><!--"##;
    let end = "--></svg>";
    let pad = " ".repeat((64 << 10) - start.len() - end.len());
    let row = only(&markdown(
        &format!("```svg\n{start}{pad}{end}\n```\n"),
        Role::Answer,
    ));
    let RowBody::Text(block) = row.body() else {
        panic!("one SVG source");
    };
    let source = Arc::downgrade(&block.text);
    let source_owners = source.strong_count();
    let store = bench.prepare.pictures.store();
    let wait = || assert!(store.wait_idle(Duration::from_secs(10)));

    let left = bench.paint(&row, 220.0, 1.0);
    let right = bench.paint(&row, 220.0, 1.0);
    let small = right.chunk.images()[0].key;
    assert_eq!(left.chunk.images()[0].key, small);
    wait();
    assert_eq!(store.stats().loads, 1);
    assert_eq!(source.strong_count(), source_owners + 1);

    let middle = bench.paint(&row, 370.0, 1.0);
    let medium = middle.chunk.images()[0].key;
    assert_ne!(medium, small);
    wait();
    drop(left);
    assert!(store.contains(small), "the right pane keeps its key");
    let left = bench.paint(&row, 780.0, 1.0);
    let large = left.chunk.images()[0].key;
    assert_ne!(large, small);
    assert_ne!(large, medium);
    wait();
    assert_eq!(store.stats().loads, 3);
    drop(middle);
    assert!(!store.contains(medium), "no pane owns the middle raster");
    assert_eq!(source.strong_count(), source_owners + 2);
    let original = store
        .resolve(small)
        .unwrap()
        .pixels()
        .unwrap()
        .data()
        .to_vec();
    let (pixels, remainder) = original.as_chunks::<4>();
    assert_eq!(remainder, &[] as &[u8]);
    assert!(pixels.iter().all(|pixel| *pixel == [51, 102, 204, 255]));
    drop(row);
    assert_eq!(source.strong_count(), 2);

    store.set_budgets(Budgets {
        decoded: 0,
        textures: 0,
    });
    for _ in 0..3 {
        store.advance_frame();
    }
    wait();
    assert_eq!(store.stats().live_bytes, 0);
    assert_eq!(
        source.strong_count(),
        2,
        "retained loaders share one source"
    );
    drop(left);
    assert!(!store.contains(large));
    assert_eq!(source.strong_count(), 1);

    let mut frame = Frame::new();
    frame.begin(Size::new(220.0, 420.0), Scale(1.0), Rgba::TRANSPARENT);
    let slot = frame.slot(Slot::new(
        Point::default(),
        Rect::new(0.0, 0.0, 220.0, 420.0),
        1.0,
    ));
    frame.draw(&right.chunk, slot);
    let mut drawn = FrameImages::new();
    drawn.resolve(Some(store), &frame);
    assert_eq!(drawn.counts(), (0, 1));
    wait();
    drawn.resolve(Some(store), &frame);
    assert_eq!(drawn.counts(), (1, 0));
    assert_eq!(drawn.all()[0].image.pixels().unwrap().data(), original);
    assert_eq!(store.stats().loads, 4);

    drop(right);
    assert_eq!(store.stats().entries, 0);
    assert_eq!(source.strong_count(), 0);
    drop(source);
    assert!(
        store.stats().live_bytes > 0,
        "the resolved frame owns the pixels"
    );
    drop(drawn);
    assert_eq!(store.stats().live_bytes, 0);
}

#[test]
fn an_svg_that_cannot_be_drawn_shows_its_source_and_the_reason() {
    let bench = Bench::new();
    let bad = "```svg\n<svg width=\"10\" height=\"10\"><script>alert(1)</script></svg>\n```\n";
    let row = only(&markdown(bad, Role::Answer));
    let painted = settled(&bench, &row, 780.0);
    assert!(painted.has_text("<script>"), "{:?}", painted.texts());
    assert!(
        painted.texts().iter().any(|t| t.starts_with("svg: ")),
        "{:?}",
        painted.texts()
    );
    assert_eq!(painted.chunk.images().len(), 0);
    assert_eq!(
        painted
            .chunk
            .texts()
            .iter()
            .filter(|t| t.selection_start == Some(0))
            .count(),
        1
    );
}

#[test]
fn an_image_in_an_answer_shows_its_alt_text_and_never_fetches_its_source() {
    let bench = Bench::new();
    for source in [
        "https://example.com/i.png",
        "docs/a.png",
        "file:///etc/passwd",
    ] {
        let list = markdown(&format!("![the architecture](<{source}>)\n"), Role::Answer);
        let row = only(&list);
        let painted = bench.paint(&row, 780.0, 2.0);
        assert!(
            painted.has_text("the architecture"),
            "{source}: {:?}",
            painted.texts()
        );
        assert!(!painted.has_text(source), "the source is not shown");
        assert!(
            painted.chunk.images().is_empty(),
            "nothing is drawn or loaded"
        );
    }
    assert_eq!(bench.prepare.pictures.store().stats().entries, 0);
}

#[test]
fn a_prompt_sets_its_backtick_spans_as_code_and_drops_the_backticks() {
    let bench = Bench::new();
    // a user's message is plain text to the data plane
    let parsed =
        ev_live::row::internals::plain("what does `pickBatch` do, and **this**?", Role::User);
    let list = list_of(parsed.blocks);
    let rows = painted_rows(&list, &bench, 780.0);
    let painted = &rows[0].1;
    assert!(painted.has_text("pickBatch"));
    // one run of text is the shaped line; the backticks are not in it
    let shown: String = painted.texts().concat();
    assert!(!shown.contains('`'), "{shown:?}");
    // other Markdown stays as typed
    assert!(shown.contains("**this**"), "{shown:?}");
    // the span has a fill 3 points round, behind the text
    assert!(
        painted
            .back
            .iter()
            .any(|q| (q.corner_radius() - 3.0).abs() < 0.01 && q.rect().w < 120.0),
        "a rounded fill under the code"
    );
}

#[test]
fn the_gap_above_a_row_is_a_step_of_the_scale_from_the_kind_of_the_row_before() {
    use ev_desk::feed::Before;
    let bench = Bench::new();
    let list = markdown("A paragraph.\n\n- one\n- two\n", Role::Answer);
    let paragraph = list.get(0).expect("paragraph");
    let item = list.get(1).expect("item");
    // the gap is the row's height below its content: the height after a
    // row of a kind, less the height as the first row (which has the
    // page's 16)
    let gap = |row: &FeedRow, before: Before| {
        let height = |before| {
            bench
                .paint(&row.clone().with_before(before), 780.0, 2.0)
                .height
        };
        height(before) - height(Before::Other) + 24.0
    };
    // between different blocks of a turn: 24; inside one message: 16
    for before in [
        Before::Call,
        Before::Detail,
        Before::User,
        Before::Card,
        Before::Other,
    ] {
        assert!((gap(&paragraph, before) - 24.0).abs() < 0.01, "{before:?}");
    }
    for before in [Before::Block, Before::Item, Before::Table] {
        assert!((gap(&paragraph, before) - 16.0).abs() < 0.01, "{before:?}");
    }
    // the items of a list: 4 between them, 16 from a paragraph
    assert!((gap(&item, Before::Block) - 16.0).abs() < 0.01);
    assert!((gap(&item, Before::Item) - 4.0).abs() < 0.01);
    // the list's own rows know their neighbors: item after item
    assert_eq!(item.before(), Before::Block);
    assert_eq!(list.get(2).expect("item").before(), Before::Item);
}

#[test]
fn the_gaps_of_a_turn_are_4_8_16_24_and_32() {
    use ev_desk::feed::Before;
    use ev_desk::feed::paint::gap_above;
    let bench = Bench::new();
    // the gap above a row is one step of the scale, and the painted
    // height moves with it, to the point
    let check = |row: &FeedRow, before: Before, want: f32, what: &str| {
        let with = row.clone().with_before(before);
        let first = row.clone().with_before(Before::Other);
        assert!((gap_above(&with) - want).abs() < 0.001, "{what}");
        let moved = bench.paint(&with, 780.0, 2.0).height - bench.paint(&first, 780.0, 2.0).height;
        assert!(
            (moved - (gap_above(&with) - gap_above(&first))).abs() < 0.001,
            "{what}: the height follows the gap"
        );
    };
    let turn = find(|r| matches!(r.body(), RowBody::Turn(_)));
    check(
        &turn,
        Before::Card,
        8.0,
        "above an open turn, which has no header, after a turn's end",
    );
    check(
        &folded(&turn),
        Before::Block,
        32.0,
        "above a folded turn's header",
    );
    let nested = find(|r| matches!(r.body(), RowBody::Tool(_)) && r.nesting() == 2);
    check(&nested, Before::Call, 4.0, "between the rows of a group");
    check(
        &nested,
        Before::Detail,
        4.0,
        "after a row's output in a group",
    );
    check(&nested, Before::Block, 24.0, "a group after prose");
    let top = find(|r| matches!(r.body(), RowBody::Tool(_)) && r.nesting() == 1);
    check(&top, Before::Call, 24.0, "a lone call after a call");
    let output = find(|r| matches!(r.body(), RowBody::Output(o) if !o.more));
    check(&output, Before::Call, 8.0, "output under its call");
    let diff = find(|r| matches!(r.body(), RowBody::Diff(d) if !d.more));
    check(&diff, Before::Call, 8.0, "a diff under its call");
    let end = find(|r| matches!(r.body(), RowBody::TurnEnd(_)));
    check(&end, Before::Block, 8.0, "the meta line after the answer");
    let approval = find(|r| matches!(r.body(), RowBody::Approval(_)));
    check(&approval, Before::Block, 24.0, "a card after prose");
}

/// What the surface of a feed tab shows `list` as: the folds mirrored
/// into it, so it knows which rows are hidden.
struct Shown {
    surface: ev_ui::surface::Surface<FeedList, Unpainted>,
}

struct Unpainted;

impl Prepare for Unpainted {
    type Row = FeedRow;

    fn estimate(&self, _: &FeedRow, _: f32) -> f32 {
        20.0
    }

    fn prepare(&self, _: &FeedRow, cx: &mut PrepareCx<'_>) -> ev_ui::surface::Prepared {
        ev_ui::surface::Prepared {
            height: 20.0,
            chunk: cx
                .builder
                .finish(ev_draw::geom::Size::new(cx.width, 20.0), cx.arena),
        }
    }
}

impl Shown {
    fn new(list: &FeedList) -> Self {
        let heap = Arc::new(HeapBlocks::new());
        let arena = Arena::new(heap, 1 << 16);
        let pool = ev_ui::surface::Pool::inline(Arc::new(FixedShaper), Atlas::default(), arena);
        let mut surface = ev_ui::surface::Surface::new(Arc::new(Unpainted), &pool);
        surface.set_rows(
            list.clone(),
            &[ev_ui::surface::Change {
                old: 0..0,
                new: 0..list.len(),
            }],
        );
        for index in 0..list.len() {
            if let Some(fold) = list.fold_at(index)
                && !fold.open
            {
                surface.set_folded(fold.id, true);
            }
        }
        Self { surface }
    }

    /// The row at `index` as the surface fetches it.
    fn row(&self, list: &FeedList, index: usize) -> FeedRow {
        list.get_at(index, self.surface.shown_above(index))
            .expect("row")
    }
}

#[test]
fn the_row_above_is_the_call_when_its_result_is_folded_away() {
    use ev_desk::feed::Before;
    // an answer after a call whose result nests under it: the surface
    // hides the result while the call is closed, so the call is above
    let mut checked = 0;
    for (name, list) in fixtures() {
        for i in 1..list.len() {
            let (Some(prev), Some(row)) = (list.rows().get(i - 1), list.rows().get(i)) else {
                continue;
            };
            let after_result = prev.depth > row.depth
                && matches!(&*prev.body, RowBody::Output(_))
                && matches!(&*row.body, RowBody::Text(t) if t.role == Role::Answer);
            if !after_result {
                continue;
            }
            let closed = Shown::new(&list).row(&list, i).before() == Before::Call;
            // open every fold above: the result shows, and is the row above
            let mut folds = (**list.folds()).clone();
            for k in 0..i {
                let r = list.rows().get(k).expect("row");
                let default = ev_desk::feed::model::default_fold(
                    r,
                    ev_desk::feed::model::Next::Other,
                    false,
                    None,
                );
                folds = folds.with(r.id.0, default, true).unwrap_or(folds);
            }
            let opened = list.with_folds(folds);
            if closed {
                assert_eq!(
                    Shown::new(&opened).row(&opened, i).before(),
                    Before::Detail,
                    "{name}"
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 0, "a fixture with an answer after a closed call");
}

#[test]
fn the_closing_note_is_text_set_into_a_rule() {
    let bench = Bench::new();
    let note = find(|r| matches!(r.body(), RowBody::Note(n) if n.kind == NoteKind::Close));
    let painted = bench.paint(&note, 780.0, 1.0);
    assert!(painted.has_text("Session closed"));
    assert!(!painted.has_text("\u{25A0}"), "no square before the words");
    // two hairlines in the column: a 16 point stub, then the rest
    let mut lines: Vec<_> = painted
        .back
        .iter()
        .chain(&painted.fore)
        .map(ev_draw::instance::Instance::rect)
        .filter(|r| (r.h - 1.0).abs() < 0.01)
        .collect();
    lines.sort_by(|a, b| a.x.total_cmp(&b.x));
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!((lines[0].w - 16.0).abs() < 0.01, "{lines:?}");
    // the words sit 8 points in from the stub, so they start on the
    // 24 point edge; the rest of the rule after them fills the column
    assert!(lines[1].x > lines[0].x + lines[0].w + 8.0, "{lines:?}");
    assert!(lines[1].w > 100.0, "{lines:?}");
}

#[test]
fn a_finished_edit_names_the_line_where_its_change_starts() {
    let bench = Bench::new();
    let mut seen = 0;
    for (name, list) in fixtures() {
        for i in 0..list.len() {
            let row = list.get(i).expect("row");
            let RowBody::Tool(tool) = row.body() else {
                continue;
            };
            let Some(line) = row.edit_line() else {
                continue;
            };
            // the line is the first numbered line the next diff changes
            let RowBody::Diff(diff) = list.rows().get(i + 1).expect("diff").body.as_ref() else {
                panic!("{name}: a diff follows a finished edit");
            };
            let first = diff
                .lines
                .iter()
                .find(|l| matches!(l.kind, DiffKind::Added | DiffKind::Removed))
                .expect("a changed line");
            assert!(line >= 1, "{name}");
            if first.kind == DiffKind::Added && first.new > 0 {
                assert_eq!(line, first.new, "{name}");
            }
            let painted = bench.paint(&row, 780.0, 1.0);
            let want = format!("{}:{line}", tool.hint);
            assert!(
                painted.has_text(&want),
                "{name}: {want} in {:?}",
                painted.texts()
            );
            seen += 1;
        }
    }
    assert!(seen > 0, "a fixture with a finished edit");
    // a call that is not a finished file change has no line
    let read = find(|r| matches!(r.body(), RowBody::Tool(t) if &*t.name == "read_file"));
    assert_eq!(read.edit_line(), None);
}

#[test]
fn a_table_draws_no_rule_after_its_last_row() {
    let bench = Bench::new();
    let list = markdown("| a | b |\n|--|--|\n| 1 | x |\n| 2 | y |\n", Role::Answer);
    let rows = painted_rows(&list, &bench, 780.0);
    assert_eq!(rows.len(), 3, "a header and two rows");
    // a rule is a quad 1 point tall and as wide as the table
    let rules: Vec<usize> = rows
        .iter()
        .map(|(_, p)| {
            p.back
                .iter()
                .filter(|q| (q.rect().h - 1.0).abs() < 0.01 && q.rect().w > 20.0)
                .count()
        })
        .collect();
    assert_eq!(rules, [1, 1, 0], "the header's and the first row's");
}

/// A narrow row gives up a path's first directories, not the filename and
/// the line that tell it from the row beside it (#2190).
#[test]
fn a_narrow_row_keeps_the_end_of_a_files_path() {
    use serde_json::json;

    const OUTSIDE: &str = "/home/me/checkouts/project";
    let at = |file: &str| format!("{OUTSIDE}/{file}");
    let calls = [
        (
            "read_file",
            json!({"path": at("src/lib.rs"), "start_line": 42}),
        ),
        (
            "read_file",
            json!({"path": at("tests/lib.rs"), "start_line": 42}),
        ),
        (
            "read_file",
            json!({"path": "/state/ev/notes/today/plan.md", "start_line": 7}),
        ),
        // a number that is part of the name
        ("read_file", json!({"path": at("odd:123")})),
        (
            "write_file",
            json!({"path": at("src/new.rs"), "content": "one\ntwo\n"}),
        ),
    ];
    let mut events = vec![
        ("session", json!({"id": "s", "cwd": "/state/ev"})),
        ("turn.start", json!({"id": "t"})),
    ];
    for (n, (name, arguments)) in calls.into_iter().enumerate() {
        let call = json!([{"id": n.to_string(), "name": name, "arguments": arguments}]);
        events.push(("message", json!({"role": "assistant", "tool_calls": call})));
        let result = json!({"role": "tool", "tool_call_id": n.to_string(), "text": "ok"});
        events.push(("message", result));
    }
    let journal: Vec<String> = (events.iter().zip(1..))
        .map(|((kind, body), seq)| {
            let mut line = json!({"seq": seq, "time": "2026-10-18T10:00:00Z", "type": kind});
            line[kind.replace('.', "_")] = body.clone();
            line.to_string()
        })
        .collect();
    let bench = Bench::new();
    let list = rows_of(&journal.join("\n"));
    // the calls fold into one group: open it
    let folds = Folds {
        expanded: list.rows().iter().map(|row| row.id.0).collect(),
        ..Folds::default()
    };
    let list = FeedList::new(list.rows().clone(), Arc::new(folds));
    let rows: Vec<FeedRow> = (0..list.len())
        .filter_map(|at| list.get(at))
        .filter(|row| matches!(row.body(), RowBody::Tool(_)))
        .collect();
    let shown = |width: f32| -> Vec<String> {
        let names = ["lib.rs", "plan.md", "odd", "new.rs"];
        rows.iter()
            .map(|row| {
                let texts = bench.paint(row, width, 1.0).texts();
                let path = texts.iter().find(|t| names.iter().any(|n| t.contains(n)));
                path.unwrap_or_else(|| panic!("{texts:?}")).clone()
            })
            .collect()
    };
    // with room, the label is the whole path
    let whole = shown(900.0);
    assert_eq!(whole[0], at("src/lib.rs:42"));
    assert_eq!(whole[2], "./notes/today/plan.md:7");
    assert_eq!(whole[3], at("odd:123"));
    let narrow = shown(340.0);
    let ends = [
        "src/lib.rs:42",
        "tests/lib.rs:42",
        "plan.md:7",
        "odd:123",
        "new.rs",
    ];
    for (label, end) in narrow.iter().zip(ends) {
        assert!(label.ends_with(end), "{narrow:?}");
    }
    assert!(narrow[0].starts_with("\u{2026}/"), "{narrow:?}");
    // the change counts stay beside a shortened path
    let counts = bench.paint(&rows[4], 340.0, 1.0).texts();
    assert!(counts.iter().any(|text| text == "+2"), "{counts:?}");
    // room for no directory: the name keeps its line
    let least = shown(300.0);
    assert_eq!(least[0], "\u{2026}/lib.rs:42", "{least:?}");
}

/// The rows of a journal of `lines`, folded as the data plane folds them.
fn rows_of(lines: &str) -> FeedList {
    let events: Vec<Event> = lines
        .lines()
        .map(|line| serde_json::from_str(line).expect("an event"))
        .collect();
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(events.into_iter().map(|e| Signal::Event(Box::new(e))));
    FeedList::new(
        folder.snapshot(Duration::ZERO).rows,
        Arc::new(Folds::default()),
    )
}

/// The painted text of the file edit that `client` saved in a session.
fn edit_note(client: &str) -> Painted {
    let head = crate::common::journal(&[("q", "a")]);
    let edit = serde_json::json!({"seq":7,"time":"2026-10-18T10:00:09Z","type":"file.edit",
        "file_edit":{"client":client,"edit":{"path":"/w/calc.py","added":2,"removed":1,
        "before_hash":"0123456789abcdef","after_hash":"fedcba9876543210"}}});
    let list = rows_of(&format!("{head}\n{edit}"));
    let row = (0..list.len())
        .filter_map(|at| list.get(at))
        .find(|r| matches!(r.body(), RowBody::Note(n) if n.kind == NoteKind::FileEdit))
        .expect("the edit's row");
    Bench::new().paint(&row, 780.0, 1.0)
}

#[test]
fn a_viewers_save_reads_you_edited_with_the_counts_apart_at_the_right() {
    let painted = edit_note("ev-desk-10ce-18e85754e3232ba8");
    let texts = painted.texts();
    assert!(
        texts.iter().any(|t| t == "You edited ./calc.py"),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == "+2") && texts.iter().any(|t| t == "-1"),
        "{texts:?}"
    );
    assert!(!painted.has_text("ev-desk-"), "the id is not shown");
}

#[test]
fn another_clients_save_reads_edited_outside_the_session() {
    let texts = edit_note("ev-cli-7").texts();
    assert!(
        texts
            .iter()
            .any(|t| t == "Edited outside the session: ./calc.py"),
        "{texts:?}"
    );
}

#[test]
fn the_approval_cards_buttons_are_the_components_at_rest() {
    use ev_desk::chrome::controls::{Kind, State, look};
    use ev_desk::theme::{height, radius};
    use ev_draw::color::Paint;
    use ev_live::row::model::Decision;
    let bench = Bench::new();
    let row = approval_row("run make test in /w", "make test", Decision::Pending);
    let painted = bench.paint(&row, 780.0, 1.0);
    // the two 28-point quads of the card, left to right
    let mut buttons: Vec<_> = painted
        .back
        .iter()
        .filter(|q| (q.rect().h - height::CONTROL).abs() < 0.01)
        .collect();
    buttons.sort_by(|a, b| a.rect().x.total_cmp(&b.rect().x));
    assert_eq!(buttons.len(), 2, "Approve and Deny");
    for (quad, kind) in buttons.iter().zip([Kind::Attention, Kind::Secondary]) {
        let slot = look(kind, State::Rest).fill.expect("a filled kind");
        assert_eq!(quad.fill_paint(), Paint::indexed(slot), "{kind:?} at rest");
        assert!((quad.corner_radius() - radius::CONTROL).abs() < 0.01);
    }
}

#[test]
fn a_narrow_turn_end_cuts_its_words_to_the_column() {
    let bench = Bench::new();
    let row = find(|r| matches!(r.body(), RowBody::TurnEnd(e) if e.error.is_some()));
    for width in [300.0, 360.0, 480.0] {
        let painted = bench.paint(&row, width, 1.0);
        let right = width - ev_desk::theme::size::INSET;
        for (text, place) in painted.texts().iter().zip(painted.chunk.texts()) {
            assert!(
                place.origin.x + place.lines.size.w <= right + 0.5,
                "{text:?} runs past the column at {width}"
            );
        }
    }
}

/// The chip of inline code reaches one point past its glyphs: at two, it
/// all but closed the space to the words beside it.
/// The widths of the inline code chips on screen, narrowest first.
fn chip_widths(rig: &crate::common::Rig) -> Vec<f32> {
    let mut widths: Vec<f32> = rig
        .script
        .handler()
        .presenter()
        .0
        .resolved()
        .map(|(i, _)| i)
        .filter(|i| {
            i.glyph_slot().is_none()
                && i.fill_paint()
                    == ev_draw::color::Paint::indexed(ev_desk::theme::slots::CODE_TINT)
                && (i.corner_radius() - 3.0).abs() < 0.1
        })
        .map(|i| i.rect().w)
        .collect();
    widths.sort_by(f32::total_cmp);
    widths
}

/// A line of code that wraps ends its chip at its last word.
#[test]
fn a_wrapped_code_chip_has_no_space_at_its_end() {
    let of = |text: &str| {
        chip_widths(&crate::common::Rig::with_journal(&crate::common::journal(
            &[("say", text)],
        )))
    };
    let words = of("`abc` `abc abc`");
    let [word, pair] = words[..] else {
        panic!("two chips: {words:?}");
    };
    let lines = of(&format!("`{}`", ["abc"; 60].join(" ")));
    assert!(lines.len() > 1, "one line: {lines:?}");
    for width in lines {
        // n words are one word and n - 1 more with a space before each
        let more = (width - word) / (pair - word);
        assert!((more - more.round()).abs() < 0.02, "{width}: {more}");
    }
}

#[test]
fn an_inline_code_chip_leaves_the_space_beside_it() {
    let rig = crate::common::Rig::with_journal(&crate::common::journal(&[(
        "say",
        "run `ab` then `abcdef` now",
    )]));
    let widths = chip_widths(&rig);
    let [short, long] = widths[..] else {
        panic!("two chips: {widths:?}");
    };
    // two glyphs and six, and the same reach on each side of both
    let reach = (3.0 * short - long) / 4.0;
    assert!((reach - 1.0).abs() < 0.05, "{reach}: {widths:?}");
}
