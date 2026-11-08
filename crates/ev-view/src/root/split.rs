//! Where a dragged tab lands.
//!
//! The middle of a pane keeps the old gesture: the tab moves into that column.
//! The outer thirds split, so a drop beside a pane gives the tab a column of
//! its own. The zone is decided from the pointer alone, which makes the target
//! the same one the overlay shows.

use ev_gui::{Bounds, Pixels, Styled, div, prelude::*, px, relative};
use ev_view_ui::theme;

pub(super) use super::workbench::Side;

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
    let width = bounds.size.width;
    if width <= px(0.) {
        return Zone::Middle;
    }
    // a very narrow column splits nowhere: its thirds are a few points wide.
    if width < px(120.) {
        return Zone::Middle;
    }
    let at = (x - bounds.origin.x) / width;
    if at < 1. / 3. {
        Zone::Left
    } else if at > 2. / 3. {
        Zone::Right
    } else {
        Zone::Middle
    }
}

/// The half a split would take, dimmed, with the tab's name where the pane
/// would be: the ghost the pointer carries, placed where it would land.
pub(super) fn overlay(side: Side, title: String) -> impl IntoElement {
    let mut panel = div()
        .debug_selector(|| "split-overlay".into())
        .absolute()
        .top_0()
        .bottom_0()
        .w(relative(0.5))
        .bg(theme::selected())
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

    #[test]
    fn a_column_too_narrow_to_split_keeps_the_move() {
        let narrow = Bounds::new(
            ev_gui::point(px(0.), px(0.)),
            ev_gui::size(px(80.), px(600.)),
        );
        assert_eq!(zone(px(2.), narrow), Zone::Middle);
    }
}
