//! The sidebar's scale. Every row of a 40-session directory: its title
//! starts on the sidebar's text edge (16), its right-aligned words end 16
//! from the right edge, and it is one 32-point line, estimated to the
//! point. The header above the rows: its text, icons and buttons share the
//! same two edges (text at 16, fills at 8 from either side) and its rows
//! are 4 apart.

use crate::common;

use std::sync::Arc;

use common::{Rig, calm};
use ev_desk::sidebar::SidebarPrepare;
use ev_desk::theme::Styles;
use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::chunk::ChunkBuilder;
use ev_draw::geom::{Rect, Scale};
use ev_draw::text::{FixedShaper, ShapeCache};
use ev_host::{Key, Modifiers, code};
use ev_ui::Role;
use ev_ui::surface::{Prepare, PrepareCx};

const TEXT: f32 = 16.0;
const FILL: f32 = 8.0;

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.51
}

#[test]
fn every_row_starts_on_the_text_edge_ends_16_in_and_is_32_tall() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let width = rig.desk().sidebar_width();
    let heap = Arc::new(HeapBlocks::new());
    let arena = Arena::new(heap, 1 << 16);
    let atlas = Atlas::default();
    let prepare = SidebarPrepare::new(
        Styles::new(&FixedShaper),
        Arc::new(ShapeCache::new(1 << 24)),
    );
    let side = rig.desk().sidebar();
    let (mut sessions, mut off) = (0, Vec::new());
    for at in 0..side.len() {
        let Some(row) = side.row(at) else { continue };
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
        if !near(prepared.height, 32.0) || (prepared.height - estimate).abs() > 0.01 {
            off.push(format!(
                "row {at}: painted {}, estimated {estimate}",
                prepared.height
            ));
        }
        sessions += 1;
        let texts = prepared.chunk.texts();
        let left = texts.iter().map(|t| t.origin.x).fold(f32::MAX, f32::min);
        if !near(left, TEXT) {
            off.push(format!("row {at}: text at {left}"));
        }
        // the age or the state word ends on the right text edge
        let right = texts
            .iter()
            .map(|t| t.origin.x + t.lines.size.w)
            .fold(0.0, f32::max);
        if !near(right, width - TEXT) {
            off.push(format!("row {at}: text ends at {right}"));
        }
    }
    assert!(sessions >= 10, "{sessions} rows");
    assert_eq!(off, Vec::<String>::new());
}

/// The rectangle of the first node of `role` labelled `label`.
fn node(rig: &Rig, role: Role, label: &str) -> Rect {
    let geometry = rig.script.handler().geometry();
    geometry
        .iter()
        .find(|n| n.role() == role && n.label() == label)
        .map_or_else(|| panic!("no {role:?} {label:?}"), |n| n.rect())
}

/// The rectangle of the box around the node of `role` labelled `label`.
fn parent(rig: &Rig, role: Role, label: &str) -> Rect {
    let geometry = rig.script.handler().geometry();
    let at = geometry
        .iter()
        .find(|n| n.role() == role && n.label() == label)
        .and_then(|n| n.parent())
        .unwrap_or_else(|| panic!("no {role:?} {label:?}"));
    geometry.node(at).expect("the parent").rect()
}

#[test]
fn the_header_shares_the_rows_edges() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let width = rig.desk().sidebar_width();
    // the rows: 32 tall, one under the other, their fill where the cards'
    // are and their label after a 16-point icon on the text edge
    let new = node(&rig, Role::Button, "New session");
    let more = node(&rig, Role::Button, "More");
    for r in [new, more] {
        assert!(near(r.h, 32.0), "{r:?}");
        assert!(near(r.x, FILL) && near(r.x + r.w, width - FILL), "{r:?}");
    }
    assert!(near(more.y, new.y + new.h), "{new:?} {more:?}");
    let label = node(&rig, Role::Label, "More");
    assert!(near(label.x, TEXT + 16.0 + 8.0), "{label:?}");
    // the list's own line: its name on the text edge, two icon buttons
    // that end with the cards
    let heading = node(&rig, Role::Label, "Sessions");
    assert!(near(heading.x, TEXT), "{heading:?}");
    let filter = node(&rig, Role::Button, "Filter sessions");
    let search = node(&rig, Role::Button, "Search sessions");
    assert!(near(filter.x + filter.w, search.x), "{filter:?} {search:?}");
    assert!(near(search.x + search.w, width - FILL), "{search:?}");
    // the field takes that line, and moves nothing under it
    rig.click_label("Search sessions");
    rig.nudge();
    let field = parent(&rig, Role::TextField, "Search sessions");
    assert!(
        near(field.x, FILL) && near(field.x + field.w, width - FILL),
        "{field:?}"
    );
    assert!(
        near(field.y, search.y) && near(field.h, search.h),
        "{field:?}"
    );
    let text = node(&rig, Role::TextField, "Search sessions");
    assert!(near(text.x, TEXT + 16.0 + 8.0), "{text:?}");
}

#[test]
fn an_empty_search_goes_when_the_reader_leaves_it() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let has_field = |rig: &Rig| {
        let geometry = rig.script.handler().geometry();
        geometry
            .iter()
            .any(|n| n.role() == Role::TextField && n.label() == "Search sessions")
    };
    rig.click_label("Search sessions");
    rig.nudge();
    assert!(has_field(&rig));
    // words keep it, and Escape takes the words, then the field
    rig.type_text("zz");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(has_field(&rig), "Escape cleared the words");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.nudge();
    assert!(!has_field(&rig), "and then closed the field");
    // a click elsewhere closes an empty one
    rig.click_label("Search sessions");
    rig.nudge();
    rig.cmd('l', code::L);
    rig.nudge();
    rig.nudge();
    assert!(!has_field(&rig), "the keyboard went elsewhere");
}
