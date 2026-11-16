//! The sidebar's scale. Every row of a 40-session directory with nested
//! children: a row's text starts on the sidebar's text edge (16) plus one
//! 16-point step a level and nowhere else, its right-aligned words end 16
//! from the right edge, a session's row is 48 tall and a "View more" row
//! 32, each estimated to the point. The header above the rows: its text,
//! icons and buttons share the same two edges (text at 16, fills at 8 from
//! either side) and its rows are 4 apart.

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
use ev_ui::Role;
use ev_ui::surface::{Prepare, PrepareCx};

const TEXT: f32 = 16.0;
const FILL: f32 = 8.0;
const STEP: f32 = 16.0;

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.51
}

#[test]
fn every_row_starts_on_its_levels_edge_ends_16_in_and_is_48_tall() {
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
    let (mut sessions, mut deeper, mut off) = (0, 0, Vec::new());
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
        let tall = if row.more.is_some() { 32.0 } else { 48.0 };
        if !near(prepared.height, tall) || (prepared.height - estimate).abs() > 0.01 {
            off.push(format!(
                "row {at}: painted {}, estimated {estimate}",
                prepared.height
            ));
        }
        let level = TEXT + STEP * f32::from(row.depth.min(6));
        let texts = prepared.chunk.texts();
        let left = texts.iter().map(|t| t.origin.x).fold(f32::MAX, f32::min);
        if !near(left, level) {
            off.push(format!("row {at} at depth {}: text at {left}", row.depth));
        }
        if row.more.is_some() {
            continue;
        }
        sessions += 1;
        deeper += usize::from(row.depth > 0);
        // the age and the state word end on the right text edge
        let right = texts
            .iter()
            .map(|t| t.origin.x + t.lines.size.w)
            .fold(0.0, f32::max);
        if !near(right, width - TEXT) {
            off.push(format!("row {at}: text ends at {right}"));
        }
    }
    assert!(
        sessions > 20 && deeper > 2,
        "{sessions} rows, {deeper} nested"
    );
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
fn the_header_shares_the_rows_edges_and_its_rows_are_4_apart() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let width = rig.desk().sidebar_width();
    // text on the text edge: the heading and the first filter's label
    let heading = node(&rig, Role::Label, "Sessions");
    assert!(near(heading.x, TEXT), "{heading:?}");
    let machines = node(&rig, Role::Button, "All machines");
    assert!(near(machines.x, FILL), "{machines:?}");
    let machines_text = node(&rig, Role::Label, "All machines");
    assert!(near(machines_text.x, TEXT), "{machines_text:?}");
    // the field's box on the fill edges, its text after a 16-point icon
    let field = parent(&rig, Role::TextField, "Search sessions");
    assert!(
        near(field.x, FILL) && near(field.x + field.w, width - FILL) && near(field.h, 28.0),
        "{field:?}"
    );
    let text = node(&rig, Role::TextField, "Search sessions");
    assert!(near(text.x, TEXT + 16.0 + 8.0), "{text:?}");
    // the buttons at the right end where the rows' cards end
    for (role, label) in [
        (Role::Button, "More"),
        (Role::Button, "Notification center"),
    ] {
        let r = node(&rig, role, label);
        assert!(near(r.x + r.w, width - FILL), "{label}: {r:?}");
    }
    let more = node(&rig, Role::Label, "More");
    assert!(near(more.x + more.w, width - TEXT), "{more:?}");
    // three control-tall rows, 4 apart
    let new = node(&rig, Role::Button, "New");
    let rows = [new, field, machines];
    for r in rows {
        assert!(near(r.h, 28.0), "{r:?}");
    }
    for pair in rows.windows(2) {
        assert!(near(pair[1].y - (pair[0].y + pair[0].h), 4.0), "{pair:?}");
    }
}

#[test]
fn the_filters_stack_when_both_labels_do_not_fit_beside_each_other() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let machines = node(&rig, Role::Button, "All machines");
    let projects = node(&rig, Role::Button, "All projects");
    assert!(near(machines.y, projects.y), "one row at 272");
    rig.desk().set_sidebar_width(200.0);
    rig.nudge();
    let machines = node(&rig, Role::Button, "All machines");
    let projects = node(&rig, Role::Button, "All projects");
    // two rows, 4 apart, both on the fill edge
    assert!(
        near(projects.y, machines.y + machines.h + 4.0)
            && near(machines.x, FILL)
            && near(projects.x, FILL),
        "{machines:?} {projects:?}"
    );
}
