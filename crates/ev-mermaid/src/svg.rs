use std::fmt::Write as _;

use crate::{Anchor, Font, Item, Paint, Role, Scene, Seg, Stroke, Weight};

fn color(role: Role) -> &'static str {
    match role {
        Role::Canvas => "#161514",
        Role::Text => "#e8e6e1",
        Role::Muted | Role::TaskDone => "#9d9990",
        Role::Line => "#b4b0a8",
        Role::Surface => "#242321",
        Role::SurfaceAlt => "#2f2d2a",
        Role::Border => "#45423e",
        Role::Command | Role::Critical => "#ee8f86",
        Role::Event => "#dca55c",
        Role::ReadModel => "#86c79a",
        Role::Processor => "#b39ddb",
        Role::Task => "#8ab4f8",
        Role::TaskActive => "#4c8dff",
    }
}

fn paint(fill: Option<Paint>, stroke: Option<Stroke>) -> String {
    let mut out = match fill {
        Some(p) => format!(r#" fill="{}" fill-opacity="{}""#, color(p.role), p.alpha),
        None => r#" fill="none""#.to_string(),
    };
    if let Some(s) = stroke {
        let _ = write!(
            out,
            r#" stroke="{}" stroke-width="{}""#,
            color(s.role),
            s.width
        );
        if let Some((a, b)) = s.dash {
            let _ = write!(out, r#" stroke-dasharray="{a} {b}""#);
        }
    }
    out
}

/// Serializes a scene as a standalone SVG in ev's dark palette.
///
/// Text stays literal, with XML metacharacters escaped and characters
/// forbidden in XML 1.0 replaced by the Unicode replacement character.
/// No fonts are embedded; install IBM Plex Sans and Mono for the intended
/// appearance. Use the same text measure for layout as for display.
pub fn svg(scene: &Scene) -> String {
    let mut out = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" font-family="IBM Plex Sans" stroke-linecap="round"><rect width="{w}" height="{h}" rx="10" fill="{bg}"/>"#,
        w = scene.width,
        h = scene.height,
        bg = color(Role::Canvas)
    );
    for item in &scene.items {
        match item {
            Item::Rect {
                x,
                y,
                w,
                h,
                radius,
                fill,
                stroke,
            } => {
                let _ = write!(
                    out,
                    r#"<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{radius}"{}/>"#,
                    paint(*fill, *stroke)
                );
            }
            Item::Path { segs, fill, stroke } => {
                let d = path(segs);
                let _ = write!(out, r#"<path d="{d}"{}/>"#, paint(*fill, *stroke));
            }
            Item::Text {
                x,
                y,
                text,
                font,
                role,
                anchor,
            } => {
                write_text(&mut out, *x, *y, text, *font, *role, *anchor);
            }
        }
    }
    out + "</svg>"
}

fn escape_text(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\t'
            | '\n'
            | '\r'
            | '\u{20}'..='\u{d7ff}'
            | '\u{e000}'..='\u{fffd}'
            | '\u{10000}'..='\u{10ffff}' => out.push(ch),
            _ => out.push('\u{fffd}'),
        }
    }
    out
}

fn path(segs: &[Seg]) -> String {
    let mut d = String::new();
    for seg in segs {
        let _ = match seg {
            Seg::Move(p) => write!(d, "M{},{} ", p.x, p.y),
            Seg::Line(p) => write!(d, "L{},{} ", p.x, p.y),
            Seg::Cubic(a, b, c) => {
                write!(d, "C{},{} {},{} {},{} ", a.x, a.y, b.x, b.y, c.x, c.y)
            }
            Seg::Close => write!(d, "Z "),
        };
    }
    d
}

fn write_text(
    out: &mut String,
    x: f32,
    y: f32,
    text: &str,
    font: Font,
    role: Role,
    anchor: Anchor,
) {
    let weight = match font.weight {
        Weight::Regular => 400,
        Weight::Medium => 500,
        Weight::Semibold => 600,
    };
    let anchor = match anchor {
        Anchor::Start => "start",
        Anchor::Middle => "middle",
    };
    let text = escape_text(text);
    let family = if font.mono {
        "IBM Plex Mono"
    } else {
        "IBM Plex Sans"
    };
    let style = if font.italic { "italic" } else { "normal" };
    let _ = write!(
        out,
        r#"<text x="{x}" y="{y}" dominant-baseline="central" text-anchor="{anchor}" font-family="{family}" font-style="{style}" font-size="{}" font-weight="{weight}" fill="{}">{text}</text>"#,
        font.size,
        color(role)
    );
}
