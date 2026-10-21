//! Static SVGs become bounded, cached images; only workers parse and rasterize.

use std::sync::Arc;

use gpui::{
    App, Div, ElementId, IntoElement, ParentElement, RenderOnce, Styled, StyledImage, Window, div,
    img, px,
};

use crate::theme;

mod cache;
#[cfg(feature = "perf")]
pub mod perf;
mod raster;
pub(crate) use raster::straight_bgra;
#[cfg(test)]
mod tests;

/// How many visuals have finished, so a transcript can follow its tail as
/// one replaces its placeholder.
pub(crate) fn revision(cx: &App) -> u64 {
    cx.try_global::<cache::Cache>()
        .map_or(0, |cache| cache.revision)
}

/// The tallest a visual shows, in logical pixels.
const MAX_HEIGHT: f32 = 600.;
/// The width an SVG without its own size fills, as a browser fills a page.
const FILL: f32 = 800.;
/// The height a visual of unknown size holds while it is prepared.
const PENDING: f32 = 120.;

/// Constructing Markdown elements does not start work; layout requests only the
/// visuals reached by the transcript's virtual list. `size` is the hint read
/// at parse time, so the place a visual takes does not change once drawn.
pub fn visual(source: Arc<str>, hash: u64, size: Option<(f32, f32)>) -> impl IntoElement {
    Visual { source, hash, size }
}

/// The size an SVG shows at, read from its root tag alone: its `width` and
/// `height`, else its `viewBox` scaled to fill. Units other than pixels,
/// percentages and broken values give no hint.
pub fn size_hint(source: &str) -> Option<(f32, f32)> {
    let tag = &source[source.find("<svg")?..];
    let tag = &tag[..tag.find('>')?];
    let view_box = attribute(tag, "viewBox").and_then(|value| {
        let mut numbers = value.split([' ', ',']).filter(|n| !n.is_empty());
        let (_, _, w, h) = (
            numbers.next()?,
            numbers.next()?,
            numbers.next()?,
            numbers.next()?,
        );
        Some((length(w)?, length(h)?))
    });
    match (
        attribute(tag, "width").and_then(length),
        attribute(tag, "height").and_then(length),
    ) {
        (Some(w), Some(h)) => Some((w, h)),
        // the renderer takes a missing side from the view box, as it is.
        (Some(w), None) => view_box.map(|(_, vh)| (w, vh)),
        (None, Some(h)) => view_box.map(|(vw, _)| (vw, h)),
        (None, None) => view_box.map(|(w, h)| fill(w, h)),
    }
    .filter(|&(w, h)| w.is_finite() && h.is_finite() && (w / h).is_normal() && (h / w).is_normal())
}

/// The value of attribute `name` in the start tag `tag`.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = tag;
    loop {
        let at = rest.find(name)?;
        let spaced = rest[..at].ends_with(|c: char| c.is_ascii_whitespace());
        rest = &rest[at + name.len()..];
        let Some(value) = rest.trim_start().strip_prefix('=').filter(|_| spaced) else {
            continue;
        };
        let value = value.trim_start();
        let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let value = &value[1..];
        return value.find(quote).map(|end| &value[..end]);
    }
}

/// A positive length in pixels, as SVG writes it with or without `px`.
fn length(value: &str) -> Option<f32> {
    let value = value.trim();
    let number = value.strip_suffix("px").unwrap_or(value);
    number
        .parse::<f32>()
        .ok()
        .filter(|n| n.is_finite() && *n > 0.)
}

/// A size scaled to fill the width an SVG without its own size takes.
fn fill(width: f32, height: f32) -> (f32, f32) {
    (FILL, FILL * height / width)
}

/// The height a visual of `size` takes in a column `width` wide.
pub fn shown_height(size: Option<(f32, f32)>, width: f32) -> f32 {
    size.map_or(PENDING, |(w, h)| shown_width(w, h).min(width) * h / w)
}

/// The widest a visual of `width` by `height` shows: no wider than itself,
/// nor than keeps it within the tallest height.
fn shown_width(width: f32, height: f32) -> f32 {
    width.min(MAX_HEIGHT * width / height)
}

/// A box the size `width` by `height` shows at, centered in the column.
fn frame(width: f32, height: f32) -> Div {
    let mut frame = div()
        .relative()
        .w_full()
        .max_w(px(shown_width(width, height)))
        .mx_auto();
    frame.style().aspect_ratio = Some(width / height);
    frame
}

#[derive(IntoElement)]
struct Visual {
    source: Arc<str>,
    hash: u64,
    size: Option<(f32, f32)>,
}

#[derive(Default)]
struct Local {
    lease: Arc<()>,
    failure: Option<Arc<str>>,
}

impl Visual {
    fn status(&self, window: &mut Window, cx: &mut App) -> cache::Status {
        window.with_global_id(
            ElementId::NamedInteger("svg-image".into(), self.hash),
            |id, window| {
                window.with_element_state(id, |local: Option<Local>, window| {
                    let mut local = local.unwrap_or_default();
                    let state = local.failure.as_ref().map_or_else(
                        || cache::request(self.source.clone(), self.hash, &local.lease, window, cx),
                        |reason| cache::Status::Failed(reason.clone()),
                    );
                    if let cache::Status::Failed(reason) = &state {
                        // do not retry an over-capacity working set on every completion.
                        // source mode or unmounting drops this element-local failure.
                        local.failure = Some(reason.clone());
                    }
                    (state, local)
                })
            },
        )
    }
}

impl RenderOnce for Visual {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        match self.status(window, cx) {
            cache::Status::Ready(raster) => frame(raster.width, raster.height)
                .child(
                    img(raster.image.clone())
                        .object_fit(gpui::ObjectFit::Contain)
                        .absolute()
                        .size_full(),
                )
                .into_any_element(),
            cache::Status::Pending => match self.size {
                Some((w, h)) => frame(w, h),
                None => div().h(px(PENDING)),
            }
            .into_any_element(),
            cache::Status::Failed(reason) => div()
                .text_xs()
                .text_color(theme::faint())
                .child(gpui::SharedString::from(reason))
                .into_any_element(),
        }
    }
}
