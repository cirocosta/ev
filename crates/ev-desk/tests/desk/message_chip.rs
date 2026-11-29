//! The Copy and Fork chip never covers a message's text: it sits outside
//! the column's right edge when the window has room, else in the gap
//! above the message's first line.

use crate::common;

use common::{Rig, journal};
use ev_live::RowBody;
use ev_live::row::model::Role;

fn user_row(rig: &mut Rig) -> u64 {
    rig.desk()
        .feed()
        .expect("feed")
        .snapshot()
        .rows
        .iter()
        .find(|r| matches!(&*r.body, RowBody::Text(t) if t.role == Role::User))
        .expect("a prompt")
        .id
        .0
}

/// Hovers the prompt in a window `width` wide and returns the chip's
/// rectangle and the prompt's text region.
fn chip_and_text(width: f32) -> (ev_draw::geom::Rect, ev_draw::geom::Rect) {
    let mut rig = Rig::with_journal(&journal(&[("a prompt that is here", "an answer")]));
    rig.send(ev_host::Event::Resized {
        size: (width, 900.0),
        scale: 2.0,
    });
    rig.pump();
    let id = user_row(&mut rig);
    let row = rig
        .desk()
        .feed()
        .expect("feed")
        .view()
        .surface()
        .row_rect(id)
        .expect("a rect");
    rig.send(ev_host::Event::Pointer(ev_host::Pointer::new(
        ev_host::PointerKind::Moved,
        (row.x + 100.0, row.y + row.h - 6.0),
    )));
    rig.pump();
    let (left, w) = ev_desk::feed::paint::column(row.w);
    let (x, y, _, ch) = rig.rect_of("Copy message").expect("the chip");
    let (fx, _, fw, _) = rig
        .rect_of("Fork from this turn")
        .expect("the fork control");
    let chip = ev_draw::geom::Rect::new(x - 4.0, y, (fx + fw) - x + 8.0, ch);
    // the text is below the gap above the row's first line (16)
    let text = ev_draw::geom::Rect::new(row.x + left, row.y + 16.0, w, row.h - 16.0);
    (chip, text)
}

#[test]
fn the_chip_is_beside_the_column_when_the_window_has_room_and_above_it_when_not() {
    for width in [1500.0, 1000.0] {
        let (chip, text) = chip_and_text(width);
        assert!(
            chip.x >= text.x + text.w - 0.5 || chip.y + chip.h <= text.y + 0.5,
            "{width}: the chip {chip:?} covers the text {text:?}"
        );
        // and it stays level with the message or above, never inside
        assert!(chip.y <= text.y + 0.5, "{width}: {chip:?} {text:?}");
    }
}
