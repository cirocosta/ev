//! The dark palette of the approved design.

use ev_protocol::Time;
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

pub fn model() -> Rgba {
    rgb(0x004b_5d80)
}

pub fn tool() -> Rgba {
    rgb(0x00f2_a65a)
}

pub fn code() -> Rgba {
    rgb(0x00c8_d3f5)
}

pub fn added() -> Rgba {
    rgb(0x008b_d5a1)
}

pub fn removed() -> Rgba {
    rgb(0x00f0_9a9a)
}

pub fn danger() -> Rgba {
    rgb(0x00ff_8a80)
}

pub const SANS: &str = "IBM Plex Sans";
pub const MONO: &str = "IBM Plex Mono";

/// The bundled fonts, so text looks the same on every machine.
pub const FONTS: [&[u8]; 6] = [
    include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf"),
    include_bytes!("../assets/fonts/IBMPlexSans-Medium.ttf"),
    include_bytes!("../assets/fonts/IBMPlexSans-SemiBold.ttf"),
    include_bytes!("../assets/fonts/IBMPlexSans-Italic.ttf"),
    include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf"),
    include_bytes!("../assets/fonts/IBMPlexMono-Medium.ttf"),
];

/// A server's time in this machine's zone, so that sessions on machines
/// in other zones line up.
pub fn local(time: Time, format: &str) -> String {
    time.with_timezone(&chrono::Local)
        .format(format)
        .to_string()
}
