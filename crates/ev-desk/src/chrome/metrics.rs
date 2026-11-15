//! Sizes of the composer's parts and the details panel's lines, as the old viewer sets them
//! (`ev-view/src/composer.rs`). Kept apart from `theme` so the numbers of
//! the composer have one home.

/// The gap between the model and the effort picker (`gap_x_3`).
pub const PICKER_GAP: f32 = 12.0;
/// The least width of a picker's menu.
pub const MENU_MIN: f32 = 180.0;
/// The tallest a picker's list gets before it scrolls.
pub const MENU_MAX: f32 = 360.0;
/// A row of a picker's menu.
pub const MENU_ROW: f32 = 28.0;
/// Above the box: the gap to the feed (`pt_3`).
pub const TOP: f32 = 12.0;
/// Below the controls (`pb_4`).
pub const BOTTOM: f32 = 16.0;
/// The control row's least height.
pub const CONTROLS: f32 = 28.0;
/// Between the box and the control row (`mt_2`).
pub const CONTROLS_GAP: f32 = 8.0;
/// Send's and Stop's height.
pub const BUTTON: f32 = 30.0;

/// The details panel's lines: the old viewer leaves a line's height unset,
/// which is 1.618 of the text size, unrounded, so that rows add up to its
/// pitch (the window's theme rounds, and drifts a pixel per row).
pub const LINE_13: f32 = 21.034_44;
/// See [`LINE_13`], for 12-point text.
pub const LINE_12: f32 = 19.416_41;
