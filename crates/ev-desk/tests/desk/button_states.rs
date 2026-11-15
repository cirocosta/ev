//! The states of a filled button read as states in both themes: pressed
//! is further from rest than hover, and a label keeps 4.5:1 on every
//! state. Colors are resolved from the palette and composited over the
//! window, so the test holds for a fill made by alpha as well as by mix.

use ev_desk::chrome::controls::{Kind, State, look};
use ev_desk::theme::{palette, role};
use ev_draw::color::{PaletteIndex, Rgba};

/// `top` over the opaque `under`.
// the channels stay in 0..=255
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn over(top: Rgba, under: Rgba) -> Rgba {
    let a = f32::from(top.a) / 255.0;
    let mix = |t: u8, u: u8| (f32::from(t) * a + f32::from(u) * (1.0 - a)).round() as u8;
    Rgba::new(
        mix(top.r, under.r),
        mix(top.g, under.g),
        mix(top.b, under.b),
        255,
    )
}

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

fn contrast(a: Rgba, b: Rgba) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// The fill a button of `kind` shows in `state`, over the window, and its
/// label's color.
fn shown(dark: bool, kind: Kind, state: State) -> (Rgba, Rgba) {
    let p = palette(dark);
    let at = |slot: u8| p.get(PaletteIndex(slot));
    let l = look(kind, state);
    let (slot, alpha) = l.fill.expect("a filled kind");
    let mut fill = at(slot);
    fill.a = u8::try_from(u16::from(fill.a) * u16::from(alpha) / 255)
        .expect("a product of two bytes over 255");
    (over(fill, at(role::BG)), at(l.ink))
}

#[test]
fn pressed_is_darker_than_hover_for_amber_and_the_ink_steps_the_other_way() {
    for dark in [false, true] {
        let lum = |kind, state| luminance(shown(dark, kind, state).0);
        let (rest, hover, pressed) = (
            lum(Kind::Attention, State::Rest),
            lum(Kind::Attention, State::Hover),
            lum(Kind::Attention, State::Pressed),
        );
        assert!(
            pressed < hover && hover <= rest,
            "attention dark={dark}: rest {rest:.4} hover {hover:.4} pressed {pressed:.4}"
        );
        // the ink button steps from the ink toward the window: lighter in
        // light, darker in dark, and pressed furthest
        let (rest, hover, pressed) = (
            lum(Kind::Primary, State::Rest),
            lum(Kind::Primary, State::Hover),
            lum(Kind::Primary, State::Pressed),
        );
        if dark {
            assert!(
                pressed < hover && hover < rest,
                "primary dark: {rest:.4} {hover:.4} {pressed:.4}"
            );
        } else {
            assert!(
                pressed > hover && hover > rest,
                "primary light: {rest:.4} {hover:.4} {pressed:.4}"
            );
        }
    }
}

#[test]
fn a_filled_label_keeps_4_5_to_1_in_every_state() {
    for dark in [false, true] {
        for kind in [Kind::Primary, Kind::Attention] {
            for state in [State::Rest, State::Hover, State::Pressed] {
                let (fill, ink) = shown(dark, kind, state);
                let ratio = contrast(ink, fill);
                println!("dark={dark} {kind:?} {state:?}: {ratio:.2}");
                assert!(ratio >= 4.5, "dark={dark} {kind:?} {state:?}: {ratio:.2}");
            }
        }
    }
}

#[test]
fn a_disabled_attention_button_keeps_no_amber() {
    let amber = [
        role::ACCENT,
        role::ON_ACCENT,
        role::ACCENT_HOVER,
        role::ACCENT_PRESSED,
    ];
    let attention = look(Kind::Attention, State::Disabled);
    let (slot, _) = attention.fill.expect("a quiet fill");
    assert!(!amber.contains(&slot), "fill {slot}");
    assert!(!amber.contains(&attention.ink), "ink {}", attention.ink);
    // it is what a disabled secondary button is
    let secondary = look(Kind::Secondary, State::Disabled);
    assert_eq!(attention, secondary);
    // and so are the other solid kinds
    assert_eq!(look(Kind::Primary, State::Disabled), secondary);
}

#[test]
fn only_a_ghost_label_is_regular_weight() {
    use ev_desk::chrome::controls::label_style;
    use ev_draw::text::{FontId, TextStyle};
    let style = |font| TextStyle {
        font: FontId(font),
        size: 13.0,
        line_height: 18.0,
        paint: ev_draw::color::Paint::indexed(0),
        underline: false,
        strike: false,
        background: None,
    };
    let (regular, medium) = (style(1), style(2));
    for kind in [
        Kind::Primary,
        Kind::Attention,
        Kind::Secondary,
        Kind::Danger,
        Kind::Link,
    ] {
        assert_eq!(label_style(kind, (regular, medium)).font, medium.font);
    }
    assert_eq!(
        label_style(Kind::Ghost, (regular, medium)).font,
        regular.font
    );
}
