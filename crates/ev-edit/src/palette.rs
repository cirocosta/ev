//! The editor's colors: palette slots for the highlight roles and the
//! chrome, and the two themes' values.
//!
//! Chunks hold palette indices, never colors, so a theme switch rewrites
//! [`set_palette`]'s slots and rebuilds nothing. The slots start at
//! [`BASE`], clear of the toolkit's (0 to 9) and the application's.

use ev_draw::color::{Paint, Palette, PaletteIndex, Rgba};

use crate::highlight::Role;

/// The first slot the editor uses.
pub const BASE: u8 = 96;

/// The slot of a role's color.
pub const fn role_slot(role: Role) -> u8 {
    BASE + role as u8
}

/// A paint for a role.
pub const fn role_paint(role: Role) -> Paint {
    Paint::indexed(role_slot(role))
}

/// The slots of the chrome.
pub mod slot {
    use super::BASE;
    /// Line numbers.
    pub const GUTTER_TEXT: u8 = BASE + 16;
    /// The cursor's line number.
    pub const GUTTER_ACTIVE: u8 = BASE + 17;
    /// The gutter's background.
    pub const GUTTER_BG: u8 = BASE + 18;
    /// The cursor's line.
    pub const CURRENT_LINE: u8 = BASE + 19;
    /// The selection.
    pub const SELECTION: u8 = BASE + 20;
    /// Find matches: a fill light enough for every syntax color to read
    /// through, alone and under the selection.
    pub const FIND_MATCH: u8 = BASE + 21;
    /// The outline of the active find match: opaque, so the match the
    /// reader is on shows without a fill over its text.
    pub const FIND_ACTIVE: u8 = BASE + 22;
    /// The caret and the cursor block.
    pub const CARET: u8 = BASE + 23;
    /// Lines added since `HEAD`.
    pub const GIT_ADDED: u8 = BASE + 24;
    /// Lines modified since `HEAD`.
    pub const GIT_MODIFIED: u8 = BASE + 25;
    /// Deleted lines.
    pub const GIT_DELETED: u8 = BASE + 26;
    /// The scroll thumb.
    pub const THUMB: u8 = BASE + 27;
    /// The editor's body.
    pub const BODY: u8 = BASE + 28;
    /// The text of an unfocused cursor.
    pub const CARET_DIM: u8 = BASE + 29;
}

/// `(slot, rgba)` for the colors of a theme.
fn colors(dark: bool) -> Vec<(u8, u32)> {
    // roles in `Role::ALL` order, then the chrome
    if dark {
        vec![
            (role_slot(Role::Comment), 0x9d99_90ff),
            (role_slot(Role::String), 0x98c5_9fff),
            (role_slot(Role::Keyword), 0xc6a0_deff),
            (role_slot(Role::Number), 0xdcaa_78ff),
            (role_slot(Role::Type), 0x82c6_c2ff),
            (role_slot(Role::Function), 0x8ab4_f8ff),
            (role_slot(Role::Constant), 0xdcaa_78ff),
            (role_slot(Role::Property), 0xd8bd_86ff),
            (role_slot(Role::Operator), 0xe6e8_ebff),
            (role_slot(Role::Punctuation), 0xaeb3_baff),
            (role_slot(Role::Heading), 0xc6a0_deff),
            (role_slot(Role::Emphasis), 0xd8bd_86ff),
            (role_slot(Role::Link), 0x8ab4_f8ff),
            (slot::GUTTER_TEXT, 0x7a76_6fff),
            (slot::GUTTER_ACTIVE, 0xc0c5_ccff),
            (slot::GUTTER_BG, 0x1b1a_19ff),
            (slot::CURRENT_LINE, 0xffff_ff0d),
            (slot::SELECTION, 0xdca5_5c29),
            (slot::FIND_MATCH, 0xdca5_5c1f),
            (slot::FIND_ACTIVE, 0xdca5_5cff),
            (slot::CARET, 0xe8e6_e1ff),
            (slot::GIT_ADDED, 0x4cc3_8aff),
            (slot::GIT_MODIFIED, 0x8ab4_f8ff),
            (slot::GIT_DELETED, 0xef6b_6bff),
            (slot::THUMB, 0xffff_ff30),
            (slot::BODY, 0x1b1a_19ff),
            (slot::CARET_DIM, 0xe8e6_e170),
        ]
    } else {
        vec![
            (role_slot(Role::Comment), 0x726f_68ff),
            (role_slot(Role::String), 0x386b_43ff),
            (role_slot(Role::Keyword), 0x7841_8cff),
            (role_slot(Role::Number), 0x945b_20ff),
            (role_slot(Role::Type), 0x236e_72ff),
            (role_slot(Role::Function), 0x3567_adff),
            (role_slot(Role::Constant), 0x945b_20ff),
            (role_slot(Role::Property), 0x805f_25ff),
            (role_slot(Role::Operator), 0x1b1d_21ff),
            (role_slot(Role::Punctuation), 0x4a50_58ff),
            (role_slot(Role::Heading), 0x7841_8cff),
            (role_slot(Role::Emphasis), 0x805f_25ff),
            (role_slot(Role::Link), 0x3567_adff),
            (slot::GUTTER_TEXT, 0x8784_7cff),
            (slot::GUTTER_ACTIVE, 0x3a3f_47ff),
            (slot::GUTTER_BG, 0xf7f6_f2ff),
            (slot::CURRENT_LINE, 0x0000_0009),
            (slot::SELECTION, 0x9a62_1829),
            (slot::FIND_MATCH, 0x9a62_181f),
            (slot::FIND_ACTIVE, 0x9a62_18ff),
            (slot::CARET, 0x2a29_26ff),
            (slot::GIT_ADDED, 0x1f9d_63ff),
            (slot::GIT_MODIFIED, 0x3567_adff),
            (slot::GIT_DELETED, 0xd33c_3cff),
            (slot::THUMB, 0x0000_0030),
            (slot::BODY, 0xf7f6_f2ff),
            (slot::CARET_DIM, 0x2a29_2670),
        ]
    }
}

/// Sets the editor's slots in `palette` for the dark or light theme.
pub fn set_palette(palette: &mut Palette, dark: bool) {
    for (slot, rgba) in colors(dark) {
        palette.set(PaletteIndex(slot), Rgba::hex(rgba));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_role_has_a_color_in_both_themes() {
        for dark in [true, false] {
            let mut p = Palette::default();
            set_palette(&mut p, dark);
            for role in Role::ALL {
                let c = p.get(PaletteIndex(role_slot(role)));
                assert_eq!(c.a, 255, "{role:?} dark={dark}");
            }
            assert_ne!(p.get(PaletteIndex(slot::SELECTION)), Rgba::TRANSPARENT);
        }
    }

    #[test]
    fn roles_are_told_apart_by_color() {
        let mut p = Palette::default();
        set_palette(&mut p, true);
        let c = |r| p.get(PaletteIndex(role_slot(r)));
        for (a, b) in [
            (Role::Keyword, Role::String),
            (Role::Comment, Role::String),
            (Role::Function, Role::Type),
            (Role::Number, Role::Keyword),
        ] {
            assert_ne!(c(a), c(b), "{a:?} {b:?}");
        }
    }
}
