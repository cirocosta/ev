//! Static SVGs become bounded, cached images; only workers parse and rasterize.

use std::sync::Arc;

use gpui::{
    App, ElementId, IntoElement, ParentElement, RenderOnce, Styled, StyledImage, Window, div, img,
    px,
};

use crate::theme;

mod cache;
#[cfg(feature = "perf")]
pub mod perf;
mod raster;
#[cfg(test)]
mod tests;

pub(crate) fn revision(cx: &App) -> u64 {
    cx.try_global::<cache::Cache>()
        .map_or(0, |cache| cache.revision)
}

/// Constructing Markdown elements does not start work; layout requests only the
/// visuals reached by the transcript's virtual list.
pub fn visual(source: Arc<str>, hash: u64) -> impl IntoElement {
    Visual { source, hash }
}

#[derive(IntoElement)]
struct Visual {
    source: Arc<str>,
    hash: u64,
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
            cache::Status::Ready(raster) => {
                let mut frame = div().relative().w_full().max_h(px(600.));
                frame.style().aspect_ratio = Some(raster.width / raster.height);
                frame
                    .child(
                        img(raster.image.clone())
                            .object_fit(gpui::ObjectFit::Contain)
                            .absolute()
                            .size_full(),
                    )
                    .into_any_element()
            }
            cache::Status::Pending => div()
                .h(px(120.))
                .text_xs()
                .text_color(theme::faint())
                .child("Preparing SVG...")
                .into_any_element(),
            cache::Status::Failed(reason) => div()
                .text_xs()
                .text_color(theme::faint())
                .child(format!(
                    "SVG preview unavailable: {reason}. Select Source to inspect it."
                ))
                .into_any_element(),
        }
    }
}
