//! The attachments of a message or a tool result, as the product shows
//! them: an image as a rounded thumbnail, 80 points tall and at most 240
//! wide, that a click opens in the preview over the window; any other
//! file as a chip with its name and size.
//!
//! The thumbnail has the size the attachment's width and height give,
//! whether or not its pixels have arrived, so the row never moves: the
//! chunk holds the draw by the image's key (the blob reference) and the
//! renderer shows the picture when the store has it. A load that fails
//! draws the box with the reason instead, and the row paints again when
//! the store says so. Things that wrap follow the column: the items flow
//! left to right and a new line starts when one does not fit.

use ev_draw::color::{Paint, Rgba};
use ev_draw::geom::Rect;
use ev_draw::image::{ImageStyle, Placed, place_image_with};
use ev_draw::instance::Instance;
use ev_live::SessionKey;
use ev_live::row::{AttachmentRef, AttachmentsRow};
use ev_ui::slot;

use super::{Canvas, fmt, tint};
use crate::feed::hit::Hit;
use crate::pictures::{Variant, thumb_size};
use crate::theme::slots;

/// The gap between items, and between lines of them.
const GAP: f32 = crate::theme::space::S8;
/// A chip's height.
const CHIP: f32 = 28.0;
/// Space above the first line and below the last.
const MARGIN: (f32, f32) = (0.0, 0.0);
/// The widest a chip's name shows, in points.
const NAME_WIDTH: f32 = 220.0;

/// Whether the attachment is a picture the viewer can show.
pub fn is_image(item: &AttachmentRef) -> bool {
    item.mime.starts_with("image/")
}

/// The size of an item's box, before its chip text is measured: a
/// thumbnail's size, or a chip's guess.
fn guess(item: &AttachmentRef) -> (f32, f32) {
    if is_image(item) {
        thumb_size(item.width, item.height)
    } else {
        // a glyph, the name and the size at a typical width of a letter
        let letters = item.name.chars().count().min(32) as f32 + 8.0;
        (24.0 + letters * 6.5, CHIP)
    }
}

/// Where each item sits when they flow in `width`, and the height of it
/// all (margins included).
fn flow(sizes: &[(f32, f32)], width: f32) -> (Vec<(f32, f32)>, f32) {
    let (mut x, mut y, mut line) = (0.0_f32, MARGIN.0, 0.0_f32);
    let mut at = Vec::with_capacity(sizes.len());
    for &(w, h) in sizes {
        if x > 0.0 && x + w > width {
            x = 0.0;
            y += line + GAP;
            line = 0.0;
        }
        at.push((x, y));
        x += w + GAP;
        line = line.max(h);
    }
    (at, y + line + MARGIN.1)
}

/// The height of the row from the metadata, without measuring text.
pub fn estimate(row: &AttachmentsRow, width: f32) -> f32 {
    let sizes: Vec<_> = row.items.iter().map(guess).collect();
    flow(&sizes, width).1
}

/// The thumbnails and chips of one row.
pub fn attachments(c: &mut Canvas, row: &AttachmentsRow) -> f32 {
    let st = c.st;
    // a chip's real width, from its text
    let labels: Vec<String> = row
        .items
        .iter()
        .map(|item| {
            let name = c.fit(&item.name, st.small, NAME_WIDTH);
            format!("{name} \u{b7} {}", fmt::bytes(item.size))
        })
        .collect();
    let sizes: Vec<(f32, f32)> = row
        .items
        .iter()
        .zip(&labels)
        .map(|(item, label)| {
            if is_image(item) {
                thumb_size(item.width, item.height)
            } else {
                (c.width(label, st.small) + 36.0, CHIP)
            }
        })
        .collect();
    let (at, height) = flow(&sizes, c.w);
    let source = row.source.as_ref().unwrap_or(c.session);
    for (index, ((item, label), (&(w, h), &(dx, y)))) in row
        .items
        .iter()
        .zip(&labels)
        .zip(sizes.iter().zip(&at))
        .enumerate()
    {
        let rect = Rect::new(c.left + dx, y, w, h);
        if is_image(item) {
            thumbnail(c, source, item, rect, index);
        } else {
            c.framed(rect, slots::CODE_BG, slot::BORDER, 8.0);
            c.label(
                "\u{25A4}",
                tint(st.small, slots::FAINT),
                rect.x + 10.0,
                rect.y + 5.0,
            );
            c.label(
                label,
                tint(st.small, slot::TEXT_DIM),
                rect.x + 28.0,
                rect.y + 5.0,
            );
        }
    }
    height
}

/// One thumbnail: the picture, or the reason it is not there.
fn thumbnail(c: &mut Canvas, source: &SessionKey, item: &AttachmentRef, rect: Rect, index: usize) {
    let st = c.st;
    let size = (item.width > 0 && item.height > 0).then_some((item.width, item.height));
    let key = c.pictures.request(source, &item.blob, Variant::Thumb, size);
    let style = ImageStyle {
        radius: 8.0,
        placeholder: Paint::indexed(slots::CODE_BG),
        ..ImageStyle::default()
    };
    let placed = place_image_with(c.cx.builder, rect, key, c.pictures.store(), &style);
    match placed {
        Placed::Failed(reason) => {
            c.framed(rect, slots::CODE_BG, slots::FAILED, 8.0);
            let room = rect.w - 16.0;
            let heading = tint(st.small, slot::TEXT);
            let says = c.fit("Image failed", heading, room);
            c.label(&says, heading, rect.x + 8.0, rect.y + 8.0);
            let why = c.fit(&reason, st.small, room);
            c.label(&why, st.small, rect.x + 8.0, rect.y + 28.0);
            // the store reports the key if it is asked for again
            c.pictures.note(key, c.session, c.row.row_id());
        }
        placed => {
            if matches!(placed, Placed::Pending { .. }) {
                // a size the row guessed, or a load that may yet fail,
                // paints this row again
                c.pictures.note(key, c.session, c.row.row_id());
            }
            c.cx.builder.fore(
                Instance::quad(rect, Paint::Literal(Rgba::TRANSPARENT))
                    .radius(8.0)
                    .border(1.0, Paint::indexed(slot::BORDER)),
            );
            c.hit(rect, Hit::Preview(u32::try_from(index).unwrap_or(u32::MAX)));
        }
    }
}
