//! Sizes of the composer's parts and the details panel's lines. The
//! composer's are the design system's tokens, named for where they go,
//! so its numbers have one home.

use crate::theme::{height, space};

/// Between the pickers and the status after them: the ghost buttons'
/// own padding already parts the two pickers.
pub const PICKER_GAP: f32 = space::S12;
/// The least width of a picker's menu.
pub const MENU_MIN: f32 = 180.0;
/// The tallest a picker's list gets before it scrolls.
pub const MENU_MAX: f32 = 360.0;
/// A row of a picker's menu.
pub const MENU_ROW: f32 = 28.0;
/// Above the box: the gap to the feed.
pub const TOP: f32 = space::S12;
/// Below the controls.
pub const BOTTOM: f32 = space::S16;
/// The control row's least height.
pub const CONTROLS: f32 = height::CONTROL;
/// Between the box and the control row.
pub const CONTROLS_GAP: f32 = space::S8;
/// Between the rows stacked above the box (notices, pending inputs,
/// chips, the Plan line).
pub const STACK_GAP: f32 = space::S4;

/// The details panel's lines: the old viewer leaves a line's height unset,
/// which is 1.618 of the text size, unrounded, so that rows add up to its
/// pitch (the window's theme rounds, and drifts a pixel per row).
pub const LINE_13: f32 = 21.034_44;
/// See [`LINE_13`], for 12-point text.
pub const LINE_12: f32 = 19.416_41;
