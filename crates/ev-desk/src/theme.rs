//! How the window looks: palettes for light and dark, the type scale, and
//! the spacing. Every paint in the window is a palette index, so a theme
//! switch replaces the palette and nothing else: no chunk is rebuilt, no
//! text is shaped again (rule 3 of the design).
//!
//! Graphite and paper surfaces keep amber reserved for attention. The type
//! is IBM Plex Sans and Mono, which the window registers
//! with the CoreText shaper; a shaper without them draws the system fonts.

use ev_draw::color::{Paint, Palette, PaletteIndex, Rgba};
use ev_draw::text::{FontId, Shaper, TextStyle};
use ev_edit::palette::slot as edit;
use ev_ui::{Theme, slot};

/// Palette slots the window adds to the toolkit's ten.
pub mod slots {
    /// Faint ink: tool targets, the muted marks.
    pub const FAINT: u8 = 16;
    /// The quiet fill: one role for code, a hunk header and a hover.
    pub const FILL_1: u8 = 40;
    /// The fill of a selected row and of a hovered control: the text
    /// color at 10 to 11 percent.
    pub const FILL_2: u8 = 41;
    /// The edge of an input and of the jump button: stronger than the
    /// border.
    pub const LINE_STRONG: u8 = 42;
    /// A prompt's bubble: the text color at 10 to 11 percent, as the iOS
    /// app's `FillStrong`; its place at the right sets it apart from code.
    pub const BUBBLE: u8 = 59;
    /// The selected tab in the pane that receives commands.
    pub const ACTIVE_TAB: u8 = 60;
    /// The question button's fill under the pointer.
    pub const QUESTION_HOVER: u8 = 61;
    /// The question button's fill while it is down.
    pub const QUESTION_PRESSED: u8 = 62;
    /// Code and tool output blocks: [`FILL_1`].
    pub const CODE_BG: u8 = FILL_1;
    /// The code fill over the preview background, opaque across chunk joins.
    pub const PREVIEW_CODE_BG: u8 = 48;
    /// A running turn.
    pub const RUNNING: u8 = 19;
    /// An approval waits.
    pub const WAITING: u8 = 20;
    /// A question waits: the same blue as the answer mode.
    pub const QUESTION: u8 = LINK;
    /// A failure.
    pub const FAILED: u8 = 22;
    /// An idle session.
    pub const IDLE: u8 = 23;
    /// The session open in the active tab.
    pub const SELECTED: u8 = FILL_2;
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
    /// The text on the current match in a preview code fence.
    pub const MATCH_CURRENT_TEXT: u8 = 31;
    /// The text on the notification count's accent badge: the label of an
    /// accent fill.
    pub const ON_ATTENTION: u8 = ON_ACCENT;
    /// The fill behind inline code: [`FILL_1`].
    pub const CODE_TINT: u8 = FILL_1;
    /// The ink of code in a block: the text ink.
    pub const CODE_TEXT: u8 = ev_ui::slot::TEXT;
    /// The fill of a diff's hunk header: [`FILL_1`].
    pub const HUNK: u8 = FILL_1;
    /// The hairline of the jump-to-latest button: [`LINE_STRONG`].
    pub const JUMP_EDGE: u8 = LINE_STRONG;
    /// The words that changed in an added line: the added ink at 25
    /// percent, over the line's own tint.
    pub const ADDED_WORD: u8 = 36;
    /// The words that changed in a removed line, likewise.
    pub const REMOVED_WORD: u8 = 37;
    /// The activity bar's model stretches.
    pub const MODEL: u8 = 38;
    /// The activity bar's tool stretches.
    pub const TOOL: u8 = 39;
    /// Plan mode's violet (`144c5067:crates/ev-view-ui/src/theme.rs:226`).
    pub const PLANNING: u8 = 56;
    /// A goal's teal (`144c5067:crates/ev-view-ui/src/theme.rs:231`).
    pub const GOAL: u8 = 57;
    pub const FORK: u8 = 58;
    /// The ink button's fill under the pointer: the ink a step toward the
    /// background.
    pub const INK_HOVER: u8 = 43;
    /// The ink button's fill while it is down: two steps toward the
    /// background.
    pub const INK_PRESSED: u8 = 44;
    /// The amber button's fill under the pointer: the accent a step
    /// toward the darkest ink.
    pub const ACCENT_HOVER: u8 = 45;
    /// The amber button's fill while it is down.
    pub const ACCENT_PRESSED: u8 = 46;
    /// A floating surface's shadow: black at a low alpha, stronger in
    /// dark, where a lighter surface alone barely lifts.
    pub const SHADOW: u8 = 47;
    /// The placeholder paint of a surface.
    pub const PLACEHOLDER: u8 = 255;
}

/// The color roles of the design system (issue 874): what a color is for,
/// as a palette index. New code names a role, never a hex and never a
/// slot's old purpose; a role holds the value of the slot it points at.
/// Fills and lines are for surfaces; the text roles are for ink.
pub mod role {
    use super::slots;
    use ev_ui::slot;

    /// The window, the editor and the terminal.
    pub const BG: u8 = slot::BACKGROUND;
    /// The sidebar and the lists' regions.
    pub const BG_SIDE: u8 = slot::SURFACE;
    /// Floating surfaces and the composer's field only.
    pub const BG_RAISED: u8 = slot::RAISED;
    /// The quiet fill: a code block, a hunk header, a hover.
    pub const FILL_1: u8 = slots::FILL_1;
    /// The fill of a selected row and of a hovered control.
    pub const FILL_2: u8 = slots::FILL_2;
    /// The fill of a pressed control.
    pub const FILL_3: u8 = slot::PRESS;
    /// A separator and the edge of a floating surface.
    pub const LINE: u8 = slot::BORDER;
    /// The edge of an input.
    pub const LINE_STRONG: u8 = slots::LINE_STRONG;
    /// Primary ink.
    pub const TEXT: u8 = slot::TEXT;
    /// Second ink: anything a reader needs to read that is not primary.
    pub const TEXT_2: u8 = slot::TEXT_DIM;
    /// Faint ink: placeholders, disabled items, line numbers and
    /// timestamps that repeat what is shown elsewhere. Under 4.5:1.
    pub const TEXT_3: u8 = slots::FAINT;
    /// Attention, including approvals and the action that approves them.
    pub const ACCENT: u8 = slot::ACCENT;
    /// The label on an accent fill.
    pub const ON_ACCENT: u8 = slots::ON_ACCENT;
    /// The ink button's fill under the pointer.
    pub const INK_HOVER: u8 = slots::INK_HOVER;
    /// The ink button's fill while it is down.
    pub const INK_PRESSED: u8 = slots::INK_PRESSED;
    /// The amber button's fill under the pointer.
    pub const ACCENT_HOVER: u8 = slots::ACCENT_HOVER;
    /// The amber button's fill while it is down.
    pub const ACCENT_PRESSED: u8 = slots::ACCENT_PRESSED;
    /// A floating surface's shadow.
    pub const SHADOW: u8 = slots::SHADOW;
    /// Keyboard focus, links, and a modified file.
    pub const BLUE: u8 = slots::LINK;
    /// Question status, answer mode, and the answer button's fill.
    pub const QUESTION: u8 = slots::QUESTION;
    /// The question button's fill under the pointer.
    pub const QUESTION_HOVER: u8 = slots::QUESTION_HOVER;
    /// The question button's fill while it is down.
    pub const QUESTION_PRESSED: u8 = slots::QUESTION_PRESSED;
    /// Done, added, connected, verified.
    pub const SUCCESS: u8 = slots::RUNNING;
    /// Failed, removed, destructive.
    pub const DANGER: u8 = slots::FAILED;
    /// An added line's tint.
    pub const ADDED_BG: u8 = slots::ADDED;
    /// A removed line's tint.
    pub const REMOVED_BG: u8 = slots::REMOVED;
    /// The words that changed in an added line.
    pub const ADDED_WORD: u8 = slots::ADDED_WORD;
    /// The words that changed in a removed line.
    pub const REMOVED_WORD: u8 = slots::REMOVED_WORD;
    /// A search match.
    pub const FIND: u8 = slots::MATCH;
    /// The search match the reader is on.
    pub const FIND_CURRENT: u8 = slots::MATCH_CURRENT;
    /// The text on the current match in a preview code fence.
    pub const FIND_CURRENT_TEXT: u8 = slots::MATCH_CURRENT_TEXT;
    /// The activity bar's model stretches.
    pub const CHART_1: u8 = slots::MODEL;
    /// The activity bar's tool stretches.
    pub const CHART_2: u8 = slots::TOOL;
    /// Session profiler: provider, process and delegated activity bands.
    pub const PROFILE_MODEL: u8 = slots::LINK;
    pub const PROFILE_PROCESS: u8 = slots::GOAL;
    pub const PROFILE_DELEGATION: u8 = slots::PLANNING;
    /// Plan mode: its line, its box and its footer. Violet for now;
    /// whether modes keep a hue of their own is a decision of the color
    /// pass.
    pub const MODE_PLAN: u8 = slots::PLANNING;
    /// A goal's mode, likewise teal for now.
    pub const MODE_GOAL: u8 = slots::GOAL;
    /// A local fork draft, not a session mode.
    pub const MODE_FORK: u8 = slots::FORK;
    /// A human command on the session's machine.
    pub const MODE_SHELL: u8 = slots::LINK;
}

/// `(slot, dark rgba, light rgba)` for the window and its controls.
const COLORS: &[(u8, u32, u32)] = &[
    // toolkit colors and status inks
    (slot::BACKGROUND, 0x1819_1cff, 0xfafb_fcff),
    (slot::SURFACE, 0x2021_25ff, 0xeff1_f5ff),
    (slot::RAISED, 0x2526_2bff, 0xffff_ffff),
    (slot::TEXT, 0xeeee_f1ff, 0x2426_2dff),
    (slot::TEXT_DIM, 0xb0b2_bbff, 0x5357_62ff),
    (slot::ACCENT, 0xdca5_5cff, 0x975f_17ff),
    (slot::BORDER, 0x3435_3bff, 0xdde0_e6ff),
    (slot::HOVER, 0xeeee_f112, 0x2426_2d0f),
    (slot::PRESS, 0xeeee_f129, 0x2426_2d26),
    (slot::FOCUS, 0x8ab4_f8ff, 0x3567_adff),
    (slots::FAINT, 0x8d90_9bff, 0x7379_84ff),
    (slots::FILL_1, 0xeeee_f112, 0x2426_2d0f),
    (slots::BUBBLE, 0xeeee_f11c, 0x2426_2d1a),
    (slots::ACTIVE_TAB, 0x3a3c_45ff, 0xd2db_eaff),
    (slots::RUNNING, 0x86c7_9aff, 0x287a_45ff),
    (slots::WAITING, 0xdca5_5cff, 0x975f_17ff),
    (slots::FAILED, 0xee8f_86ff, 0xb843_3aff),
    // states, selection and accents
    (slots::IDLE, 0x8d90_9bff, 0x7379_84ff),
    (slots::FILL_2, 0xeeee_f11c, 0x2426_2d1a),
    (slots::LINK, 0x8ab4_f8ff, 0x3567_adff),
    (slots::ON_ACCENT, 0x1b1a_19ff, 0xffff_ffff),
    (slots::ADDED, 0x86c7_9a17, 0x287a_4517),
    (slots::REMOVED, 0xee8f_8617, 0xb843_3a17),
    (slots::MATCH, 0xdca5_5c59, 0xe3b8_4f8c),
    (slots::MATCH_CURRENT, 0xdca5_5cd9, 0xf0a0_2ae0),
    (slots::MATCH_CURRENT_TEXT, 0x1b1a_19ff, 0x2a29_26ff),
    (slots::LINE_STRONG, 0x4244_4dff, 0xcbcf_d8ff),
    (slots::ADDED_WORD, 0x86c7_9a40, 0x287a_4540),
    (slots::REMOVED_WORD, 0xee8f_8640, 0xb843_3a40),
    (slots::MODEL, 0x5561_78ff, 0xa9b3_c6ff),
    (slots::TOOL, 0xc993_50ff, 0xddab_68ff),
    // modes and shadow
    (slots::PLANNING, 0xb39d_dbff, 0x7050_a0ff),
    (slots::GOAL, 0x5ed6_c0ff, 0x0f76_6eff),
    (slots::FORK, 0xf0ae_67ff, 0xa24a_05ff),
    (slots::SHADOW, 0x0000_0073, 0x0000_0024),
];

/// `style` in the colour of palette slot `slot`, as a quieter or a
/// warning label is.
pub(crate) fn ink(style: &ev_draw::text::TextStyle, slot: u8) -> ev_draw::text::TextStyle {
    style.with_paint(ev_draw::color::Paint::indexed(slot))
}

/// Mermaid tiles share the page's opaque background in each theme.
pub(crate) fn mermaid_colors(dark: bool) -> ev_raster::diagram::Colors {
    use ev_raster::diagram::Colors;
    static PALETTES: std::sync::OnceLock<[Colors; 2]> = std::sync::OnceLock::new();
    PALETTES.get_or_init(|| {
        [false, true].map(|dark| {
            let bg = palette(dark).get(PaletteIndex(role::BG));
            let base = if dark {
                Colors::dark()
            } else {
                Colors::light()
            };
            base.with_canvas(ev_raster::Color::rgba(bg.r, bg.g, bg.b, bg.a))
        })
    })[usize::from(dark)]
}

/// The palette of light or dark: the toolkit's slots and the window's.
pub fn palette(dark: bool) -> Palette {
    let mut palette = Palette::default();
    for &(slot, dark_rgba, light_rgba) in COLORS {
        let rgba = if dark { dark_rgba } else { light_rgba };
        palette.set(PaletteIndex(slot), Rgba::hex(rgba));
    }
    palette.set(PaletteIndex(slots::PLACEHOLDER), Rgba::hex(0x8088_8f40));
    let code = palette.get(PaletteIndex(slots::CODE_BG));
    let background = palette.get(PaletteIndex(role::BG));
    palette.set(
        PaletteIndex(slots::PREVIEW_CODE_BG),
        mix(background, code, f32::from(code.a) / 255.0),
    );
    solid_states(&mut palette);
    // embed the editor on the same ground without changing its standalone theme.
    ev_edit::palette::set_palette(&mut palette, dark);
    for (target, source) in [
        (edit::BODY, role::BG),
        (edit::GUTTER_BG, role::BG),
        (edit::GUTTER_TEXT, role::TEXT_3),
        (edit::GUTTER_ACTIVE, role::TEXT),
        (edit::CARET, role::TEXT),
    ] {
        palette.set(PaletteIndex(target), palette.get(PaletteIndex(source)));
    }
    palette
}

/// `a` moved `t` of the way toward `b`, opaque.
// the channels stay in 0..=255
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let at = |x: u8, y: u8| (f32::from(x) * (1.0 - t) + f32::from(y) * t).round() as u8;
    Rgba::new(at(a.r, b.r), at(a.g, b.g), at(a.b, b.b), 255)
}

/// The hover and pressed fills of the solid buttons. The ink button steps
/// toward the background; amber and blue step toward the darkest of the
/// ink and the background, so pressed is darker than hover in both themes.
fn solid_states(palette: &mut Palette) {
    let at = |slot: u8| palette.get(PaletteIndex(slot));
    let (ink, background, accent) = (at(slot::TEXT), at(slot::BACKGROUND), at(slot::ACCENT));
    let darkest = if ink.r < background.r {
        ink
    } else {
        background
    };
    for (slot, rgba) in [
        (slots::INK_HOVER, mix(ink, background, 0.12)),
        (slots::INK_PRESSED, mix(ink, background, 0.24)),
        (slots::ACCENT_HOVER, mix(accent, darkest, 0.10)),
        (slots::ACCENT_PRESSED, mix(accent, darkest, 0.22)),
        (
            slots::QUESTION_HOVER,
            mix(at(slots::QUESTION), darkest, 0.10),
        ),
        (
            slots::QUESTION_PRESSED,
            mix(at(slots::QUESTION), darkest, 0.22),
        ),
    ] {
        palette.set(PaletteIndex(slot), rgba);
    }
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

/// The sans family the old viewer draws with.
pub const SANS: &str = ev_fonts::SANS;
/// The monospace family the old viewer draws code with.
pub const MONO_FAMILY: &str = ev_fonts::MONO;

/// The monospace font at a weight: Plex Mono when the shaper has it, the
/// system monospace otherwise (a shaper answers an unknown family with its
/// system font, which is not monospace).
fn mono_font(shaper: &dyn Shaper, weight: u16) -> FontId {
    let plex = shaper.font(MONO_FAMILY, weight, false);
    if plex == shaper.font("system-ui", weight, false) {
        shaper.font("ui-monospace", weight, false)
    } else {
        plex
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
    // a ring only for keyboard focus, around buttons and tabs
    theme.focus_ring = ev_ui::FocusRing::Keyboard;
    // a list item with the keyboard is the fill_2 row
    theme.row_focus = Paint::indexed(role::FILL_2);
    let regular = shaper.font(SANS, 400, false);
    let semibold = shaper.font(SANS, 600, false);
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

/// Spacing steps, in points, on a 4-point grid with a 2-point half step.
/// Inside a control S2 to S8; between related items S4 to S12; between
/// groups S16 to S24; between regions or turns S32 to S48. A container's
/// padding is never larger than the gap to its siblings.
pub mod space {
    /// Inside a control only: between stacked lines of one item.
    pub const S2: f32 = 2.0;
    /// Between a 12-point icon and its label; between list items; between
    /// tabs.
    pub const S4: f32 = 4.0;
    /// Between a 16-point icon and its label; between buttons in a group;
    /// padding of small controls.
    pub const S8: f32 = 8.0;
    /// Default control padding-x; between paragraphs, lists and code in
    /// one message.
    pub const S12: f32 = 12.0;
    /// A region's inset in chrome; between blocks of a turn; the indent
    /// step in chrome trees.
    pub const S16: f32 = 16.0;
    /// Between sections of Details and pages; the indent step in the feed.
    pub const S24: f32 = 24.0;
    /// Above a turn; between page sections.
    pub const S32: f32 = 32.0;
    /// The reading column's gutter; a page's top.
    pub const S48: f32 = 48.0;
}

/// How far a box that holds text extends beyond its text edge, so the
/// text of every box lands on the column's edge.
pub mod bleed {
    /// Reading columns: the feed, Details and pages.
    pub const READING: f32 = 12.0;
    /// Chrome columns: the sidebar, trees, menus and the strip.
    pub const CHROME: f32 = 8.0;
}

/// The sidebar's columns: one text edge, with every fill (a row's card,
/// a ghost button, the search field) one chrome bleed outside it.
pub mod side {
    use super::{bleed, space};

    /// Where the sidebar's text and icons start, and how far its text
    /// ends from the right edge: the region inset of chrome.
    pub const TEXT: f32 = space::S16;
    /// Where its fills start and end: the text edge less the bleed.
    pub const FILL: f32 = TEXT - bleed::CHROME;
    /// How far each level of a branch moves a row in: the indent step of
    /// chrome trees.
    pub const STEP: f32 = space::S16;
}

/// Control and row heights, in points.
pub mod height {
    /// Tab close, chip remove, clear field (hit area 24); icon 12.
    pub const INLINE: f32 = 20.0;
    /// Dense rows: the Files tree, Details rows, tool lines.
    pub const SMALL: f32 = 24.0;
    /// Buttons, icon buttons, fields, pickers, chips, menu rows.
    pub const CONTROL: f32 = 28.0;
    /// Palette and inbox rows.
    pub const LIST: f32 = 32.0;
    /// The single tab strip and the sidebar's top row.
    pub const STRIP: f32 = 36.0;
    /// A sidebar row: 8 + 18 + 14 + 8.
    pub const SESSION_ROW: f32 = 48.0;
    /// The status bar.
    pub const STATUS: f32 = 24.0;
}

/// Corner radii, in points; a pill is half its height. An inner radius is
/// the outer radius minus the inset.
pub mod radius {
    /// Inline code, word highlights in diffs, small tags.
    pub const SMALL: f32 = 4.0;
    /// Everything 20 to 28 tall: buttons, rows, fields, tabs, menu items.
    pub const CONTROL: f32 = 6.0;
    /// Bubbles, code blocks, output blocks, approval cards.
    pub const BLOCK: f32 = 8.0;
    /// Menus, popovers, the palette, the inbox, the composer's field.
    pub const FLOAT: f32 = 12.0;
}

/// The one shadow of a floating surface (menus, popovers, the palette,
/// the inbox, the find bar): the shadow role, 4 down, fading over 16.
pub const FLOAT_SHADOW: ev_ui::Shadow = ev_ui::Shadow {
    paint: Paint::Indexed {
        index: ev_draw::color::PaletteIndex(role::SHADOW),
        alpha: 255,
    },
    blur: space::S16,
    y: space::S4,
};

/// Icon sides, in points.
pub mod icon {
    /// Chevrons, close glyphs, status marks beside 11-12 point text.
    pub const SMALL: f32 = 12.0;
    /// Row icons, kind icons and icon buttons beside 13-14 point text.
    pub const ROW: f32 = 16.0;
    /// A status dot: a conversation's tab, a machine in the status bar.
    pub const DOT: f32 = 6.0;
}

/// The full-window pages (Settings, Archives): a quiet navigation or list
/// column beside one reading column, all on the page background. Text
/// sits one reading bleed inside a column's box, so a field, a filled
/// button or a selected row (which start at the box) hang past it.
pub mod page {
    use super::{bleed, space};

    /// The reading column's measure: the prose measure.
    pub const MEASURE: f32 = 640.0;
    /// The reading column's box: the measure and a bleed on either side.
    pub const COLUMN: f32 = MEASURE + 2.0 * bleed::READING;
    /// The navigation's box: its rows' fills; the words one bleed inside.
    pub const NAV: f32 = 160.0;
    /// Between the navigation's box and the column's.
    pub const GAP: f32 = space::S32;
    /// Above a page's title.
    pub const TOP: f32 = space::S48;
    /// Beside the page's columns: the reading gutter less the bleed, so
    /// the words of a page in a narrow window stay a gutter in.
    pub const GUTTER: f32 = space::S48 - bleed::READING;
    /// The same beside a page too narrow for its navigation: its words
    /// stay one step of 24 in.
    pub const GUTTER_NARROW: f32 = space::S24 - bleed::READING;
    /// A dialog's panel over a page (the delete dialog): the old
    /// viewer's width.
    pub const DIALOG: f32 = 440.0;
    /// A switch's track, `(width, height)`: an inline control's height,
    /// as wide as two of its 16-point knobs and their 2-point insets.
    pub const SWITCH: (f32, f32) = (
        2.0 * super::icon::ROW + 2.0 * space::S2,
        super::height::INLINE,
    );
}

/// One of the eight type roles: IBM Plex, weights 400, 500 and 600, whole
/// sizes and lines. Emphasis is color first, weight second.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Type {
    /// Size in points.
    pub size: f32,
    /// Line height in points.
    pub line: f32,
    /// Weight: 400, 500 or 600.
    pub weight: u16,
    /// Set in the monospace family.
    pub mono: bool,
}

impl Type {
    /// Page and empty-state titles.
    pub const DISPLAY: Type = Type::sans(20.0, 28.0, 600);
    /// Markdown h1 and h2 in the feed; page section headings.
    pub const TITLE: Type = Type::sans(15.0, 20.0, 600);
    /// Answers, prompts, thinking, the composer's input.
    pub const PROSE: Type = Type::sans(14.0, 22.0, 400);
    /// Sidebar titles, tabs, buttons, menus, the tree, Details rows.
    pub const UI: Type = Type::sans(13.0, 18.0, 400);
    /// Meta, the turn header, chips, hints, section labels.
    pub const LABEL: Type = Type::sans(12.0, 16.0, 400);
    /// A sidebar's second line, ages, badge counts, key hints.
    pub const CAPTION: Type = Type::sans(11.0, 14.0, 400);
    /// Code blocks, tool output, diffs, tool targets.
    pub const MONO: Type = Type::mono(12.0, 18.0);
    /// The editor, the terminal, inline code in prose.
    pub const MONO_VIEW: Type = Type::mono(13.0, 20.0);

    const fn sans(size: f32, line: f32, weight: u16) -> Type {
        Type {
            size,
            line,
            weight,
            mono: false,
        }
    }

    const fn mono(size: f32, line: f32) -> Type {
        Type {
            size,
            line,
            weight: 400,
            mono: true,
        }
    }

    /// The same role at another weight (500 for emphasis in `ui`).
    #[must_use]
    pub const fn weight(self, weight: u16) -> Type {
        Type { weight, ..self }
    }

    /// The text style of the role, painted with palette slot `slot`.
    pub fn style(self, shaper: &dyn Shaper, slot: u8) -> TextStyle {
        let font = if self.mono {
            mono_font(shaper, self.weight)
        } else {
            shaper.font(SANS, self.weight, false)
        };
        TextStyle {
            font,
            size: self.size,
            line_height: self.line,
            paint: Paint::indexed(slot),
            underline: false,
            strike: false,
            background: None,
        }
    }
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
pub const MONO_LINE: f32 = 18.0;
/// The prose role: answers, prompts and thinking in the feed, 14 with a
/// 22 point line.
pub const PROSE_SIZE: f32 = 14.0;
/// The prose line.
pub const PROSE_LINE: f32 = 22.0;
/// A prompt's size and line: the prose role.
pub const BUBBLE: f32 = PROSE_SIZE;
/// Their line.
pub const BUBBLE_LINE: f32 = PROSE_LINE;
/// A code block's and a tool output's line: 1.5 x 12.
pub const CODE_LINE: f32 = 18.0;

/// The type scale of `ev-view-ui`'s `theme.rs`, which the old viewer
/// draws with: [`TEXT`] and [`MONO`] above are its body and code sizes.
/// The chrome's own sizes (14 for titles and crumbs, 13 for a session's
/// title, 12 for controls, 11 for a row's detail) are in [`Styles`]; the
/// reading column's are here so the feed and the composer read the same
/// numbers.
pub mod scale {
    /// The old `SMALL`: meta text beside the transcript.
    pub const SMALL: f32 = 13.0;
    /// The old `READING_MEASURE`: the conversation's and the composer's
    /// column.
    pub const READING_MEASURE: f32 = 720.0;
    /// The old `READING_INSET`: breathing room beside that column.
    pub const READING_INSET: f32 = 48.0;
    /// A line of `size` points as the old viewer sets it: its default
    /// line height is 1.618 of the size, rounded.
    // gpui's phi, written as a literal on purpose: it is not the golden
    // ratio constant to the digit the old viewer used
    #[allow(clippy::approx_constant)]
    pub fn line(size: f32) -> f32 {
        (size * 1.618_034).round()
    }
}

/// Chrome sizes, in logical pixels.
pub mod size {
    /// Where the close button's top-left corner sits: 16 in, and 11 down,
    /// which centers the lights on the 36-point strip.
    pub const TRAFFIC_LIGHTS: (f32, f32) = (16.0, 11.0);
    /// One tab's width (old `tabs.rs`).
    pub const TAB: f32 = 200.0;
    /// The grip on the sidebar's edge.
    pub const GRIP: f32 = 6.0;
    /// The least width the session column keeps before the right panel
    /// gives way. The old window's column at its default size is about
    /// 720 points and keeps all three columns down to 820 points, where
    /// the feed has a few words to a line; below this the panel collapses
    /// by itself and its toggle brings it back over the session.
    pub const FEED_MIN: f32 = 520.0;
    /// The sidebar's width when no record says otherwise: it also decides
    /// where the navigation controls sit (old `layout.rs`).
    pub const INLINE_NAVIGATION: f32 = 272.0;
    /// Space left and right of the reading column: the old
    /// `READING_INSET`, which the feed's column and the composer's both
    /// measure from.
    pub const INSET: f32 = 48.0;
    /// The widest reading column: the old `READING_MEASURE`.
    pub const MEASURE: f32 = 720.0;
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
    /// The `ui` role (13/18) in the text ink: sidebar titles, buttons,
    /// menus, fields.
    pub ui: TextStyle,
    /// The `ui` role at 500: emphasis.
    pub ui_medium: TextStyle,
    /// The `ui` role at 600: a region's heading ("Sessions").
    pub ui_strong: TextStyle,
    /// The `label` role (12/16) in the second ink: hints, footers, notes.
    pub label: TextStyle,
    /// The `caption` role (11/14) in the faint ink: a sidebar row's second
    /// line and age, key hints, section labels of menus.
    pub caption: TextStyle,
    /// A breadcrumb: 14 points, muted.
    pub crumb: TextStyle,
    /// The current title in the toolbar: 14 points, medium.
    pub crumb_title: TextStyle,
    /// A sidebar row's title when it has a new result: medium.
    pub row_title_new: TextStyle,
    /// A sidebar row's second line and its age: the `caption` role.
    pub row_meta: TextStyle,
    /// Controls of the sidebar and the tab strip: 12 points.
    pub control: TextStyle,
    /// Muted controls: 12 points.
    pub control_muted: TextStyle,
    /// The "Home" button: the `ui` role, muted.
    pub nav: TextStyle,
    /// A turn header's title: 12 points, medium, muted.
    pub turn_title: TextStyle,
    /// The change totals: 12 points, monospace.
    pub mono_small: TextStyle,
    /// The notification count: the `caption` role at 600.
    pub badge: TextStyle,
    /// An answer's text: 13.5 on the old Markdown line.
    pub prose: TextStyle,
    /// A prompt's text: 13 on the old default line.
    pub bubble: TextStyle,
    /// Thinking's text: muted, as a prompt's.
    pub thought: TextStyle,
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
        let regular = shaper.font(SANS, 400, false);
        let semibold = shaper.font(SANS, 600, false);
        let medium = shaper.font(SANS, 500, false);
        let mono = mono_font(shaper, 400);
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
                italic: shaper.font(SANS, 400, true),
                bold_italic: shaper.font(SANS, 600, true),
                mono,
                mono_bold: mono_font(shaper, 600),
            },
            body: style(regular, TEXT, TEXT_LINE, slot::TEXT),
            bold: style(semibold, TEXT, TEXT_LINE, slot::TEXT),
            title: style(semibold, 13.0, 18.0, slot::TEXT),
            row_title: style(regular, 13.0, scale::line(13.0), slot::TEXT),
            row_title_new: style(medium, 13.0, scale::line(13.0), slot::TEXT),
            ui: Type::UI.style(shaper, slot::TEXT),
            ui_medium: Type::UI.weight(500).style(shaper, slot::TEXT),
            ui_strong: Type::UI.weight(600).style(shaper, slot::TEXT),
            label: Type::LABEL.style(shaper, slot::TEXT_DIM),
            caption: Type::CAPTION.style(shaper, slots::FAINT),
            crumb: style(regular, 14.0, scale::line(14.0), slot::TEXT_DIM),
            crumb_title: style(medium, 14.0, scale::line(14.0), slot::TEXT),
            row_meta: Type::CAPTION.style(shaper, slots::FAINT),
            control: style(regular, 12.0, scale::line(12.0), slot::TEXT),
            control_muted: style(regular, 12.0, scale::line(12.0), slot::TEXT_DIM),
            nav: Type::UI.style(shaper, slot::TEXT_DIM),
            turn_title: style(medium, 12.0, scale::line(12.0), slot::TEXT_DIM),
            mono_small: style(mono, 12.0, scale::line(12.0), slots::FAINT),
            badge: Type::CAPTION.weight(600).style(shaper, slots::ON_ATTENTION),
            prose: style(regular, PROSE_SIZE, PROSE_LINE, slot::TEXT),
            bubble: style(regular, BUBBLE, BUBBLE_LINE, slot::TEXT),
            thought: style(regular, BUBBLE, BUBBLE_LINE, slot::TEXT_DIM),
            small: style(regular, SMALL, SMALL_LINE, slot::TEXT_DIM),
            faint: style(regular, SMALL, SMALL_LINE, slots::FAINT),
            mono: style(mono, MONO, MONO_LINE, slot::TEXT),
            mono_dim: style(mono, MONO, MONO_LINE, slot::TEXT_DIM),
            mono_verb: style(mono, MONO, MONO_LINE, slot::TEXT_DIM),
            muted: style(regular, TEXT, TEXT_LINE, slot::TEXT_DIM),
            error: style(regular, SMALL, SMALL_LINE, slots::FAILED),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn the_styles_ask_for_plex_once_it_is_registered() {
        use ev_draw::text::CoreTextShaper;
        // no claim about a shaper without the bundled fonts: a machine may
        // have Plex installed, and CoreText then answers with that copy
        let shaper = CoreTextShaper::new();
        for font in ev_fonts::all() {
            shaper.register(font.data).unwrap();
        }
        let styles = Styles::new(&shaper);
        let system = shaper.font("system-ui", 400, false);
        let fonts = styles.fonts;
        assert_eq!(fonts.regular, shaper.font(SANS, 400, false));
        for font in [
            fonts.regular,
            fonts.bold,
            fonts.italic,
            fonts.mono,
            fonts.mono_bold,
        ] {
            assert_ne!(font, system);
        }
        let distinct = [
            fonts.regular,
            fonts.bold,
            fonts.italic,
            fonts.mono,
            fonts.mono_bold,
        ];
        for (n, a) in distinct.iter().enumerate() {
            assert!(distinct[n + 1..].iter().all(|b| a != b), "{distinct:?}");
        }
        assert_eq!(fonts.mono, shaper.font(MONO_FAMILY, 400, false));
        assert_eq!(styles.row_title_new.font, shaper.font(SANS, 500, false));
        assert_eq!(make_theme(&shaper, false).body.font, fonts.regular);
    }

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

    /// WCAG relative luminance of an opaque color.
    fn luminance(c: Rgba) -> f64 {
        let lin = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.039_28 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    }

    /// WCAG contrast of `ink` over the opaque `surface`.
    fn contrast(ink: Rgba, surface: Rgba) -> f64 {
        let (a, b) = (luminance(ink), luminance(surface));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// Every (ink, surface, floor) pair the design system allows. The
    /// faint ink is held to 3:1 only: it is for placeholders, disabled
    /// items, line numbers and repeated timestamps.
    fn pairs(dark: bool) -> Vec<(String, f64, f64)> {
        let p = palette(dark);
        let at = |slot: u8| p.get(PaletteIndex(slot));
        let mut out = Vec::new();
        for (ink, name, floor) in [
            (role::TEXT, "text", 4.5),
            (role::TEXT_2, "text_2", 4.5),
            (role::TEXT_3, "text_3", 3.0),
        ] {
            for (surface, on) in [
                (role::BG, "bg"),
                (role::BG_SIDE, "bg_side"),
                (role::BG_RAISED, "bg_raised"),
            ] {
                out.push((
                    format!("{name} on {on}"),
                    contrast(at(ink), at(surface)),
                    floor,
                ));
            }
        }
        // a row that is selected or has the keyboard sits on a fill over
        // its list's tone: the second ink must still read there
        for (base, on) in [
            (role::BG_SIDE, "bg_side"),
            (role::BG, "bg"),
            (role::BG_RAISED, "bg_raised"),
        ] {
            for (fill, what) in [
                (role::FILL_2, "selected"),
                // selected and focused: one step stronger on the sidebar
                (role::FILL_3, "selected and focused"),
            ] {
                if fill == role::FILL_3 && base != role::BG_SIDE {
                    continue;
                }
                let surface = over(at(fill), at(base));
                for (ink, name) in [(role::TEXT, "text"), (role::TEXT_2, "text_2")] {
                    out.push((
                        format!("{name} on a {what} row over {on}"),
                        contrast(at(ink), surface),
                        4.5,
                    ));
                }
            }
        }
        // the sidebar's state words and a failure read as text on the
        // sidebar, the window and a floating surface
        for (ink, name) in [(role::ACCENT, "accent"), (role::DANGER, "danger")] {
            for (surface, on) in [
                (role::BG_SIDE, "bg_side"),
                (role::BG, "bg"),
                (role::BG_RAISED, "bg_raised"),
            ] {
                out.push((
                    format!("{name} as text on {on}"),
                    contrast(at(ink), at(surface)),
                    4.5,
                ));
            }
        }
        // a hovered sidebar row keeps its faint second line readable
        out.push((
            "text_3 on a hovered row over bg_side".into(),
            contrast(at(role::TEXT_3), over(at(role::FILL_1), at(role::BG_SIDE))),
            3.0,
        ));
        // a primary button is an ink fill with the background as its label
        out.push((
            "bg on the ink button".into(),
            contrast(at(role::BG), at(role::TEXT)),
            4.5,
        ));
        out.push((
            "the bell's count on its accent badge".into(),
            contrast(at(slots::ON_ATTENTION), at(role::ACCENT)),
            4.5,
        ));
        out.push((
            "on_accent on the amber button".into(),
            contrast(at(role::ON_ACCENT), at(role::ACCENT)),
            4.5,
        ));
        out
    }

    #[test]
    fn every_text_role_meets_its_contrast_on_every_surface() {
        let mut misses = Vec::new();
        for dark in [false, true] {
            for (name, ratio, floor) in pairs(dark) {
                println!(
                    "{} {name}: {ratio:.2} (need {floor})",
                    if dark { "dark " } else { "light" }
                );
                if ratio < floor {
                    misses.push(format!("dark={dark} {name}: {ratio:.2} < {floor}"));
                }
            }
        }
        assert!(misses.is_empty(), "{misses:#?}");
    }

    #[test]
    fn a_selected_sidebar_row_is_clearly_distinct_from_an_unselected_one() {
        for dark in [false, true] {
            let p = palette(dark);
            let at = |slot: u8| p.get(PaletteIndex(slot));
            let side = at(role::BG_SIDE);
            let selected = over(at(role::FILL_2), side);
            let ratio = contrast(selected, side);
            println!("dark={dark}: selected over bg_side {ratio:.3}:1");
            assert!(ratio >= 1.1, "dark={dark}: {ratio:.3}");
            // and a focused one differs from a selected one
            let focused = over(at(role::FILL_3), side);
            let step = contrast(focused, selected);
            println!("dark={dark}: selected and focused over selected {step:.3}:1");
            assert!(step >= 1.05, "dark={dark}: {step:.3}");
        }
    }

    #[test]
    fn the_duplicate_fills_are_one_role_that_is_the_text_at_an_alpha() {
        for dark in [false, true] {
            let p = palette(dark);
            let text = p.get(PaletteIndex(role::TEXT));
            let fill = |slot: u8| p.get(PaletteIndex(slot));
            for slot in [slots::CODE_BG, slots::CODE_TINT, slots::HUNK] {
                assert_eq!(slot, role::FILL_1);
            }
            assert_eq!(fill(slot::HOVER), fill(role::FILL_1), "hover is fill_1");
            assert_eq!(fill(slot::PRESS), fill(role::FILL_3));
            assert_eq!(slots::SELECTED, role::FILL_2);
            assert_eq!(slots::CODE_TEXT, role::TEXT);
            assert_eq!(slots::JUMP_EDGE, role::LINE_STRONG);
            for (slot, lo, hi) in [
                (role::FILL_1, 14, 20),
                (role::FILL_2, 24, 32),
                (role::FILL_3, 36, 44),
            ] {
                let f = fill(slot);
                assert_eq!((f.r, f.g, f.b), (text.r, text.g, text.b), "{slot}");
                assert!((lo..=hi).contains(&f.a), "{slot} alpha {}", f.a);
            }
        }
    }

    #[test]
    fn active_tabs_and_prompts_have_distinct_readable_surfaces() {
        for dark in [false, true] {
            let p = palette(dark);
            let at = |slot: u8| p.get(PaletteIndex(slot));
            let side = at(role::BG_SIDE);
            let active = at(slots::ACTIVE_TAB);
            assert!(contrast(active, side) >= 1.1);
            assert!(contrast(active, over(at(slot::HOVER), side)) >= 1.05);
            assert!(contrast(at(role::TEXT), active) >= 4.5);
            for state in [slot::HOVER, slot::PRESS] {
                let engaged = over(at(state), active);
                assert!(contrast(engaged, side) >= 1.1);
                assert!(contrast(at(role::TEXT), engaged) >= 4.5);
            }
            let bg = at(role::BG);
            let prompt = over(at(slots::BUBBLE), bg);
            assert_ne!(prompt, over(at(slots::CODE_BG), bg));
            assert!(contrast(at(role::TEXT), prompt) >= 4.5);
        }
    }

    #[test]
    fn question_blue_is_distinct_from_approval_amber() {
        for dark in [false, true] {
            let p = palette(dark);
            let at = |slot: u8| p.get(PaletteIndex(slot));
            assert_eq!(at(slots::WAITING), at(role::ACCENT));
            assert_eq!(at(role::QUESTION), at(role::BLUE));
            assert_ne!(at(role::QUESTION), at(slots::WAITING));
        }
    }

    #[test]
    fn the_editor_sits_on_the_window_tone_with_an_unfilled_gutter() {
        use ev_edit::palette::slot as edit;
        for dark in [false, true] {
            let p = palette(dark);
            let at = |slot: u8| p.get(PaletteIndex(slot));
            assert_eq!(at(edit::BODY), at(role::BG), "body dark={dark}");
            assert_eq!(at(edit::GUTTER_BG), at(role::BG), "gutter dark={dark}");
            assert_eq!(at(edit::GUTTER_TEXT), at(role::TEXT_3), "line numbers");
            // the line the caret is on: the text ink, no cool grey
            assert_eq!(
                at(edit::GUTTER_ACTIVE),
                at(role::TEXT),
                "active line number"
            );
            assert_eq!(at(edit::GIT_MODIFIED), at(role::BLUE), "modified");
            // a warm selection: the accent at a low alpha, not the cool blue
            let (sel, accent) = (at(edit::SELECTION), at(role::ACCENT));
            assert_eq!((sel.r, sel.g, sel.b), (accent.r, accent.g, accent.b));
        }
    }

    /// `top` composited over the opaque `under`.
    // the channels stay in 0..=255
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn over(top: Rgba, under: Rgba) -> Rgba {
        let a = f64::from(top.a) / 255.0;
        let mix = |t: u8, u: u8| (f64::from(t) * a + f64::from(u) * (1.0 - a)).round() as u8;
        Rgba::new(
            mix(top.r, under.r),
            mix(top.g, under.g),
            mix(top.b, under.b),
            255,
        )
    }

    #[test]
    fn every_syntax_color_reads_through_a_find_match_and_the_selection() {
        use ev_edit::highlight::Role;
        use ev_edit::palette::{role_slot, slot as edit};
        for dark in [false, true] {
            let p = palette(dark);
            let at = |slot: u8| p.get(PaletteIndex(slot));
            let body = at(edit::BODY);
            let code = over(at(slots::CODE_BG), at(role::BG));
            let code_find = over(at(role::FIND), code);
            let code_current = over(at(role::FIND_CURRENT), code);
            assert!(contrast(at(slots::CODE_TEXT), code_find) >= 4.5);
            assert!(contrast(at(role::FIND_CURRENT_TEXT), code_current) >= 4.5);
            let find = over(at(edit::FIND_MATCH), body);
            let selected = over(at(edit::SELECTION), body);
            let both = over(at(edit::SELECTION), find);
            let mut misses = Vec::new();
            for role in Role::ALL {
                let ink = at(role_slot(role));
                assert!(contrast(ink, code) >= 4.5, "code: {role:?} dark={dark}");
                for (name, ground) in [("find", find), ("selection", selected), ("both", both)] {
                    let ratio = contrast(ink, ground);
                    if ratio < 3.0 {
                        misses.push(format!("{role:?} on {name}: {ratio:.2}"));
                    }
                }
            }
            // the active match is an opaque outline that shows on the body
            assert_eq!(at(edit::FIND_ACTIVE).a, 255);
            assert!(
                contrast(at(edit::FIND_ACTIVE), body) >= 3.0,
                "outline dark={dark}"
            );
            assert!(misses.is_empty(), "dark={dark}: {misses:#?}");
        }
    }

    #[test]
    fn a_focused_field_edge_differs_from_its_resting_edge_by_three_to_one() {
        for dark in [false, true] {
            let p = palette(dark);
            let at = |slot: u8| p.get(PaletteIndex(slot));
            let ratio = contrast(at(role::TEXT_2), at(role::LINE_STRONG));
            assert!(ratio >= 3.0, "dark={dark}: {ratio:.2}");
        }
    }
}
