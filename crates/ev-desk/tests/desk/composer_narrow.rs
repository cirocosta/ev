//! The composer in a narrow window (pose `209-composer-narrow-light`):
//! its box still hangs one reading bleed (12) past the feed's reading
//! column on both sides and its text sits on the column's edge, as at
//! the default width.

use crate::common;

use common::Rig;
use ev_draw::geom::Rect;
use ev_ui::Role;

const BLEED: f32 = 12.0;

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.51
}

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

#[test]
fn in_a_narrow_window_the_box_keeps_to_the_feeds_column() {
    let mut rig = Rig::with_journal(&common::journal(&[("hi", "hello")]));
    for width in [Rig::window_size().0, 640.0] {
        rig.resize(width, Rig::window_size().1);
        let (left, column_width) = column(&rig);
        if width < Rig::window_size().0 {
            assert!(column_width < 720.0, "at {width} the column is narrowed");
        }
        let field = node(&rig, Role::TextField, "Send a message, or / for commands");
        assert!(
            near(field.x, left - BLEED) && near(field.x + field.w, left + column_width + BLEED),
            "at {width}: the box {field:?} on the column {left} + {column_width}"
        );
        let placeholder = node(&rig, Role::Label, "Send a message, or / for commands");
        assert!(near(placeholder.x, left), "at {width}: {placeholder:?}");
    }
}
