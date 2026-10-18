//! The dark palette of the approved design.

use gpui::{Rgba, rgb};

pub fn ground() -> Rgba {
    rgb(0x0012_1418)
}

pub fn panel() -> Rgba {
    rgb(0x0018_1b21)
}

pub fn raised() -> Rgba {
    rgb(0x001f_232b)
}

pub fn border() -> Rgba {
    rgb(0x002b_3039)
}

pub fn selected() -> Rgba {
    rgb(0x0026_3049)
}

pub fn text() -> Rgba {
    rgb(0x00e3_e6ec)
}

pub fn muted() -> Rgba {
    rgb(0x009a_a1ad)
}

pub fn accent() -> Rgba {
    rgb(0x007f_b0ff)
}

pub fn tool() -> Rgba {
    rgb(0x00f2_a65a)
}

pub fn danger() -> Rgba {
    rgb(0x00ff_8a80)
}

pub const SANS: &str = "Helvetica Neue";
pub const MONO: &str = "Menlo";
