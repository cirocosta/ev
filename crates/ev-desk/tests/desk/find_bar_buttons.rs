//! The editor's find bar in the conversation's look (`chrome::search`
//! `editor_look`): a float 8 inside the text area's top and right edges,
//! a field a control tall, and Previous, Next and Close as 28-point ghost
//! icon buttons whose icons the desk paints in the bar's layer.

use crate::common;

use common::{Rig, journal_titled};
use ev_draw::geom::Rect;
use ev_host::code;
use ev_ui::Role;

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

#[test]
fn the_editors_find_bar_floats_in_the_popup_look_with_ghost_icon_buttons() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("A named session", &[("hi", "hello")]));
    rig.desk().open_file("notes.txt", 1);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    let before = rig.desk().documents_consumed();
    bus.answer_read(0, Ok(("abc\nabc\n", "v1")));
    rig.settle("the file is shown", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
    let text = rig
        .script
        .handler()
        .geometry()
        .iter()
        .filter(|n| n.role() == Role::TextField)
        .map(|n| n.rect())
        .max_by(|a, b| (a.w * a.h).total_cmp(&(b.w * b.h)))
        .expect("the text area");
    rig.cmd('f', code::F);
    rig.type_text("abc");
    rig.pump();
    // the text area keeps its place: the bar floats over it
    let after = rig
        .script
        .handler()
        .geometry()
        .iter()
        .filter(|n| n.role() == Role::TextField)
        .map(|n| n.rect())
        .max_by(|a, b| (a.w * a.h).total_cmp(&(b.w * b.h)))
        .expect("the text area");
    assert_eq!(after, text, "the bar does not push the text down");
    let field = node(&rig, Role::TextField, "Find");
    let close = node(&rig, Role::Button, "Close find");
    let previous = node(&rig, Role::Button, "Previous match");
    let next = node(&rig, Role::Button, "Next match");
    // the panel's padding is 4: its edges are 4 outside the controls
    assert!(near(field.y - 4.0, text.y + 8.0), "{field:?} in {text:?}");
    assert!(
        near(close.x + close.w + 4.0, text.x + text.w - 8.0),
        "{close:?} in {text:?}"
    );
    assert!(near(field.h, 28.0), "the field is a control tall");
    for (name, button) in [("Previous", previous), ("Next", next), ("Close", close)] {
        assert!(
            near(button.w, 28.0) && near(button.h, 28.0),
            "{name} {button:?}"
        );
    }
    assert!(near(next.x - (previous.x + previous.w), 8.0));
    // ghost: no fill at rest
    let filled = |r: Rect| {
        rig.script
            .handler()
            .presenter()
            .0
            .resolved()
            .map(|(instance, _)| instance)
            .filter(|i| i.glyph_slot().is_none())
            .any(|i| {
                let at = i.rect();
                near(at.x, r.x)
                    && near(at.y, r.y)
                    && near(at.w, r.w)
                    && i.fill_paint()
                        != ev_draw::color::Paint::Literal(ev_draw::color::Rgba::TRANSPARENT)
            })
    };
    for (name, button) in [("Previous", previous), ("Next", next), ("Close", close)] {
        assert!(!filled(button), "{name} is ghost");
    }
    // each button's icon is painted: a glyph centered in it
    let glyph_in = |r: Rect| {
        rig.script
            .handler()
            .presenter()
            .0
            .resolved()
            .map(|(instance, _)| instance)
            .filter(|i| i.glyph_slot().is_some())
            .any(|i| {
                let at = i.rect();
                near(at.w, 16.0)
                    && near(at.x + at.w / 2.0, r.x + r.w / 2.0)
                    && near(at.y + at.h / 2.0, r.y + r.h / 2.0)
            })
    };
    for (name, button) in [("Previous", previous), ("Next", next), ("Close", close)] {
        assert!(glyph_in(button), "{name} has its 16-point icon");
    }
}
