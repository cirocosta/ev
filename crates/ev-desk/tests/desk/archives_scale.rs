//! The Archives page's scale. A record's row is the sidebar's: 48 tall
//! and estimated so, its check box on the list's text edge (16), its
//! title (ui 13/18) and meta (caption 11/14) 8 after the box, the meta
//! right under the title. The list's head shares those edges (words at
//! 16, fills 8 in from either side) with control-tall rows 8 apart. The
//! page's title and Back to app head the reading column; the record in
//! it is on the page: words on one edge, boxes one reading
//! bleed left of it, and no bordered box. The delete dialog is one panel
//! with its buttons right-aligned 8 apart, 24 in, no band of its own and
//! nothing drawn over it.

use crate::archive_rig;
use crate::common;

use std::sync::Arc;

use archive_rig::{click_box, click_row, closed, open_page, reviewed, rig, session};
use common::Rig;
use ev_desk::archives_rows::{ArchivePrepare, CHECK};
use ev_desk::theme::{Styles, role};
use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::chunk::ChunkBuilder;
use ev_draw::color::Paint;
use ev_draw::geom::{Point, Rect, Scale};
use ev_draw::text::{FixedShaper, ShapeCache};
use ev_live::SessionStatus;
use ev_ui::surface::{Prepare, PrepareCx};
use ev_ui::{LINK, Role};

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.51
}

fn world() -> (Rig, archive_rig::World) {
    rig(vec![
        closed("older", "Fix flaky retries", 100),
        closed("newer", "Write the docs", 500),
        reviewed(
            session("kept", "Speed up the build", SessionStatus::Idle, 300),
            "Caching the toolchain halves the build.",
            &["build", "speed"],
            "github.com/acme/atlas",
        ),
    ])
}

fn node(rig: &Rig, role: Role, label: &str) -> Rect {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .rev()
        .filter_map(|i| geometry.node(i))
        .find(|n| n.role() == role && n.label() == label)
        .map_or_else(|| panic!("no {role:?} {label:?}"), |n| n.rect())
}

#[test]
fn a_record_is_the_sidebars_row() {
    let (mut rig, _world) = world();
    open_page(&mut rig, 3);
    let width = rig.desk().archive_rect(0).expect("a row").2;
    let heap = Arc::new(HeapBlocks::new());
    let arena = Arena::new(heap, 1 << 16);
    let atlas = Atlas::default();
    let prepare = ArchivePrepare {
        styles: Styles::new(&FixedShaper),
        shapes: Arc::new(ShapeCache::new(1 << 24)),
    };
    let mut off = Vec::new();
    for at in 0..3 {
        let row = rig.desk().archive_list_row(at).expect("a row");
        let mut builder = ChunkBuilder::new();
        let mut cx = PrepareCx {
            builder: &mut builder,
            shaper: &FixedShaper,
            atlas: &atlas,
            arena: &arena,
            scale: Scale(2.0),
            width,
        };
        let prepared = prepare.prepare(&row, &mut cx);
        let estimate = prepare.estimate(&row, width);
        if !near(prepared.height, 48.0) || (prepared.height - estimate).abs() > 0.01 {
            off.push(format!(
                "row {at}: {} tall, estimated {estimate}",
                prepared.height
            ));
        }
        // the box on the text edge, the words 8 after it
        let chunk = &prepared.chunk;
        if chunk.hit(Point::new(16.0 + 8.0, 24.0)) != Some(CHECK)
            || chunk.hit(Point::new(40.0 + 2.0, 24.0)) != Some(LINK)
        {
            off.push(format!("row {at}: the box is not 16 to 32"));
        }
        let texts = chunk.texts();
        let lefts: Vec<f32> = texts.iter().map(|t| t.origin.x).collect();
        let tops: Vec<f32> = texts.iter().map(|t| t.origin.y).collect();
        if texts.len() != 2 || lefts.iter().any(|&x| !near(x, 40.0)) {
            off.push(format!("row {at}: words at {lefts:?}"));
        }
        // 8, the title's 18, the meta's 14, 8
        if tops.len() == 2 && (!near(tops[0], 8.0) || !near(tops[1], 26.0)) {
            off.push(format!("row {at}: lines at {tops:?}"));
        }
    }
    assert_eq!(off, Vec::<String>::new());
}

#[test]
fn the_list_shares_the_sidebars_edges_and_the_title_heads_the_column() {
    let (mut rig, _world) = world();
    open_page(&mut rig, 3);
    let (x, _, width, _) = rig.desk().archive_rect(0).expect("a row");
    let field = node(&rig, Role::TextField, "Search records");
    let all = node(&rig, Role::Button, "Select all");
    let count = node(&rig, Role::Label, "3 records");
    let title = node(&rig, Role::Label, "Archives");
    let back = node(&rig, Role::Button, "Back to app");
    let mut off = Vec::new();
    // the list's head: fills 8 in from either side, words at 16
    if !near(field.x, x + 8.0) || !near(field.x + field.w, x + width - 8.0) || !near(field.h, 28.0)
    {
        off.push(format!("field {field:?}"));
    }
    if !near(count.x, x + 16.0) || !near(all.h, 28.0) || !near(all.y - (field.y + field.h), 8.0) {
        off.push(format!("selection bar {count:?} {all:?}"));
    }
    // the page's title in the reading column, 32 and a bleed from the
    // list, Back to app on its row at the column's end
    if !near(title.x, x + width + 32.0 + 12.0) || !near(title.h, 28.0) {
        off.push(format!("title {title:?}"));
    }
    if (back.y + back.h / 2.0 - (title.y + title.h / 2.0)).abs() > 0.51 {
        off.push(format!("Back to app {back:?} beside {title:?}"));
    }
    assert_eq!(off, Vec::<String>::new());
}

/// Instances with an edge right of `x`, in window coordinates (a chunk's
/// instances are in its own).
fn edged_right_of(rig: &Rig, x: f32) -> Vec<Rect> {
    rig.script
        .handler()
        .presenter()
        .0
        .resolved()
        .filter(|(i, _)| i.glyph_slot().is_none() && i.border_width() > 0.0)
        .map(|(i, slot)| {
            let r = i.rect();
            Rect::new(r.x + slot.offset[0], r.y + slot.offset[1], r.w, r.h)
        })
        .filter(|r| r.x > x)
        .collect()
}

#[test]
fn the_record_is_on_the_page() {
    let (mut rig, _world) = world();
    open_page(&mut rig, 3);
    click_row(&mut rig, 1);
    rig.pump();
    let (x, _, width, _) = rig.desk().archive_rect(0).expect("a row");
    let title = node(&rig, Role::Label, "Speed up the build");
    let edge = title.x;
    let mut off = Vec::new();
    for label in [
        "Approved summary",
        "Caching the toolchain halves the build.",
    ] {
        let r = node(&rig, Role::Label, label);
        if !near(r.x, edge) {
            off.push(format!("{label:?} at {} (edge {edge})", r.x));
        }
    }
    for label in ["Full record", "Start from context", "Record details"] {
        let r = node(&rig, Role::Button, label);
        if !near(r.x, edge - 12.0) {
            off.push(format!("{label:?} box at {} (edge {edge})", r.x));
        }
    }
    // the words stand 32 and a bleed from the list
    if !near(edge, x + width + 32.0 + 12.0) {
        off.push(format!("edge {edge}, list ends at {}", x + width));
    }
    let edged = edged_right_of(&rig, x + width);
    if !edged.is_empty() {
        off.push(format!("bordered boxes: {edged:?}"));
    }
    assert_eq!(off, Vec::<String>::new());
}

#[test]
fn the_delete_dialog_is_one_panel() {
    let (mut rig, _world) = world();
    open_page(&mut rig, 3);
    // a closed session's record: a live one is not offered for deleting
    click_box(&mut rig, 0);
    rig.click_label("Delete");
    rig.settle("the dialog", |desk| desk.archive_dialog() == Some("asking"));
    rig.pump();
    let panel = node(&rig, Role::Group, "Delete");
    let title = node(&rig, Role::Label, "Delete this archived session?");
    let cancel = node(&rig, Role::Button, "Cancel");
    let confirm = node(&rig, Role::Button, "Delete permanently");
    let mut off = Vec::new();
    if !near(title.x, panel.x + 24.0) || !near(title.y, panel.y + 24.0) {
        off.push(format!("title {title:?} in {panel:?}"));
    }
    if !near(confirm.x + confirm.w, panel.x + panel.w - 24.0)
        || !near(confirm.y + confirm.h, panel.y + panel.h - 24.0)
        || !near(cancel.x + cancel.w + 8.0, confirm.x)
    {
        off.push(format!("buttons {cancel:?} {confirm:?} in {panel:?}"));
    }
    // no band of a second tone in the panel
    let banded = rig
        .script
        .handler()
        .presenter()
        .0
        .resolved()
        .filter(|(i, _)| {
            i.glyph_slot().is_none()
                && matches!(i.fill_paint(), Paint::Indexed { index, alpha } if index.0 == role::BG_SIDE && alpha > 0)
        })
        .map(|(i, slot)| {
            let r = i.rect();
            Rect::new(r.x + slot.offset[0], r.y + slot.offset[1], r.w, r.h)
        })
        .filter(|r| r.x >= panel.x && r.x + r.w <= panel.x + panel.w && r.y >= panel.y)
        .count();
    if banded > 0 {
        off.push(format!("{banded} fills of the side tone in the panel"));
    }
    // nothing is drawn over the whole panel (the scrim's hover overlay
    // once covered it, panel and all)
    let covering = rig
        .script
        .handler()
        .presenter()
        .0
        .resolved()
        .filter(|(i, _)| i.glyph_slot().is_none())
        .map(|(i, slot)| {
            let r = i.rect();
            (Rect::new(r.x + slot.offset[0], r.y + slot.offset[1], r.w, r.h), i.fill_paint())
        })
        .filter(|(r, paint)| {
            r.x <= panel.x
                && r.y <= panel.y
                && r.x + r.w >= panel.x + panel.w
                && r.y + r.h >= panel.y + panel.h
                && matches!(paint, Paint::Indexed { index, alpha } if *alpha > 0
                    && (index.0 == ev_ui::slot::HOVER || index.0 == role::FILL_1 || index.0 == role::FILL_2 || index.0 == role::FILL_3))
        })
        .count();
    if covering > 0 {
        off.push(format!("{covering} fills over the whole panel"));
    }
    assert_eq!(off, Vec::<String>::new());
}
