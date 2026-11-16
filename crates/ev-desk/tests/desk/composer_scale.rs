//! The composer's edges, pinned to the feed's reading column: the box
//! hangs one reading bleed (12) outside the column on both sides, so its
//! text, the closed line's, the first picker's and the first slash
//! chip's labels sit on the column's edge; Send's box ends on the box's
//! right edge; every control is 28 tall; the control row is 8 below the
//! box, and a row stacked above it is 4 above.

use crate::common;

use common::Rig;
use ev_draw::geom::Rect;
use ev_host::code;
use ev_ui::Role;

const BLEED: f32 = 12.0;

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.51
}

/// The rectangle of the first node of `role` labelled `label`.
fn node(rig: &Rig, role: Role, label: &str) -> Rect {
    let geometry = rig.script.handler().geometry();
    geometry
        .iter()
        .find(|n| n.role() == role && n.label() == label)
        .map_or_else(|| panic!("no {role:?} {label:?}"), |n| n.rect())
}

/// The feed's reading column in the window: its left and its width.
fn column(rig: &Rig) -> (f32, f32) {
    let geometry = rig.script.handler().geometry();
    let feed = geometry
        .iter()
        .find(|n| n.role() == Role::List && n.rect().x > 100.0)
        .map(|n| n.rect())
        .expect("the feed");
    let (left, width) = ev_desk::feed::paint::column(feed.w);
    (feed.x + left, width)
}

fn idle() -> String {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");
    let text = std::fs::read_to_string(format!("{dir}/idle.jsonl")).expect("fixture");
    text.lines().take(10).collect::<Vec<_>>().join("\n")
}

#[test]
fn the_box_bleeds_12_past_the_feeds_column_and_the_controls_hang_on_it() {
    let (rig, _bus) = Rig::with_bus(&idle());
    let (left, width) = column(&rig);
    let field = node(&rig, Role::TextField, "Send a message");
    assert!(
        near(field.x, left - BLEED) && near(field.x + field.w, left + width + BLEED),
        "the box {field:?} on the column {left} + {width}"
    );
    let placeholder = node(&rig, Role::Label, "Send a message");
    assert!(near(placeholder.x, left), "{placeholder:?}");
    // the control row: 8 below the box, every control 28 tall
    // Send with nothing to send is drawn disabled: a group, not a button
    let send = node(&rig, Role::None, "Send");
    let pencil = node(&rig, Role::Button, "Draw a canvas");
    assert!(near(send.x + send.w, field.x + field.w), "{send:?}");
    for r in [send, pencil] {
        assert!(near(r.h, 28.0), "{r:?}");
        assert!(
            near(r.y - (field.y + field.h), 8.0),
            "{r:?} under {field:?}"
        );
    }
    assert!(near(pencil.w, 28.0), "{pencil:?}");
    // the first picker: its box on the box's edge, its label on the text
    // edge
    let geometry = rig.script.handler().geometry();
    let picker = geometry
        .iter()
        .filter(|n| n.role() == Role::Button)
        .map(|n| n.rect())
        .filter(|r| near(r.y, send.y) && r.x < left + width / 2.0)
        .min_by(|a, b| a.x.total_cmp(&b.x))
        .expect("a picker");
    assert!(
        near(picker.x, field.x) && near(picker.h, 28.0),
        "{picker:?}"
    );
}

#[test]
fn the_first_slash_chip_starts_on_the_text_edge_4_above_the_box() {
    let (mut rig, _bus) = Rig::with_bus(&idle());
    rig.cmd('l', code::L);
    rig.type_text("/");
    rig.pump();
    let (left, _) = column(&rig);
    let field = node(&rig, Role::TextField, "Send a message");
    let geometry = rig.script.handler().geometry();
    let first = geometry
        .iter()
        .filter(|n| n.role() == Role::Button && n.rect().y < field.y)
        .map(|n| n.rect())
        .filter(|r| r.y > field.y - 40.0)
        .min_by(|a, b| a.x.total_cmp(&b.x))
        .expect("a chip");
    assert!(
        near(first.x, left - BLEED) && near(first.h, 28.0),
        "{first:?} on {left}"
    );
    assert!(
        near(field.y - (first.y + first.h), 4.0),
        "{first:?} {field:?}"
    );
}

#[test]
fn the_closed_line_is_on_the_columns_edge() {
    let closed = r#"{"seq":11,"time":"2026-10-18T10:07:00Z","type":"close"}"#;
    let (rig, _bus) = Rig::with_bus(&format!("{}\n{closed}", idle()));
    let (left, _) = column(&rig);
    let line = node(&rig, Role::Label, "This session is closed");
    assert!(near(line.x, left), "{line:?} on {left}");
}
