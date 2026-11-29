//! Diagrams and pictures in an answer: a closed `mermaid` fence and a
//! closed `svg` fence, each on a panel with a label (`mermaid`, `svg`) and
//! a switch to the fence's text. **Source** shows the text and
//! **Diagram** brings the drawing back.
//!
//! **Mermaid.** A worker lays the diagram out the first time a row asks
//! (the row guesses a height and paints again when the layout lands).
//! The drawing is tiles in the colors of the theme on screen: a theme
//! switch rasterizes the tiles again and the other theme's tiles stay
//! until the new ones are ready. A diagram wider than the column is
//! scaled down to no less than 75 percent; past that, the panel clips it.
//! A ready drawing has no frame and no footer: its `mermaid` label and its
//! Fit, Source and Expand actions show only while the pointer is on it or
//! an action has keyboard focus. Ready feed bodies
//! accept horizontal gestures and pointer-anchored pinch; retained full tiles
//! move under a fixed body clip without preparing the row again. Fit restores
//! the overview, and bounded visible detail overlays it when ready. A diagram that does
//! not parse shows its source with the reason under it, `mermaid:
//! <error>`.
//!
//! **SVG.** The raster is at most 600 points tall and no wider than the
//! column, at the size of the picture rounded up to a rung of a ladder so
//! that nearby column widths share one raster. A picture that cannot be
//! drawn shows its source and `svg: <reason>`.
//!
//! The data plane makes a diagram block of a `mermaid` fence only; a
//! fence in `svg` stays code, and is a picture here when it is one row.

use ev_draw::color::{Paint, Rgba};
use ev_draw::geom::Rect;
use ev_draw::image::{ImageDraw, ImageKey, ImageState, ImageStyle, Placed, place_image_with};
use ev_draw::instance::Instance;
use ev_live::row::model::TextBlock;
use ev_raster::svg;
use ev_ui::slot;

use super::{Canvas, lined, tint};
use crate::feed::copy::CODE_HEADER;
use crate::feed::hit::Hit;
use crate::pictures::{Layout, Pictures};
use crate::theme::{MONO_LINE, height, role, slots, space};

/// The most lines of source a panel shows.
pub const SOURCE_LINES: usize = 400;
/// Space inside a panel, left and right.
const PAD: f32 = 12.0;
/// The panel's header: the label and the switch.
const HEADER: f32 = 24.0;
/// The panel's top margin in the row.
const TOP: f32 = 0.0;
/// What a diagram's panel guesses before its layout is known.
const GUESS: f32 = 150.0;
/// The smallest a wide diagram is drawn at.
const LEAST_FIT: f32 = 0.75;

/// Whether the code block with `lang` is a picture of its own: an SVG
/// fence that is one row.
pub fn is_svg(lang: &str) -> bool {
    lang == "svg"
}

/// The height of a Mermaid block, from what is known without starting
/// anything.
pub fn estimate_mermaid(pictures: &Pictures, b: &TextBlock, width: f32) -> f32 {
    match pictures.laid_out_size(&b.text) {
        Some((w, h)) => {
            let fit = ((width - PAD) / w).clamp(LEAST_FIT, 1.0);
            TOP + HEADER + h * fit + PAD
        }
        None => TOP + GUESS,
    }
}

/// The height of an SVG block, from its root tag.
pub fn estimate_svg(b: &TextBlock, width: f32) -> f32 {
    let drawn =
        svg::size_hint(&b.text).map_or(GUESS, |logical| svg::display_size(logical, width - PAD).1);
    TOP + HEADER + drawn + PAD
}

/// The panel, its label and its switch.
fn chrome(c: &mut Canvas, rect: Rect, label: &str, switch: Option<&str>, edge: u8) -> f32 {
    let st = c.st;
    c.framed(rect, slots::CODE_BG, edge, 10.0);
    c.label(
        label,
        tint(st.small, slots::FAINT),
        rect.x + PAD,
        rect.y + 4.0,
    );
    if let Some(words) = switch {
        let width = c.label_right(
            words,
            tint(st.small, slots::LINK),
            rect.x + rect.w - PAD,
            rect.y + 4.0,
        );
        let hit = Rect::new(
            rect.x + rect.w - PAD - width - 6.0,
            rect.y,
            width + 12.0,
            HEADER,
        );
        c.hit(hit, Hit::Source);
        return hit.x;
    }
    rect.x + rect.w
}

/// The literal prefix the panel displays and makes selectable.
pub(super) fn source_excerpt(source: &str, document: bool) -> &str {
    if document {
        return ev_live::row::document::diagram_source(source);
    }
    let end = source
        .match_indices('\n')
        .nth(SOURCE_LINES - 1)
        .filter(|(at, _)| at + 1 < source.len())
        .map_or(source.len(), |(at, _)| at);
    &source[..end]
}

/// The source of the block, wrapped in the panel, and a line under it
/// when there is a reason. Returns the panel's height.
fn source_panel(
    c: &mut Canvas,
    b: &TextBlock,
    label: &str,
    (x, y, w): (f32, f32, f32),
    reason: Option<&str>,
) -> f32 {
    let st = c.st;
    let source = source_excerpt(&b.text, c.document);
    let mono = lined(st.mono, MONO_LINE);
    let room = Some(w - 2.0 * PAD);
    let mut at = y + HEADER;
    if !source.is_empty() {
        at += c.put(source, mono, ev_draw::geom::Point::new(x + PAD, at), room);
        c.cx.builder.select_last_text(0);
        if reason.is_some() {
            c.cx.builder.mark_conditional_copy();
        }
    }
    if source.len() < b.text.len() {
        let (text, style) = if c.document {
            at += 4.0;
            (
                ev_live::row::document::SOURCE_NOTICE,
                tint(st.caption, slot::TEXT_DIM),
            )
        } else {
            ("\u{2026}", mono)
        };
        at += c.put(text, style, ev_draw::geom::Point::new(x + PAD, at), room);
    }
    if let Some(reason) = reason {
        at += 4.0;
        at += c.put(
            reason,
            st.small,
            ev_draw::geom::Point::new(x + PAD, at),
            room,
        );
    }
    let height = at - y + PAD;
    let panel = Rect::new(x, y, w, height);
    // the switch's specific hit takes precedence over the panel marker
    c.cx.builder.hit(panel, CODE_HEADER);
    let (switch, edge) = if reason.is_some() {
        (None, slots::FAILED)
    } else {
        (Some("Diagram"), slot::BORDER)
    };
    chrome(c, panel, label, switch, edge);
    height
}

/// A Mermaid block.
pub fn mermaid(c: &mut Canvas, b: &TextBlock, (x, y, w): (f32, f32, f32)) -> f32 {
    // the panel is a box that holds text: it reaches one bleed left of
    // the column's edge, so its label lands on it
    let (x, w) = (x - PAD, w + PAD);
    let top = y + TOP;
    let row = c.row.row_id();
    if c.row.source() {
        return TOP + source_panel(c, b, "mermaid", (x, top, w), None);
    }
    let (layout_key, layout) = c.pictures.layout(&b.text);
    match layout {
        Layout::Pending => {
            // the size is not known yet: a guess, and a paint again when
            // the layout lands
            c.pictures.note(layout_key, c.session, row);
            chrome(
                c,
                Rect::new(x, top, w, GUESS),
                "mermaid",
                None,
                slot::BORDER,
            );
            TOP + GUESS
        }
        Layout::Failed(reason) => {
            TOP + source_panel(
                c,
                b,
                "mermaid",
                (x, top, w),
                Some(&format!("mermaid: {reason}")),
            )
        }
        Layout::Ready(diagram) => {
            let (dw, dh) = diagram.size();
            let inner = w - 2.0 * PAD;
            let fit = (inner / dw).clamp(LEAST_FIT, 1.0);
            let shown = dw * fit;
            let wide = shown > inner + 0.5;
            let pan = if wide && c.document {
                c.row.pan().clamp(0.0, shown - inner)
            } else {
                0.0
            };
            let header = if c.document {
                HEADER
            } else {
                header_height(inner)
            };
            let height = header + dh * fit + PAD;
            let panel = Rect::new(x, top, w, height);
            if c.document {
                chrome(c, panel, "mermaid", Some("Source"), slot::BORDER);
            } else {
                inline_chrome(c, panel, header);
            }
            if wide && c.document {
                arrows(c, panel, (pan > 0.5, pan < shown - inner - 0.5));
            }
            c.cx.builder.hit(
                Rect::new(x + PAD, top + header, inner, dh * fit),
                crate::feed::hit::EXPAND,
            );
            tiles(
                c,
                (layout_key, diagram),
                (Rect::new(x + PAD, top + header, inner, dh * fit), fit, pan),
                row,
            );
            TOP + height
        }
    }
}

/// The header a ready drawing reserves above its body `inner` wide: the
/// actions wrap below the label before they compete with its room.
fn header_height(inner: f32) -> f32 {
    if inner < 280.0 { 2.0 * HEADER } else { HEADER }
}

/// The quiet words of a ready drawing's header, as the floating labels
/// draw them.
pub(crate) fn header_style(st: &crate::theme::Styles) -> ev_draw::text::TextStyle {
    lined(tint(st.small, role::TEXT_2), super::LABEL)
}

/// The panel of a ready drawing whose body is `body`, and where its
/// `mermaid` label starts, both in the row's coordinates.
pub(crate) fn header_of(body: Rect) -> (Rect, ev_draw::geom::Point) {
    let header = header_height(body.w);
    let panel = Rect::new(
        body.x - PAD,
        body.y - header,
        body.w + 2.0 * PAD,
        header + body.h + PAD,
    );
    (
        panel,
        ev_draw::geom::Point::new(body.x, panel.y + space::S4),
    )
}

/// Ready drawings use whitespace, not the source panel's filled frame.
/// The chunk keeps only the actions' places: their words float over them
/// while the reader is on the drawing (`FeedTab::diagram_header_controls`),
/// so hovering never prepares the row again.
fn inline_chrome(c: &mut Canvas, panel: Rect, header: f32) {
    let style = header_style(&c.st);
    let actions_y = panel.y + header - HEADER;
    let mut right = panel.x + panel.w - PAD;
    for (words, id) in [
        ("Expand", crate::feed::hit::EXPAND_CONTROL),
        ("Source", Hit::Source.id()),
        ("Fit", Hit::Fit.id()),
    ] {
        let target = (c.width(words, style) + space::S8).max(height::SMALL);
        c.cx.builder.hit(
            Rect::new(right - target, actions_y, target, height::SMALL),
            id,
        );
        right -= target + space::S4;
    }
}

/// The two arrows in a Markdown diagram's header; a dim one cannot scroll.
fn arrows(c: &mut Canvas, panel: Rect, (left, right): (bool, bool)) {
    let st = c.st;
    // left of the switch, which sits at the right edge
    let at = panel.x + panel.w - 96.0;
    for (n, (glyph, live, hit)) in [
        ("\u{2039}", left, Hit::Pan(false)),
        ("\u{203A}", right, Hit::Pan(true)),
    ]
    .into_iter()
    .enumerate()
    {
        let x = at + n as f32 * 22.0;
        let style = if live {
            tint(st.small, slots::LINK)
        } else {
            tint(st.small, slots::FAINT)
        };
        c.label(glyph, style, x + 6.0, panel.y + 4.0);
        if live {
            c.hit(Rect::new(x, panel.y, 22.0, HEADER), hit);
        }
    }
}

/// The tiles of the diagram in the theme on screen, each cut to the
/// visible part of the panel.
fn tiles(
    c: &mut Canvas,
    (layout_key, diagram): (ImageKey, std::sync::Arc<ev_raster::diagram::Diagram>),
    (area, fit, pan): (Rect, f32, f32),
    row: u64,
) {
    let dark = c.pictures.dark();
    let factor = c.cx.scale.0;
    let per_unit = fit * factor;
    let grid = diagram.grid(per_unit);
    let first = c.cx.builder.image_count();
    let (w, h) = diagram.size();
    c.cx.builder
        .set_image_content(ev_draw::chunk::ImageContent {
            key: layout_key,
            size: ev_draw::geom::Size::new(w * fit, h * fit),
            raster: [grid.width, grid.height, grid.cols, grid.rows],
            factor,
            first,
            layout: diagram,
        });
    for tile_row in 0..grid.rows {
        for col in 0..grid.cols {
            let Some((px, py, pw, ph)) = grid.tile(col, tile_row) else {
                continue;
            };
            let key =
                crate::pictures::Pictures::tile_key(layout_key, dark, per_unit, (col, tile_row));
            let other =
                crate::pictures::Pictures::tile_key(layout_key, !dark, per_unit, (col, tile_row));
            if c.document {
                c.pictures
                    .register_tile(layout_key, key, dark, per_unit, (px, py, pw, ph));
            } else {
                c.pictures
                    .register_overview(layout_key, key, dark, per_unit, (px, py, pw, ph));
            }
            // the other theme's tile, until this one is made: it may
            // never have been asked for, and then it is nothing
            let full = Rect::new(
                area.x + px as f32 / factor - pan,
                area.y + py as f32 / factor,
                pw as f32 / factor,
                ph as f32 / factor,
            );
            // feed presentation moves full tiles under a fixed clip; cropping here
            // would permanently discard the pixels a gesture later reveals.
            if !c.document {
                c.cx.builder
                    .image(ImageDraw::new(full, key).fallback(other));
                continue;
            }
            let visible = full.intersect(area);
            if visible.w <= 0.0 || visible.h <= 0.0 {
                continue;
            }
            let src = Rect::new(
                (visible.x - full.x) / full.w,
                (visible.y - full.y) / full.h,
                visible.w / full.w,
                visible.h / full.h,
            );
            let store = c.pictures.store();
            if matches!(store.peek(key), ImageState::Pending { .. }) {
                c.cx.builder
                    .back(Instance::quad(visible, Paint::indexed(slots::CODE_BG)));
                // the store tells when it fails; the row paints again
                store.watch(key);
                c.pictures.note(key, c.session, row);
            }
            c.cx.builder
                .image(ImageDraw::new(visible, key).source(src).fallback(other));
        }
    }
}

/// An SVG fence that is one row.
pub fn svg_picture(c: &mut Canvas, b: &TextBlock, (x, y, w): (f32, f32, f32)) -> f32 {
    let (x, w) = (x - PAD, w + PAD);
    let top = y + TOP;
    let row = c.row.row_id();
    let inner = w - 2.0 * PAD;
    if c.row.source() {
        return TOP + source_panel(c, b, "svg", (x, top, w), None);
    }
    let Some(logical) = svg::size_hint(&b.text) else {
        return TOP + source_panel(c, b, "svg", (x, top, w), Some("svg: The SVG has no size"));
    };
    let display = svg::display_size(logical, inner);
    // the raster for this display size and scale, from the ladder
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // limits of a picture
    let limit = (
        (logical.0 * 2.0).ceil().min(1600.0) as u32,
        (logical.1 * 2.0).ceil().min(1600.0) as u32,
    );
    let size = svg::raster_size(display, c.cx.scale.0, limit);
    let registration = match c.pictures.request_svg(&b.text, size) {
        Ok(registration) => registration,
        Err(reason) => {
            return TOP + source_panel(c, b, "svg", (x, top, w), Some(&format!("svg: {reason}")));
        }
    };
    let key = registration.key();
    let rect = Rect::new(x + PAD, top + HEADER, display.0, display.1);
    let style = ImageStyle {
        placeholder: Paint::Literal(Rgba::TRANSPARENT),
        ..ImageStyle::default()
    };
    let placed = place_image_with(c.cx.builder, rect, key, c.pictures.store(), &style);
    if matches!(placed, Placed::Pending { .. }) || (!c.document && matches!(placed, Placed::Ready))
    {
        // after the first ready notification, keep a failure watch for reloads.
        c.pictures.note_pending_svg(
            &registration,
            c.session,
            row,
            !c.document && matches!(placed, Placed::Pending { .. }),
        );
    }
    // the failed source panel also keeps the result for the life of its row
    c.cx.builder.keep_image(registration);
    if let Placed::Failed(reason) = placed {
        return TOP + source_panel(c, b, "svg", (x, top, w), Some(&format!("svg: {reason}")));
    }
    let height = HEADER + display.1 + PAD;
    let switch = chrome(
        c,
        Rect::new(x, top, w, height),
        "svg",
        Some("Source"),
        slot::BORDER,
    );
    if !c.document && matches!(placed, Placed::Ready) {
        let right = switch - 8.0;
        let width = c.label_right("Expand", tint(c.st.small, slots::LINK), right, top + 4.0);
        c.hit(
            Rect::new(right - width - 6.0, top, width + 12.0, HEADER),
            Hit::ExpandSvg,
        );
    }
    TOP + height
}
