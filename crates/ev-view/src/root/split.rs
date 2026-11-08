//! Where a dragged tab lands.
//!
//! The middle of a pane keeps the old gesture: the tab moves into that column.
//! The outer thirds split, so a drop beside a pane gives the tab a column of
//! its own. The zone is decided from the pointer alone, which makes the target
//! the same one the overlay shows.

use ev_gui::{Bounds, Pixels, Styled, div, prelude::*, px, relative};
use ev_view_ui::theme;

use super::workbench::Side;

/// the third of a column the pointer is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Zone {
    Left,
    Middle,
    Right,
}

impl Zone {
    /// the destination a drop here means, for a column.
    pub(super) fn destination(self, column: u64) -> super::TabDestination {
        match self {
            Self::Left => super::TabDestination::Split {
                column,
                side: Side::Left,
            },
            Self::Right => super::TabDestination::Split {
                column,
                side: Side::Right,
            },
            Self::Middle => super::TabDestination::Column(column),
        }
    }
}

/// which third of `bounds` sits at `x`.
pub(super) fn zone(x: Pixels, bounds: Bounds<Pixels>) -> Zone {
    // columns are at least 400 points wide, so a third is never a sliver.
    let at = (x - bounds.origin.x) / bounds.size.width;
    if at < 1. / 3. {
        Zone::Left
    } else if at > 2. / 3. {
        Zone::Right
    } else {
        Zone::Middle
    }
}

/// The side of the pane a split would open on, dimmed, with the tab's name in
/// it: the ghost the pointer carries, where it would land. It starts below
/// the bar and the strip, which keep meaning "into this column".
pub(super) fn overlay(side: Side, title: String) -> impl IntoElement {
    let mut panel = div()
        .debug_selector(|| "split-overlay".into())
        .absolute()
        .top(px(theme::BAR + theme::TABS))
        .bottom_0()
        .w(relative(0.5))
        // a tint, not a fill: the pane under it stays readable, and a
        // translucent quad never counts as an occluder that hides it.
        .bg(theme::fade(theme::selected(), 0.55))
        .flex()
        .items_center()
        .justify_center();
    panel = match side {
        Side::Left => panel.left_0(),
        Side::Right => panel.right_0(),
    };
    panel.child(
        div()
            .px_3()
            .py_1()
            .rounded_md()
            .bg(theme::raised())
            .border_1()
            .border_color(theme::border())
            .text_size(px(12.))
            .text_color(theme::text())
            .child(title),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds() -> Bounds<Pixels> {
        Bounds::new(
            ev_gui::point(px(0.), px(0.)),
            ev_gui::size(px(900.), px(600.)),
        )
    }

    #[test]
    fn the_outer_thirds_split_and_the_middle_moves() {
        assert_eq!(zone(px(120.), bounds()), Zone::Left);
        assert_eq!(zone(px(450.), bounds()), Zone::Middle);
        assert_eq!(zone(px(780.), bounds()), Zone::Right);
    }
}
