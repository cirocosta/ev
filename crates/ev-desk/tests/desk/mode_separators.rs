//! Feed separators: mode changes and completed compaction are text set
//! into a rule, drawn from the recorded event.

use std::sync::Arc;
use std::time::Duration;

use ev_desk::feed::{FeedList, FeedPrepare, FeedRow, Folds};
use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::chunk::ChunkBuilder;
use ev_draw::geom::Scale;
use ev_draw::text::{FixedShaper, ShapeCache};
use ev_live::row::model::NoteKind;
use ev_live::{Folder, RowBody, Signal};
use ev_protocol::Event;
use ev_ui::surface::{Prepare, PrepareCx, RowList};
use serde_json::json;

fn event(seq: u64, kind: &str, payload: &serde_json::Value) -> Signal {
    let time = format!("2026-10-18T22:{:02}:{:02}+02:00", seq / 60, seq % 60);
    let mut value = json!({"seq": seq, "time": time, "type": kind});
    value[kind.replace('.', "_")] = payload.clone();
    let event: Event = serde_json::from_value(value).expect("event");
    Signal::Event(Box::new(event))
}

fn feed_list(events: impl IntoIterator<Item = Signal>) -> FeedList {
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(events);
    FeedList::new(
        folder.snapshot(Duration::ZERO).rows,
        Arc::new(Folds::default()),
    )
}

/// The mode rows of a journal: Plan mode on and off, a goal set and
/// paused, and a goal edit, which draws none.
fn mode_rows() -> Vec<FeedRow> {
    let list = feed_list([
        event(1, "session", &json!({"id": "s", "cwd": "/w"})),
        event(2, "planning", &json!({"enabled": true})),
        event(3, "planning", &json!({"enabled": false})),
        event(
            4,
            "goal",
            &json!({"id": "g", "action": "set", "objective": "ship it"}),
        ),
        event(
            5,
            "goal",
            &json!({"id": "g", "action": "edit", "objective": "ship it now"}),
        ),
        event(6, "goal", &json!({"id": "g", "action": "pause"})),
    ]);
    (0..list.len())
        .filter_map(|i| list.get(i))
        .filter(|row| matches!(row.body(), RowBody::Note(n) if n.kind == NoteKind::Mode))
        .collect()
}

fn paint(row: &FeedRow) -> (Vec<String>, Vec<ev_draw::geom::Rect>) {
    let heap = Arc::new(HeapBlocks::new());
    // make the rule span blocks even for the shortest label.
    let arena = Arena::new(heap.clone(), 1);
    let atlas = Atlas::default();
    let prepare = FeedPrepare::new(
        ev_desk::theme::Styles::new(&FixedShaper),
        Arc::new(ShapeCache::new(1 << 24)),
    );
    let mut builder = ChunkBuilder::new();
    let mut cx = PrepareCx {
        builder: &mut builder,
        shaper: &FixedShaper,
        atlas: &atlas,
        arena: &arena,
        scale: Scale(1.0),
        width: 780.0,
    };
    let prepared = prepare.prepare(row, &mut cx);
    let texts = prepared
        .chunk
        .texts()
        .iter()
        .map(|t| {
            t.shaped
                .glyphs()
                .iter()
                .filter_map(|g| char::from_u32(g.glyph))
                .collect()
        })
        .collect();
    let mut lines: Vec<_> = prepared
        .chunk
        .back_ranges()
        .chain(prepared.chunk.fore_ranges())
        .flat_map(|range| heap.read(range))
        .map(|instance| instance.rect())
        .filter(|r| (r.h - 1.0).abs() < 0.01)
        .collect();
    lines.sort_by(|a, b| a.x.total_cmp(&b.x));
    (texts, lines)
}

#[test]
fn each_mode_change_is_its_words_set_into_a_rule() {
    let rows = mode_rows();
    let words: Vec<String> = rows
        .iter()
        .map(|row| match row.body() {
            RowBody::Note(n) => n.text.to_string(),
            _ => unreachable!(),
        })
        .collect();
    // the edit in the middle draws none
    assert_eq!(
        words,
        [
            "Entered Plan mode",
            "Left Plan mode",
            "Goal started",
            "Goal paused"
        ]
    );
    for (row, word) in rows.iter().zip(&words) {
        let (texts, lines) = paint(row);
        assert!(texts.iter().any(|t| t == word), "{word}: {texts:?}");
        assert!(
            !texts.iter().any(|t| t == "\u{2022}"),
            "{word}: no bullet before the words"
        );
        // a 16 point stub, then the rest of the column
        assert_eq!(lines.len(), 2, "{word}: {lines:?}");
        assert!((lines[0].w - 16.0).abs() < 0.01, "{word}: {lines:?}");
        assert!(lines[1].w > 100.0, "{word}: {lines:?}");
    }
}

#[test]
fn completed_compaction_uses_the_goal_replacement_rule() {
    let list = feed_list([
        event(1, "session", &json!({"id": "s", "cwd": "/w"})),
        event(
            2,
            "goal",
            &json!({"id": "g", "action": "set", "objective": "ship it"}),
        ),
        event(
            3,
            "goal",
            &json!({"id": "new", "action": "set", "objective": "ship something else"}),
        ),
        event(
            4,
            "compact",
            &json!({"summary": "earlier work", "start": 0}),
        ),
    ]);
    let find = |kind, words| {
        (0..list.len())
            .filter_map(|i| list.get(i))
            .find(
                |row| matches!(row.body(), RowBody::Note(n) if n.kind == kind && &*n.text == words),
            )
            .unwrap_or_else(|| panic!("missing {words:?}"))
    };
    let (_, goal) = paint(&find(NoteKind::Mode, "Goal replaced"));
    let words = "Earlier messages compacted for the model";
    let (texts, compact) = paint(&find(NoteKind::Compact, words));
    assert_eq!(goal.len(), 2, "goal replacement rules: {goal:?}");
    assert_eq!(compact.len(), 2, "compaction rules: {compact:?}");
    assert_eq!(compact[0], goal[0], "same left stub");
    assert_eq!(compact[1].y, goal[1].y, "same rule alignment");
    assert_eq!(compact[1].x + compact[1].w, goal[1].x + goal[1].w);
    assert!(compact[1].x > goal[1].x, "room for the longer label");
    assert_eq!(texts, [words], "only the label, no arrow");
}
