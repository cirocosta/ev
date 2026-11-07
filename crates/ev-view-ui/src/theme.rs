//! Two warm palettes, light and dark, that follow the system appearance,
//! and the spacing and type that every view shares.

use std::cell::Cell;

use chrono::{DateTime, FixedOffset};
use ev_gui::{Rgba, WindowAppearance, rgb};

struct Palette {
    ground: u32,
    panel: u32,
    raised: u32,
    hover: u32,
    selected: u32,
    border: u32,
    text: u32,
    muted: u32,
    faint: u32,
    accent: u32,
    link: u32,
    reads: [u32; 3],
    model: u32,
    tool: u32,
    code: u32,
    code_bg: u32,
    bubble: u32,
    added: u32,
    removed: u32,
    danger: u32,
    attention: u32,
    /// Diagrams: their panel, node and group fills, outlines, and lines.
    canvas: u32,
    surface: u32,
    surface_alt: u32,
    outline: u32,
    line: u32,
}

const LIGHT: Palette = Palette {
    ground: 0x00f7_f6f2,
    panel: 0x00ef_eee9,
    raised: 0x00ff_ffff,
    hover: 0x00e8_e6e0,
    selected: 0x00e2_e0d9,
    border: 0x00e2_dfd8,
    text: 0x002a_2926,
    muted: 0x0072_6f68,
    faint: 0x00a3_a099,
    accent: 0x00b0_7426,
    link: 0x0035_67ad,
    reads: [0x003f_6689, 0x0023_5e96, 0x0017_4f94],
    model: 0x00a9_b3c6,
    tool: 0x00dd_ab68,
    code: 0x0036_3430,
    code_bg: 0x00ec_eae4,
    bubble: 0x00ec_ebe6,
    added: 0x002d_8a4e,
    removed: 0x00c0_4a3e,
    danger: 0x00c0_4a3e,
    attention: 0x002f_6fdf,
    canvas: 0x00ff_ffff,
    surface: 0x00f4_f2ec,
    surface_alt: 0x00ec_eae3,
    outline: 0x00d6_d3cb,
    line: 0x0052_4f49,
};

const DARK: Palette = Palette {
    ground: 0x001b_1a19,
    panel: 0x0016_1514,
    raised: 0x0024_2321,
    hover: 0x002a_2927,
    selected: 0x0031_2f2c,
    border: 0x002f_2d2a,
    text: 0x00e8_e6e1,
    muted: 0x009d_9990,
    faint: 0x006b_6862,
    accent: 0x00dc_a55c,
    link: 0x008a_b4f8,
    reads: [0x0072_9ac3, 0x0087_b5e7, 0x00a8_cfff],
    model: 0x0055_6178,
    tool: 0x00c9_9350,
    code: 0x00e2_ddd0,
    code_bg: 0x002c_2a28,
    bubble: 0x002a_2927,
    added: 0x0086_c79a,
    removed: 0x00ee_8f86,
    danger: 0x00ee_8f86,
    attention: 0x004c_8dff,
    canvas: 0x0016_1514,
    surface: 0x0024_2321,
    surface_alt: 0x002e_2c29,
    outline: 0x0044_413d,
    line: 0x00b0_aca4,
};

thread_local! {
    static IS_DARK: Cell<bool> = const { Cell::new(false) };
}

/// Picks the palette for the window's appearance, or the one that
/// `EV_VIEW_THEME` names (`light` or `dark`); views draw on the main
/// thread, so the choice holds for the whole frame.
pub fn set_appearance(appearance: WindowAppearance) {
    let dark = match std::env::var("EV_VIEW_THEME").as_deref() {
        Ok("dark") => true,
        Ok("light") => false,
        _ => matches!(
            appearance,
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ),
    };
    set_dark(dark);
}

/// explicit appearance for isolated preview windows; does not change the environment.
pub fn set_dark(dark: bool) {
    IS_DARK.with(|d| d.set(dark));
}

/// Whether the dark palette draws this frame.
pub fn is_dark() -> bool {
    IS_DARK.with(Cell::get)
}

fn pick(color: impl Fn(&Palette) -> u32) -> Rgba {
    rgb(color(if IS_DARK.with(Cell::get) {
        &DARK
    } else {
        &LIGHT
    }))
}

/// The transcript's background.
pub fn ground() -> Rgba {
    pick(|p| p.ground)
}

/// The side panes' background.
pub fn panel() -> Rgba {
    pick(|p| p.panel)
}

/// Boxes that sit on the ground, such as the prompt and tool output.
pub fn raised() -> Rgba {
    pick(|p| p.raised)
}

pub fn hover() -> Rgba {
    pick(|p| p.hover)
}

pub fn selected() -> Rgba {
    pick(|p| p.selected)
}

pub fn border() -> Rgba {
    pick(|p| p.border)
}

pub fn text() -> Rgba {
    pick(|p| p.text)
}

pub fn muted() -> Rgba {
    pick(|p| p.muted)
}

/// Labels and details that should recede, such as times and counts.
pub fn faint() -> Rgba {
    pick(|p| p.faint)
}

pub fn accent() -> Rgba {
    pick(|p| p.accent)
}

pub fn link() -> Rgba {
    pick(|p| p.link)
}

/// Stable filename shades for one, two to four, and five or more session reads.
pub fn file_read(count: usize) -> Rgba {
    match count {
        0 => muted(),
        1 => pick(|p| p.reads[0]),
        2..=4 => pick(|p| p.reads[1]),
        _ => pick(|p| p.reads[2]),
    }
}

pub fn model() -> Rgba {
    pick(|p| p.model)
}

pub fn tool() -> Rgba {
    pick(|p| p.tool)
}

pub fn code() -> Rgba {
    pick(|p| p.code)
}

pub fn code_bg() -> Rgba {
    pick(|p| p.code_bg)
}

/// The fill of the reader's own messages.
pub fn bubble() -> Rgba {
    pick(|p| p.bubble)
}

pub fn added() -> Rgba {
    pick(|p| p.added)
}

pub fn removed() -> Rgba {
    pick(|p| p.removed)
}

pub fn danger() -> Rgba {
    pick(|p| p.danger)
}

/// Planning's violet accent, distinct from search and goal in both palettes.
pub fn planning() -> Rgba {
    rgb(if is_dark() { 0x00b3_9ddb } else { 0x0070_50a0 })
}

/// composer's teal goal accent, distinct from fork amber and planning violet.
pub fn goal() -> Rgba {
    rgb(if is_dark() { 0x005e_d6c0 } else { 0x000f_766e })
}

/// What needs the reader: a calm blue that holds in both palettes.
pub fn attention() -> Rgba {
    pick(|p| p.attention)
}

/// Text on an attention fill.
/// The 256-color palette a terminal program names, on the viewer's ground.
///
/// The first sixteen come from the same warm palette as the rest of the
/// window, so a terminal looks like part of ev rather than a borrowed theme.
/// Indices 16 to 231 are the usual 6x6x6 cube and 232 to 255 the grayscale
/// ramp, both computed rather than tabulated.
pub fn terminal(index: u8) -> Rgba {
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
    if let Some((dark, light)) = ANSI.get(usize::from(index.min(15))) {
        return rgb(if is_dark() { *dark } else { *light });
    }
    // the color cube, then the grayscale ramp, both on the dark ground so a
    // program's own colors stay legible on either appearance.
    if index < 232 {
        let index = u32::from(index) - 16;
        let step = |level: u32| {
            if level == 0 {
                0
            } else {
                0x37 + level * 0x28
            }
        };
        let r = step(index / 36);
        let g = step(index % 36 / 6);
        let b = step(index % 6);
        return rgb(r << 16 | g << 8 | b);
    }
    let level = u32::from(index) - 232;
    let value = 0x08 + level * 0x0a;
    rgb(value << 16 | value << 8 | value)
}

/// The panel a terminal is drawn on, distinct from the transcript's ground.
pub fn terminal_ground() -> Rgba {
    pick(|p| p.panel)
}

/// The terminal's cursor, which marks where typing goes.
pub fn terminal_cursor() -> Rgba {
    pick(|p| p.accent)
}

pub fn on_attention() -> Rgba {
    rgb(0x00ff_ffff)
}

/// `color` at `alpha`, for tints and washes over another fill.
pub fn fade(color: Rgba, alpha: f32) -> Rgba {
    Rgba { a: alpha, ..color }
}

/// The color of a part of a diagram.
pub fn diagram(role: ev_mermaid::Role) -> Rgba {
    use ev_mermaid::Role;
    match role {
        Role::Canvas => pick(|p| p.canvas),
        Role::Text => text(),
        Role::Muted | Role::TaskDone => muted(),
        Role::Line => pick(|p| p.line),
        Role::Surface => pick(|p| p.surface),
        Role::SurfaceAlt => pick(|p| p.surface_alt),
        Role::Border => pick(|p| p.outline),
        Role::Command | Role::Critical => danger(),
        Role::Event => accent(),
        Role::ReadModel => added(),
        Role::Processor => planning(),
        Role::Task => link(),
        Role::TaskActive => attention(),
    }
}

pub const SANS: &str = "IBM Plex Sans";
pub const MONO: &str = "IBM Plex Mono";

/// The height of the bar along the top of the window, which also holds
/// the traffic lights.
pub const BAR: f32 = 46.;

/// the quiet conversation navigation below the window bar.
pub const TABS: f32 = 28.;

/// What the traffic lights and the sidebar toggle take at the bar's left
/// end while the sidebar is collapsed.
pub const CHROME: f32 = 96.;

/// The transcript's type scale, by depth: the model's words read
/// largest, the reader's prompts and the steps under them a step down,
/// and meta and code smallest.
pub const TEXT: f32 = 13.5;
pub const SMALL: f32 = 13.;

/// The widest a column of text grows, so lines stay easy to read.
pub const MEASURE: f32 = 860.;

/// the conversation and its controls share a shorter reading measure.
pub const READING_MEASURE: f32 = 720.;

/// horizontal breathing room shared by the conversation and its controls.
pub const READING_INSET: f32 = 48.;

/// activity labels sit below prose without shrinking their click targets.
pub const ACTIVITY_TEXT: f32 = 12.;

/// The bundled fonts, so text looks the same on every machine.
pub const FONTS: [&[u8]; 9] = [
    include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf"),
    include_bytes!("../assets/fonts/IBMPlexSans-Medium.ttf"),
    include_bytes!("../assets/fonts/IBMPlexSans-SemiBold.ttf"),
    include_bytes!("../assets/fonts/IBMPlexSans-Italic.ttf"),
    include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf"),
    include_bytes!("../assets/fonts/IBMPlexMono-Medium.ttf"),
    include_bytes!("../assets/fonts/IBMPlexSerif-Regular.ttf"),
    include_bytes!("../assets/fonts/IBMPlexSerif-Italic.ttf"),
    include_bytes!("../assets/fonts/IBMPlexSerif-SemiBold.ttf"),
];

/// A server's time in this machine's zone, so that sessions on machines
/// in other zones line up.
pub fn local(time: DateTime<FixedOffset>, format: &str) -> String {
    time.with_timezone(&chrono::Local)
        .format(format)
        .to_string()
}

/// How long ago `time` was, in the fewest characters: `now`, `4m`, `3h`,
/// `2d`.
pub fn ago(time: DateTime<FixedOffset>, now: DateTime<FixedOffset>) -> String {
    let seconds = (now - time).num_seconds().max(0);
    match seconds {
        0..60 => "now".into(),
        60..3600 => format!("{}m", seconds / 60),
        3600..86_400 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86_400),
    }
}

/// A provider-reported cost: `$0.0042`, `$1.27`; none when unreported.
pub fn cost(usd: f64) -> Option<String> {
    match usd {
        x if x.is_nan() || x <= 0. => None,
        x if x < 0.0001 => Some("<$0.0001".into()),
        x if x < 1. => Some(format!("${x:.4}")),
        x => Some(format!("${x:.2}")),
    }
}

/// A token count in the fewest characters: `840`, `12.5k`, `2.0M`.
#[allow(clippy::cast_precision_loss)] // counts are shown with one decimal
pub fn tokens(count: i64) -> String {
    match count {
        ..1000 => count.to_string(),
        1000..1_000_000 => format!("{:.1}k", count as f64 / 1e3),
        _ => format!("{:.1}M", count as f64 / 1e6),
    }
}

/// A duration in the fewest characters: `0.4s`, `12s`, `8m 48s`.
pub fn duration(ms: i64) -> String {
    let ms = ms.max(0);
    match ms {
        ..10_000 => format!("{}.{}s", ms / 1000, ms % 1000 / 100),
        10_000..60_000 => format!("{}s", ms / 1000),
        _ => format!("{}m {}s", ms / 60_000, ms % 60_000 / 1000),
    }
}

/// A size in bytes in the fewest characters: `840 B`, `12 KB`, `3.4 MB`,
/// `1.2 GB`.
#[allow(clippy::cast_precision_loss)] // sizes are shown with one decimal
pub fn bytes(count: u64) -> String {
    match count {
        ..1024 => format!("{count} B"),
        1024..1_048_576 => format!("{} KB", count / 1024),
        1_048_576..1_073_741_824 => format!("{:.1} MB", count as f64 / 1_048_576.),
        _ => format!("{:.1} GB", count as f64 / 1_073_741_824.),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_shades_are_distinct_and_readable_on_selected_rows() {
        fn luminance(color: u32) -> f64 {
            [16, 8, 0]
                .into_iter()
                .zip([0.2126, 0.7152, 0.0722])
                .map(|(shift, weight)| {
                    let channel = f64::from((color >> shift) & 255) / 255.;
                    let linear = if channel <= 0.04045 {
                        channel / 12.92
                    } else {
                        ((channel + 0.055) / 1.055).powf(2.4)
                    };
                    linear * weight
                })
                .sum()
        }
        for palette in [&LIGHT, &DARK] {
            assert_ne!(palette.reads[0], palette.reads[1]);
            assert_ne!(palette.reads[1], palette.reads[2]);
            for background in [palette.panel, palette.hover, palette.selected] {
                for read in palette.reads {
                    let (a, b) = (luminance(read), luminance(background));
                    let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                    assert!(
                        contrast >= 4.5,
                        "read shade {read:x} on {background:x}: {contrast}"
                    );
                }
            }
        }
    }

    #[test]
    fn short_numbers() {
        assert_eq!(tokens(840), "840");
        assert_eq!(tokens(12_480), "12.5k");
        assert_eq!(tokens(2_012_775), "2.0M");
        assert_eq!(duration(430), "0.4s");
        assert_eq!(duration(12_700), "12s");
        assert_eq!(duration(528_800), "8m 48s");
        assert_eq!(bytes(840), "840 B");
        assert_eq!(bytes(12 * 1024 + 5), "12 KB");
        assert_eq!(bytes(3_565_158), "3.4 MB");
        assert_eq!(cost(0.), None);
        assert_eq!(cost(0.000_002_8).as_deref(), Some("<$0.0001"));
        assert_eq!(cost(0.004_21).as_deref(), Some("$0.0042"));
        assert_eq!(cost(1.266).as_deref(), Some("$1.27"));
    }
}
