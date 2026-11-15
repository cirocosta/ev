//! How the window looks: palettes for light and dark, the type scale, and
//! the spacing. Every paint in the window is a palette index, so a theme
//! switch replaces the palette and nothing else: no chunk is rebuilt, no
//! text is shaped again (rule 3 of the design).
//!
//! The colors follow the product (`ev-view-ui`'s warm palettes); the type
//! uses the system fonts because the new stack shapes with CoreText.

use ev_draw::color::{Paint, Palette, PaletteIndex, Rgba};
use ev_draw::text::{FontId, Shaper, TextStyle};
use ev_ui::{Theme, slot};

/// Palette slots the window adds to the toolkit's ten.
pub mod slots {
    /// Faint ink: tool targets, the muted marks.
    pub const FAINT: u8 = 16;
    /// A user message's tint.
    pub const BUBBLE: u8 = 17;
    /// Code and tool output blocks.
    pub const CODE_BG: u8 = 18;
    /// A running turn.
    pub const RUNNING: u8 = 19;
    /// An approval waits.
    pub const WAITING: u8 = 20;
    /// A question waits.
    pub const QUESTION: u8 = 21;
    /// A failure.
    pub const FAILED: u8 = 22;
    /// An idle session.
    pub const IDLE: u8 = 23;
    /// The session open in the active tab.
    pub const SELECTED: u8 = 24;
    /// Links and the primary action.
    pub const LINK: u8 = 25;
    /// The text on the accent fill.
    pub const ON_ACCENT: u8 = 26;
    /// Added lines of a diff.
    pub const ADDED: u8 = 27;
    /// Removed lines of a diff.
    pub const REMOVED: u8 = 28;
    /// A search match.
    pub const MATCH: u8 = 29;
    /// The search match the reader is on.
    pub const MATCH_CURRENT: u8 = 30;
    /// The placeholder paint of a surface.
    pub const PLACEHOLDER: u8 = 255;
}

/// The colors of a palette: `(slot, 0xRRGGBBAA)`.
fn colors(dark: bool) -> [(u8, u32); 17] {
    use slot::{ACCENT, BACKGROUND, BORDER, FOCUS, HOVER, PRESS, RAISED, SURFACE, TEXT, TEXT_DIM};
    if dark {
        [
            (BACKGROUND, 0x1b1a_19ff),
            (SURFACE, 0x1615_14ff),
            (RAISED, 0x2423_21ff),
            (TEXT, 0xe8e6_e1ff),
            (TEXT_DIM, 0x9d99_90ff),
            (ACCENT, 0xdca5_5cff),
            (BORDER, 0x2f2d_2aff),
            (HOVER, 0xffff_ff12),
            (PRESS, 0xffff_ff26),
            (FOCUS, 0x4c8d_ffff),
            (slots::FAINT, 0x8a87_7fff),
            (slots::BUBBLE, 0x2a29_27ff),
            (slots::CODE_BG, 0x2c2a_28ff),
            (slots::RUNNING, 0x86c7_9aff),
            (slots::WAITING, 0xdca5_5cff),
            (slots::QUESTION, 0x6ea2_ffff),
            (slots::FAILED, 0xee8f_86ff),
        ]
    } else {
        [
            (BACKGROUND, 0xf7f6_f2ff),
            (SURFACE, 0xefee_e9ff),
            (RAISED, 0xffff_ffff),
            (TEXT, 0x2a29_26ff),
            (TEXT_DIM, 0x726f_68ff),
            (ACCENT, 0xb074_26ff),
            (BORDER, 0xe2df_d8ff),
            (HOVER, 0x0000_0012),
            (PRESS, 0x0000_0026),
            (FOCUS, 0x3567_adff),
            (slots::FAINT, 0x8d8a_83ff),
            (slots::BUBBLE, 0xeceb_e6ff),
            (slots::CODE_BG, 0xece8_e2ff),
            (slots::RUNNING, 0x2d8a_4eff),
            (slots::WAITING, 0xb074_26ff),
            (slots::QUESTION, 0x2f6f_dfff),
            (slots::FAILED, 0xc04a_3eff),
        ]
    }
}

/// The slots of the second group: states, selection, links.
fn more(dark: bool) -> [(u8, u32); 8] {
    if dark {
        [
            (slots::IDLE, 0x6b68_62ff),
            (slots::SELECTED, 0x312f_2cff),
            (slots::LINK, 0x8ab4_f8ff),
            (slots::ON_ACCENT, 0x1b1a_19ff),
            (slots::ADDED, 0x86c7_9a29),
            (slots::REMOVED, 0xee8f_8629),
            (slots::MATCH, 0xdca5_5c59),
            (slots::MATCH_CURRENT, 0xdca5_5cd9),
        ]
    } else {
        [
            (slots::IDLE, 0xa3a0_99ff),
            (slots::SELECTED, 0xe2e0_d9ff),
            (slots::LINK, 0x3567_adff),
            (slots::ON_ACCENT, 0xffff_ffff),
            (slots::ADDED, 0x2d8a_4e26),
            (slots::REMOVED, 0xc04a_3e26),
            (slots::MATCH, 0xe3b8_4f8c),
            (slots::MATCH_CURRENT, 0xf0a0_2ae0),
        ]
    }
}

/// The palette of light or dark: the toolkit's slots and the window's.
pub fn palette(dark: bool) -> Palette {
    let mut palette = Palette::default();
    for (slot, rgba) in colors(dark).into_iter().chain(more(dark)) {
        palette.set(PaletteIndex(slot), Rgba::hex(rgba));
    }
    palette.set(PaletteIndex(slots::PLACEHOLDER), Rgba::hex(0x8088_8f40));
    palette
}

/// Both palettes, built once; a switch clones one of them.
#[derive(Clone)]
pub struct Palettes {
    light: Palette,
    dark: Palette,
}

impl Default for Palettes {
    fn default() -> Self {
        Self {
            light: palette(false),
            dark: palette(true),
        }
    }
}

impl Palettes {
    /// The palette for the appearance.
    pub fn get(&self, dark: bool) -> &Palette {
        if dark { &self.dark } else { &self.light }
    }
}

/// The toolkit's theme with the window's palette and sizes.
pub fn make_theme(shaper: &dyn Shaper, dark: bool) -> Theme {
    let mut theme = if dark {
        Theme::dark(shaper)
    } else {
        Theme::light(shaper)
    };
    theme.palette = palette(dark);
    let regular = shaper.font("system-ui", 400, false);
    let semibold = shaper.font("system-ui", 600, false);
    theme.body = TextStyle {
        font: regular,
        size: TEXT,
        line_height: TEXT_LINE,
        ..theme.body
    };
    theme.caption = TextStyle {
        font: regular,
        size: SMALL,
        line_height: SMALL_LINE,
        ..theme.caption
    };
    theme.heading = TextStyle {
        font: semibold,
        ..theme.heading
    };
    theme
}

/// Body text size and line height.
pub const TEXT: f32 = 13.5;
/// Body line height.
pub const TEXT_LINE: f32 = 20.0;
/// Secondary text size.
pub const SMALL: f32 = 12.0;
/// Secondary line height.
pub const SMALL_LINE: f32 = 16.0;
/// Monospace text size (tool lines, output).
pub const MONO: f32 = 12.0;
/// Monospace line height.
pub const MONO_LINE: f32 = 17.0;

/// Chrome sizes, in logical pixels.
pub mod size {
    /// The tab bar's height.
    pub const TABS: f32 = 38.0;
    /// One tab's width.
    pub const TAB: f32 = 172.0;
    /// The status bar's height.
    pub const STATUS: f32 = 24.0;
    /// The status line above the feed.
    pub const HEADER: f32 = 34.0;
    /// The sidebar header's height.
    pub const SIDEBAR_HEADER: f32 = 58.0;
    /// A sidebar row.
    pub const ROW: f32 = 50.0;
    /// The grip on the sidebar's edge.
    pub const GRIP: f32 = 5.0;
    /// Space left and right of the feed's text.
    pub const INSET: f32 = 28.0;
    /// The widest column of feed text.
    pub const MEASURE: f32 = 860.0;
}

/// The fonts the rows pick from. Inline spans mix them.
#[derive(Copy, Clone)]
pub struct Fonts {
    pub regular: FontId,
    pub bold: FontId,
    pub italic: FontId,
    pub bold_italic: FontId,
    pub mono: FontId,
    pub mono_bold: FontId,
}

/// The text styles of the rows and the chrome. `Copy`, so the pool's
/// painters hold their own.
#[derive(Copy, Clone)]
pub struct Styles {
    /// The fonts behind the styles.
    pub fonts: Fonts,
    /// Body text.
    pub body: TextStyle,
    /// Emphasized body text.
    pub bold: TextStyle,
    /// Row and header titles.
    pub title: TextStyle,
    /// A sidebar row's title: lighter than [`Styles::title`], which a
    /// session with a new result takes.
    pub row_title: TextStyle,
    /// Muted secondary text.
    pub small: TextStyle,
    /// Faint secondary text.
    pub faint: TextStyle,
    /// Monospace text.
    pub mono: TextStyle,
    /// Faint monospace text.
    pub mono_dim: TextStyle,
    /// The verb of a tool line.
    pub mono_verb: TextStyle,
    /// Muted body text (thinking).
    pub muted: TextStyle,
    /// Error text.
    pub error: TextStyle,
}

impl Styles {
    /// Styles for the fonts of `shaper`.
    pub fn new(shaper: &dyn Shaper) -> Styles {
        let regular = shaper.font("system-ui", 400, false);
        let semibold = shaper.font("system-ui", 600, false);
        let mono = shaper.font("ui-monospace", 400, false);
        let style = |font, size: f32, line: f32, slot: u8| TextStyle {
            font,
            size,
            line_height: line,
            paint: Paint::indexed(slot),
            underline: false,
            strike: false,
            background: None,
        };
        Styles {
            fonts: Fonts {
                regular,
                bold: semibold,
                italic: shaper.font("system-ui", 400, true),
                bold_italic: shaper.font("system-ui", 600, true),
                mono,
                mono_bold: shaper.font("ui-monospace", 600, false),
            },
            body: style(regular, TEXT, TEXT_LINE, slot::TEXT),
            bold: style(semibold, TEXT, TEXT_LINE, slot::TEXT),
            title: style(semibold, 13.0, 18.0, slot::TEXT),
            row_title: style(regular, 13.0, 18.0, slot::TEXT),
            small: style(regular, SMALL, SMALL_LINE, slot::TEXT_DIM),
            faint: style(regular, SMALL, SMALL_LINE, slots::FAINT),
            mono: style(mono, MONO, MONO_LINE, slot::TEXT),
            mono_dim: style(mono, MONO, MONO_LINE, slots::FAINT),
            mono_verb: style(mono, MONO, MONO_LINE, slot::TEXT_DIM),
            muted: style(regular, TEXT, TEXT_LINE, slot::TEXT_DIM),
            error: style(regular, SMALL, SMALL_LINE, slots::FAILED),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_palettes_fill_every_slot_the_window_uses() {
        for dark in [false, true] {
            let p = palette(dark);
            for slot in [
                slot::BACKGROUND,
                slot::TEXT,
                slots::BUBBLE,
                slots::RUNNING,
                slots::FAILED,
                slots::IDLE,
                slots::PLACEHOLDER,
            ] {
                assert_ne!(p.get(PaletteIndex(slot)), Rgba::TRANSPARENT, "{slot}");
            }
        }
        assert_ne!(
            palette(true).get(PaletteIndex(slot::BACKGROUND)),
            palette(false).get(PaletteIndex(slot::BACKGROUND))
        );
    }
}
