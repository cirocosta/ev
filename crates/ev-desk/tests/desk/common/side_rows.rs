//! Where the sidebar's session rows are in the window: tests that click a
//! row find it from the list's rectangle, not from a number that moves
//! whenever the header above the rows changes.

use super::Rig;
use ev_ui::Role;

/// The window y of the middle of the `line`-th line (0: the title, 1: the
/// project and machine) of the session row at `index`, for a list of
/// session rows scrolled to its top.
pub fn row_line_y(rig: &Rig, index: usize, line: usize) -> f32 {
    let geometry = rig.script.handler().geometry();
    let list = geometry
        .iter()
        .find(|n| n.role() == Role::List && n.rect().x < 1.0)
        .map(|n| n.rect())
        .expect("the sidebar's list");
    let row = ev_desk::sidebar::ROW;
    // a row: 8 of padding, an 18-point title line, a 14-point line
    let middle = if line == 0 {
        8.0 + 9.0
    } else {
        8.0 + 18.0 + 7.0
    };
    // rows are stacked whole counts of points from the list's top
    #[allow(clippy::cast_precision_loss)]
    let top = list.y + row * index as f32;
    top + middle
}
