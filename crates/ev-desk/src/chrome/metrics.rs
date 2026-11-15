//! Sizes of the composer's parts, as the old viewer sets them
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
