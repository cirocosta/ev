//! Geometry of the composer's parts.

use crate::theme::{height, space};

/// Between the pickers and the status after them: the ghost buttons'
/// own padding already parts the two pickers.
pub const PICKER_GAP: f32 = space::S12;
/// The least width of a picker's menu.
pub const MENU_MIN: f32 = 180.0;
/// The tallest a picker's list gets before it scrolls.
pub const MENU_MAX: f32 = 420.0;
/// The widest a menu's reason gets before it wraps.
pub const REASON_MAX: f32 = 340.0;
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
