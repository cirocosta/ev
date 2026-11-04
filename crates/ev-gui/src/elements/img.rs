use crate::{
    App, Bounds, DefiniteLength, Element, ElementId, GlobalElementId, Hitbox, InteractiveElement,
    Interactivity, IntoElement, LayoutId, Length, ObjectFit, Pixels, RenderImage, StyleRefinement,
    Styled, Window, px,
};

use crate::util::ResultExt;
use std::sync::Arc;

/// An image element.
pub struct Img {
    interactivity: Interactivity,
    source: Arc<RenderImage>,
    object_fit: ObjectFit,
}

/// Create a new image element.
#[track_caller]
pub fn img(source: Arc<RenderImage>) -> Img {
    Img {
        interactivity: Interactivity::new(),
        source,
        object_fit: ObjectFit::Contain,
    }
}

impl Img {
    /// Set the object fit for the image.
    pub fn object_fit(mut self, object_fit: ObjectFit) -> Self {
        self.object_fit = object_fit;
        self
    }
}

impl Element for Img {
    type RequestLayoutState = ();
    type PrepaintState = Option<Hitbox>;

    fn id(&self) -> Option<ElementId> {
        self.interactivity.element_id.clone()
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let layout_id =
            self.interactivity
                .request_layout(global_id, window, cx, |mut style, window, cx| {
                    let image_size = self.source.render_size();
                    style.aspect_ratio = Some(image_size.width / image_size.height);

                    if let Length::Auto = style.size.width {
                        style.size.width = match style.size.height {
                            Length::Definite(DefiniteLength::Absolute(abs_length)) => {
                                let height_px = abs_length.to_pixels(window.rem_size());
                                Length::Definite(
                                    px(image_size.width.0 * height_px.0 / image_size.height.0)
                                        .into(),
                                )
                            }
                            _ => Length::Definite(image_size.width.into()),
                        };
                    }

                    if let Length::Auto = style.size.height {
                        style.size.height = match style.size.width {
                            Length::Definite(DefiniteLength::Absolute(abs_length)) => {
                                let width_px = abs_length.to_pixels(window.rem_size());
                                Length::Definite(
                                    px(image_size.height.0 * width_px.0 / image_size.width.0)
                                        .into(),
                                )
                            }
                            _ => Length::Definite(image_size.height.into()),
                        };
                    }

                    window.request_layout(style, None, cx)
                });
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.interactivity.prepaint(
            global_id,
            bounds,
            bounds.size,
            window,
            cx,
            |_, _, hitbox, _, _| hitbox,
        )
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let source = self.source.clone();
        self.interactivity.paint(
            global_id,
            bounds,
            hitbox.as_ref(),
            window,
            cx,
            |style, window, _| {
                let new_bounds = self.object_fit.get_bounds(bounds, source.size());
                let corner_radii = style
                    .corner_radii
                    .to_pixels(window.rem_size())
                    .clamp_radii_for_quad_size(new_bounds.size);
                window
                    .paint_image(new_bounds, corner_radii, source)
                    .log_err();
            },
        )
    }
}

impl Styled for Img {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.interactivity.base_style
    }
}

impl InteractiveElement for Img {
    fn interactivity(&mut self) -> &mut Interactivity {
        &mut self.interactivity
    }
}

impl IntoElement for Img {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}
