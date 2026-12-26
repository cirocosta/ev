//! The files a turn changed, over its last line: how many and by how much,
//! then a row for each that opens its diff. The first few are listed; the
//! rest are in the review that "Review changes" opens.

use ev_draw::geom::Rect;
use ev_live::row::EditedFile;

use super::{Canvas, LABEL, fmt, tint};
use crate::feed::hit::Hit;
use crate::theme::{height, radius, role, slots, space};

const HEAD: f32 = height::LIST + space::S4;
const ROW: f32 = height::CONTROL;
/// The files a card lists before it sums the rest.
const LISTED: usize = 6;
const FOOT: f32 = space::S4;
const BELOW: f32 = space::S12;

/// How many files a card lists, and whether a line sums the others: one
/// file more than fits is listed instead of a line that says so.
fn listed(files: usize) -> (usize, bool) {
    if files <= LISTED + 1 {
        (files, false)
    } else {
        (LISTED, true)
    }
}

/// The room the card takes, with the space below it.
#[allow(clippy::cast_precision_loss)]
pub fn height(files: usize) -> f32 {
    if files == 0 {
        return 0.0;
    }
    let (rows, more) = listed(files);
    HEAD + (rows + usize::from(more)) as f32 * ROW + FOOT + BELOW
}

/// Paints the card of `files`; returns its reserved room and painted end.
#[allow(clippy::cast_precision_loss)]
pub fn card(c: &mut Canvas, files: &[EditedFile]) -> (f32, f32) {
    let room = height(files.len());
    if files.is_empty() {
        return (0.0, 0.0);
    }
    let st = c.st;
    let (x, right) = (c.left, c.right());
    let (from, to) = (x + space::S12, right - space::S12);
    let frame = Rect::new(x, 0.0, right - x, room - BELOW);
    c.framed(frame, role::BG, role::LINE, radius::BLOCK);

    let y = (HEAD - LABEL) / 2.0;
    let mut end = to;
    let review = "Review changes";
    let width = c.width(review, st.small);
    end -= width;
    c.label(review, tint(st.small, slots::LINK), end, y);
    c.hit(
        Rect::new(end - space::S8, 0.0, width + space::S8 + space::S12, HEAD),
        Hit::ReviewEdits,
    );
    end -= space::S16;
    let title = match files {
        [_] => "Edited 1 file".to_owned(),
        files => format!("Edited {} files", files.len()),
    };
    let ink = tint(super::activity_title(&st), role::TEXT);
    let title = c.fit(&title, ink, (end - from).max(0.0)).into_owned();
    let mut at = from + c.label(&title, ink, from, y) + space::S12;
    let added = files.iter().map(|file| file.added).sum();
    let removed = files.iter().map(|file| file.removed).sum();
    let (plus, minus) = fmt::counts(added, removed);
    for (words, ink) in [(plus, slots::RUNNING), (minus, slots::FAILED)] {
        let ink = tint(st.small, ink);
        if !words.is_empty() && at + c.width(&words, ink) <= end {
            at += c.label(&words, ink, at, y) + space::S4;
        }
    }

    let (rows, more) = listed(files.len());
    for (index, file) in files[..rows].iter().enumerate() {
        let top = HEAD + index as f32 * ROW;
        let y = top + (ROW - LABEL) / 2.0;
        let edge = super::tool::right_side(
            c,
            ("", slots::FAINT),
            "",
            (file.added, file.removed),
            (to, y),
        );
        let (folder, name) = file
            .shown
            .rsplit_once('/')
            .map_or(("", &*file.shown), |(folder, name)| (folder, name));
        let room = (edge - from).max(0.0);
        let name_ink = tint(st.small, role::TEXT);
        let quiet = tint(st.small, role::TEXT_2);
        let name = c.fit(name, name_ink, room).into_owned();
        let mut at = from;
        if !folder.is_empty() {
            // the name is what tells files apart: the folder gives way
            let left = room - c.width(&name, name_ink);
            let folder = c.fit(&format!("{folder}/"), quiet, left).into_owned();
            if left > space::S16 {
                at += c.label(&folder, quiet, at, y);
            }
        }
        c.label(&name, name_ink, at, y);
        c.hit(
            Rect::new(x, top, right - x, ROW),
            Hit::Edited(u32::try_from(index).unwrap_or(u32::MAX)),
        );
    }
    if more {
        let top = HEAD + rows as f32 * ROW;
        let words = format!("{} more files", files.len() - rows);
        c.label(
            &words,
            tint(st.small, role::TEXT_2),
            from,
            top + (ROW - LABEL) / 2.0,
        );
        c.hit(Rect::new(x, top, right - x, ROW), Hit::ReviewEdits);
    }
    (room, frame.max().y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_file_too_many_is_listed_and_more_are_summed() {
        assert_eq!(listed(6), (6, false));
        assert_eq!(listed(7), (7, false));
        assert_eq!(listed(8), (6, true));
        assert_eq!(height(0).to_bits(), 0.0_f32.to_bits());
        assert_eq!(height(7).to_bits(), height(8).to_bits());
    }
}
