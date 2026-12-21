//! Where the sidebar's session rows are in the window: tests that click a
//! row find it from the list's rectangle, not from a number that moves
//! whenever the header above the rows changes.

use super::Rig;
use ev_ui::Role;

/// The window y of the middle of the session row at `index`, for a list of
/// session rows scrolled to its top.
pub fn row_y(rig: &Rig, index: usize) -> f32 {
    let geometry = rig.script.handler().geometry();
    let list = geometry
        .iter()
        .find(|n| n.role() == Role::List && n.rect().x < 1.0)
        .map(|n| n.rect())
        .expect("the sidebar's list");
    let row = ev_desk::sidebar::ROW;
    // rows are stacked whole counts of points from the list's top
    #[allow(clippy::cast_precision_loss)]
    let top = list.y + row * index as f32;
    top + row / 2.0
}
