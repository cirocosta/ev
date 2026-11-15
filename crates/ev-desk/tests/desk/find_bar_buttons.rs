//! The editor's find bar: Prev, Next and Close are 28 tall, with a fill
//! for the first two and none for Close at rest.

use crate::common;

use common::{Rig, journal_titled};
use ev_host::code;

#[test]
fn the_find_bar_buttons_are_28_tall_and_close_is_ghost() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("A named session", &[("hi", "hello")]));
    rig.desk().open_file("notes.txt", 1);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    let before = rig.desk().documents_consumed();
    bus.answer_read(0, Ok(("abc\nabc\n", "v1")));
    rig.settle("the file is shown", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
    rig.cmd('f', code::F);
    rig.pump();
    let fills = |rig: &Rig, label: &str| {
        let (left, top, width, height) = rig.rect_of(label).unwrap_or_else(|| panic!("no {label}"));
        assert!((height - 28.0).abs() < 0.6, "{label} is {height} tall");
        rig.script
            .handler()
            .presenter()
            .0
            .resolved()
            .map(|(instance, _)| instance)
            .filter(|i| i.glyph_slot().is_none())
            .any(|i| {
                let at = i.rect();
                (at.x - left).abs() < 0.6
                    && (at.y - top).abs() < 0.6
                    && (at.w - width).abs() < 0.6
                    && i.fill_paint()
                        != ev_draw::color::Paint::Literal(ev_draw::color::Rgba::TRANSPARENT)
            })
    };
    assert!(fills(&rig, "Prev"), "Prev has the secondary fill");
    assert!(fills(&rig, "Next"), "Next has the secondary fill");
    assert!(!fills(&rig, "Close"), "Close is ghost");
}
