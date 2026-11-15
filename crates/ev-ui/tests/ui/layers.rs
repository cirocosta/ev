//! Paint order across layers, read back from the null renderer: the tree
//! is layer 0, each float starts a layer above it, and inside a layer the
//! order is back, mid (hover), fore (text), over (focus rings). Also
//! floats clipped to a node, and chunks rebuilt after an atlas epoch.

// slots hold small whole-number positions and clips, so exact compares are right
#![allow(clippy::float_cmp)]

use crate::common;

use std::cell::Cell;
use std::rc::Rc;

use common::Rig;
use common::events::{key_down, key_up, pointer_move};
use ev_draw::atlas::{Atlas, Bitmap, GlyphKey};
use ev_draw::color::{Paint, Rgba};
use ev_draw::frame::Slot;
use ev_draw::geom::{Point, Rect};
use ev_draw::instance::Instance;
use ev_draw::text::{FontId, TextStyle};
use ev_host::Key;
use ev_ui::{Align, Anchor, Id, Role, Sizing, Style, Ui};

const MENU_FILL: Rgba = Rgba::new(10, 20, 30, 255);

fn text() -> TextStyle {
    TextStyle {
        font: FontId(0),
        size: 10.0,
        line_height: 12.0,
        paint: Paint::indexed(3),
        underline: false,
        strike: false,
        background: None,
    }
}

fn drawn(rig: &Rig) -> Vec<(Instance, Slot)> {
    rig.driver().presenter().0.resolved().collect()
}

fn position(all: &[(Instance, Slot)], what: impl Fn(&Instance) -> bool) -> usize {
    all.iter()
        .position(|(i, _)| what(i))
        .unwrap_or_else(|| panic!("nothing matched in {} instances", all.len()))
}

fn is_ring(i: &Instance) -> bool {
    i.glyph_slot().is_none() && i.border_width() > 0.0
}

fn is_menu_fill(i: &Instance) -> bool {
    i.fill_paint() == Paint::Literal(MENU_FILL)
}

fn menu_style() -> Style {
    Style::column()
        .size(Sizing::Fixed(60.0), Sizing::Fixed(30.0))
        .fill(MENU_FILL)
}

#[test]
fn a_focus_ring_in_the_tree_is_covered_by_a_menu_above_it() {
    let mut rig = Rig::new(300.0, 200.0, 1.0, |ui: &mut Ui| {
        let button = Style::row().size(Sizing::Fixed(100.0), Sizing::Fixed(40.0));
        ui.clickable(Id::new("button"), Role::Button, "b", &button, |_, _| {});
        ui.floating(
            Id::new("menu"),
            Anchor::Point(Point::new(10.0, 10.0)),
            &menu_style(),
            |_| {},
        );
    });
    rig.send(key_down(Key::Tab));
    rig.send(key_up(Key::Tab));
    rig.settle();
    let all = drawn(&rig);
    let (under, over) = (position(&all, is_ring), position(&all, is_menu_fill));
    assert!(
        under < over,
        "the ring ({under}) is under the menu ({over})"
    );
}

#[test]
fn a_hover_highlight_in_a_menu_lies_under_its_text_and_over_its_fill() {
    let mut rig = Rig::new(300.0, 200.0, 1.0, |ui: &mut Ui| {
        ui.floating(
            Id::new("menu"),
            Anchor::Point(Point::new(10.0, 10.0)),
            &menu_style(),
            |ui| {
                let row = Style::row().size(Sizing::GROW, Sizing::Fixed(14.0));
                ui.clickable(Id::new("item"), Role::MenuItem, "item", &row, |ui, _| {
                    ui.label(Id::new("l"), "item", &text(), false);
                });
            },
        );
    });
    rig.send(pointer_move(20.0, 15.0));
    rig.settle();
    let hover = rig.driver().theme().hover;
    let all = drawn(&rig);
    let fill = position(&all, is_menu_fill);
    let light = position(&all, |i| {
        i.glyph_slot().is_none() && i.fill_paint() == hover
    });
    let glyph = position(&all, |i| i.glyph_slot().is_some());
    assert!(fill < light, "hover ({light}) over the menu fill ({fill})");
    assert!(light < glyph, "hover ({light}) under the text ({glyph})");
}

/// A feed of 200 x 100, a clickable to its right, and a float anchored
/// inside the feed's corner that sticks out of it by 30 x 10.
fn clipped(hovered: Rc<Cell<bool>>) -> Rig {
    Rig::new(400.0, 200.0, 1.0, move |ui: &mut Ui| {
        ui.container(Id::new("row"), &Style::row(), |ui| {
            let feed = Style::row().size(Sizing::Fixed(200.0), Sizing::Fixed(100.0));
            ui.container(Id::new("feed"), &feed, |_| {});
            let beside = Style::row().size(Sizing::Fixed(100.0), Sizing::Fixed(100.0));
            let seen = hovered.clone();
            ui.clickable(
                Id::new("beside"),
                Role::Button,
                "b",
                &beside,
                move |_, r| {
                    seen.set(r.hovered);
                },
            );
            let corner = Anchor::Inside {
                id: Id::new("feed"),
                x: Align::End,
                y: Align::End,
                offset: Point::new(30.0, 10.0),
            };
            ui.floating_clipped(
                Id::new("jump"),
                corner,
                Id::new("feed"),
                &Style::column()
                    .size(Sizing::Fixed(80.0), Sizing::Fixed(30.0))
                    .fill(MENU_FILL),
                |_| {},
            );
        });
    })
}

#[test]
fn a_float_clipped_to_a_node_draws_inside_its_rectangle_only() {
    let rig = clipped(Rc::new(Cell::new(false)));
    // inside the feed's corner, shifted out by the offset
    let at = rig.rect(Id::new("jump")).expect("the float is laid out");
    assert_eq!([at.x, at.y, at.w, at.h], [150.0, 80.0, 80.0, 30.0]);
    let all = drawn(&rig);
    let (_, slot) = all
        .iter()
        .find(|(i, _)| is_menu_fill(i))
        .expect("the float's fill is drawn");
    assert_eq!(slot.clip, [0.0, 0.0, 200.0, 100.0]);
}

#[test]
fn a_clipped_float_blocks_input_only_inside_its_clip() {
    let hovered = Rc::new(Cell::new(false));
    let mut rig = clipped(hovered.clone());
    // under the float's part outside the feed: the clickable gets it
    rig.send(pointer_move(215.0, 90.0));
    rig.settle();
    assert!(hovered.get(), "the clipped part must not block");
    // under the float's part inside the feed: the float blocks it
    rig.send(pointer_move(190.0, 90.0));
    rig.settle();
    assert!(!hovered.get());
}

#[test]
fn a_clip_node_that_no_frame_knows_hides_the_float() {
    let rig = Rig::new(200.0, 100.0, 1.0, |ui: &mut Ui| {
        ui.floating_clipped(
            Id::new("jump"),
            Anchor::Point(Point::new(0.0, 0.0)),
            Id::new("missing"),
            &menu_style(),
            |_| {},
        );
    });
    let all = drawn(&rig);
    assert!(all.iter().all(|(i, _)| !is_menu_fill(i)));
}

/// An atlas of one tiny page, so that a few glyphs start a new epoch.
fn tiny() -> Atlas {
    Atlas::with_page_limit(32, 1)
}

fn bump_epoch(atlas: &Atlas) {
    let before = atlas.epoch();
    for glyph in 0..10_000 {
        let key = GlyphKey {
            font: FontId(9),
            glyph,
            size_q: 120,
            subpixel: 0,
        };
        atlas.glyph(key, &mut |b: &mut Bitmap| {
            b.width = 16;
            b.height = 16;
            b.data.resize(256, 0xFF);
        });
        if atlas.epoch() != before {
            return;
        }
    }
    panic!("the atlas never started a new epoch");
}

#[test]
fn a_chunk_from_an_earlier_atlas_epoch_is_rebuilt() {
    let atlas = tiny();
    let mut rig = Rig::with_atlas(200.0, 100.0, 1.0, atlas.clone(), |ui: &mut Ui| {
        ui.label(Id::new("t"), "hello", &text(), false);
    });
    // a steady frame rebuilds nothing
    rig.send(ev_host::Event::Visibility(true));
    rig.settle();
    assert_eq!(rig.stats().layers_rebuilt, 0);
    bump_epoch(&atlas);
    rig.send(ev_host::Event::Visibility(true));
    rig.settle();
    assert_eq!(rig.stats().layers_rebuilt, 1, "the stale chunk is rebuilt");
    rig.send(ev_host::Event::Visibility(true));
    rig.settle();
    assert_eq!(rig.stats().layers_rebuilt, 0, "and then it is steady again");
}

#[test]
fn an_app_draws_into_a_floats_layer_above_the_floats_fill() {
    let mut rig = Rig::new(300.0, 200.0, 1.0, |ui: &mut Ui| {
        ui.floating(
            Id::new("menu"),
            Anchor::Point(Point::new(10.0, 10.0)),
            &menu_style(),
            |_| {},
        );
    });
    let seen = Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = Rc::clone(&seen);
    let mark = Rgba::new(250, 0, 0, 255);
    rig.app().paint = Some(Box::new(move |cx| {
        // the app's own paint lies under every float
        let slot = cx
            .frame()
            .slot(Slot::new(Point::default(), Rect::default(), 1.0));
        let quad = Instance::quad(Rect::new(12.0, 12.0, 4.0, 4.0), Paint::Literal(mark));
        cx.frame().mid(quad, slot);
    }));
    rig.app().paint_float = Some(Box::new(move |cx, float| {
        log.borrow_mut().push((float, cx.rect(float)));
        let slot = cx
            .frame()
            .slot(Slot::new(Point::default(), Rect::default(), 1.0));
        cx.frame().mid(
            Instance::quad(
                Rect::new(14.0, 14.0, 4.0, 4.0),
                Paint::Literal(Rgba::new(0, 250, 0, 255)),
            ),
            slot,
        );
    }));
    // a key redraws the window
    rig.send(key_down(Key::Tab));
    rig.send(key_up(Key::Tab));
    rig.settle();
    let all = drawn(&rig);
    let seen = seen.borrow();
    let (id, rect) = seen.last().expect("called for the float");
    assert_eq!(*id, Id::new("menu"));
    assert_eq!(rect.expect("its rect").w, 60.0);
    let app_mark = position(&all, |i| i.fill_paint() == Paint::Literal(mark));
    let fill = position(&all, is_menu_fill);
    let from_float = position(&all, |i| {
        i.fill_paint() == Paint::Literal(Rgba::new(0, 250, 0, 255))
    });
    assert!(app_mark < fill, "the app's paint is under the float");
    assert!(fill < from_float, "the float's own paint is above its fill");
}
