//! A gallery for looking at diagrams without the window: renders every
//! `.mmd` file in `$EV_MERMAID_GALLERY` to an SVG beside it, in the dark
//! palette, with text measured at a fixed advance close to IBM Plex Sans.
//!
//! cargo test -p ev-mermaid --test gallery -- --ignored

use std::fmt::Write as _;

use ev_mermaid::{Anchor, FixedWidth, Item, Paint, Role, Scene, Seg, Stroke, Weight};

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

fn svg(scene: &Scene) -> String {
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
                let weight = match font.weight {
                    Weight::Regular => 400,
                    Weight::Medium => 500,
                    Weight::Semibold => 600,
                };
                let anchor = match anchor {
                    Anchor::Start => "start",
                    Anchor::Middle => "middle",
                };
                let text = text.replace('&', "&amp;").replace('<', "&lt;");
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
                    color(*role)
                );
            }
        }
    }
    out + "</svg>"
}

#[test]
#[ignore = "writes files; run by hand"]
fn gallery() {
    let Some(dir) = std::env::var_os("EV_MERMAID_GALLERY") else {
        return;
    };
    for entry in std::fs::read_dir(&dir).expect("reads the gallery") {
        let path = entry.expect("an entry").path();
        if path.extension().is_none_or(|e| e != "mmd") {
            continue;
        }
        let source = std::fs::read_to_string(&path).expect("reads a diagram");
        let scene = ev_mermaid::render(&source, &FixedWidth(0.56))
            .unwrap_or_else(|err| panic!("{}: {err}", path.display()));
        std::fs::write(path.with_extension("svg"), svg(&scene)).expect("writes");
    }
}
