//! the sixteen colors a terminal program names, and the rest of its palette.
//!
//! the first sixteen come from the same warm colors as the window, so a
//! terminal looks like part of ev rather than a borrowed theme. indices 16 to
//! 231 are the usual 6x6x6 cube and 232 to 255 the grayscale ramp, both
//! computed rather than tabulated. a program's own truecolor goes through
//! untouched, and `OSC 4` overrides ride on top of all of it.

use alacritty_terminal::vte::ansi::{Color, NamedColor};
use ev_gui::{Hsla, Rgba, rgb};
use ev_view_ui::theme;

/// the normal and bright form of each of the eight ANSI colors.
const ANSI: [(u32, u32); 16] = [
    (0x0042_3f3a, 0x002a_2926), // black
    (0x00c0_4a3e, 0x00b0_4136), // red
    (0x004f_8a5a, 0x003f_7a4a), // green
    (0x00a8_7a2e, 0x0094_6a22), // yellow
    (0x003f_6689, 0x0035_5c80), // blue
    (0x0090_5a94, 0x0080_4c86), // magenta
    (0x003f_7f86, 0x0033_6f76), // cyan
    (0x00bf_bab0, 0x00a3_9e95), // white
    (0x0068_645d, 0x005a_564f), // bright black
    (0x00dc_5f52, 0x00c9_5146), // bright red
    (0x006d_ab78, 0x0058_9663), // bright green
    (0x00dc_a55c, 0x00b0_7426), // bright yellow
    (0x006f_9ac2, 0x005f_8ab4), // bright blue
    (0x00c0_8ac4, 0x00a8_72ac), // bright magenta
    (0x006f_a8b0, 0x005a_96a0), // bright cyan
    (0x00e8_e6e1, 0x0072_6f68), // bright white
];

/// one entry of the 256-color palette.
pub fn slot(slot: u8) -> Rgba {
    if slot < 16 {
        let (dark, light) = ANSI[usize::from(slot)];
        return rgb(if theme::is_dark() { dark } else { light });
    }
    if slot < 232 {
        let level = u32::from(slot) - 16;
        let step = |value: u32| {
            if value == 0 { 0 } else { 0x37 + value * 0x28 }
        };
        let r = step(level / 36);
        let g = step(level % 36 / 6);
        let b = step(level % 6);
        return rgb(r << 16 | g << 8 | b);
    }
    let level = u32::from(slot) - 232;
    let value = 0x08 + level * 0x0a;
    rgb(value << 16 | value << 8 | value)
}

/// the color a cell names, resolved on the viewer's palette.
pub fn color(color: Color) -> Hsla {
    match color {
        Color::Spec(value) => {
            rgb(u32::from(value.r) << 16 | u32::from(value.g) << 8 | u32::from(value.b)).into()
        }
        Color::Indexed(value) => slot(value).into(),
        Color::Named(name) => named(name).into(),
    }
}

/// the rgb a color query answers with, in the form the query asked for.
pub fn rgb_of(index: usize) -> (u8, u8, u8) {
    let color = u8::try_from(index).map_or(theme::accent(), slot);
    let color = u32::from(color);
    ((color >> 16) as u8, (color >> 8) as u8, color as u8)
}

fn named(name: NamedColor) -> Rgba {
    match name {
        NamedColor::Background => theme::panel(),
        NamedColor::Foreground | NamedColor::BrightForeground => theme::text(),
        NamedColor::Cursor => theme::accent(),
        NamedColor::DimForeground => theme::muted(),
        other => slot(ansi_index(other)),
    }
}

fn ansi_index(name: NamedColor) -> u8 {
    match name {
        NamedColor::Black => 0,
        NamedColor::Red => 1,
        NamedColor::Green => 2,
        NamedColor::Yellow => 3,
        NamedColor::Blue => 4,
        NamedColor::Magenta => 5,
        NamedColor::Cyan => 6,
        NamedColor::BrightBlack => 8,
        NamedColor::BrightRed => 9,
        NamedColor::BrightGreen => 10,
        NamedColor::BrightYellow => 11,
        NamedColor::BrightBlue => 12,
        NamedColor::BrightMagenta => 13,
        NamedColor::BrightCyan => 14,
        NamedColor::BrightWhite => 15,
        _ => 7,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cube_and_ramp_land_on_their_ends() {
        // 16 is the cube's black corner and 231 its white one.
        assert_eq!(slot(16), rgb(0x0000_0000));
        assert_eq!(slot(231), rgb(0x00ff_ffff));
        // 232 starts the ramp and 255 ends it.
        assert_eq!(slot(232), rgb(0x0008_0808));
        assert_eq!(slot(255), rgb(0x00ee_eeee));
    }
}
