//! The attachments of a message or a tool result.

use ev_draw::geom::Rect;
use ev_live::row::AttachmentsRow;

use super::{Canvas, tint};
use crate::theme::slots;

const CHIP: f32 = 28.0;

/// The height of the row from its count.
pub fn estimate(row: &AttachmentsRow, _width: f32) -> f32 {
    CHIP + 8.0 + row.items.len() as f32 * 0.0
}

/// A chip with the name and size of each attachment.
pub fn attachments(c: &mut Canvas, row: &AttachmentsRow) -> f32 {
    let st = c.st;
    let mut x = c.left;
    for item in row.items.iter() {
        let text = format!("{} \u{b7} {}", item.name, item.size);
        let w = c.width(&text, st.small) + 20.0;
        c.framed(
            Rect::new(x, 4.0, w, CHIP),
            slots::CODE_BG,
            slots::FAINT,
            6.0,
        );
        c.label(&text, tint(st.small, slots::FAINT), x + 10.0, 9.0);
        x += w + 8.0;
    }
    CHIP + 8.0
}
