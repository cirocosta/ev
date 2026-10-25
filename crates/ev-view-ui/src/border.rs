//! Borders painted as one quad. GPUI paints an element's border as four
//! copies of its quad, each under the mask of one side, and each copy
//! costs the scene an insert into its bounds tree; the rows that hang
//! from a rule paint thousands of them a second. The copies are of a
//! quad whose inside is clear, so one unmasked copy covers the same
//! pixels.

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, Refineable as _, Style, StyleRefinement, Styled, Window, quad,
};

/// An element whose border this paints, once, over what it draws.
pub struct Single {
    child: AnyElement,
    border: StyleRefinement,
}

/// `element` with its border painted as one quad: its border still takes
/// its room, and shows the same. Only for an element without opacity or
/// a border that changes on hover.
pub fn single<E: Styled + IntoElement>(mut element: E) -> Single {
    let style = element.style();
    debug_assert!(style.opacity.is_none(), "opacity would skip the border");
    let border = StyleRefinement {
        border_widths: style.border_widths.clone(),
        corner_radii: style.corner_radii.clone(),
        border_style: style.border_style,
        // without a color, the element paints no border of its own.
        border_color: style.border_color.take(),
        ..StyleRefinement::default()
    };
    Single {
        child: element.into_any_element(),
        border,
    }
}

impl IntoElement for Single {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for Single {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
        let mut style = Style::default();
        style.refine(&self.border);
        let Some(color) = style.border_color.filter(|c| !c.is_transparent()) else {
            return;
        };
        let rem = window.rem_size();
        let widths = style.border_widths.to_pixels(rem);
        if widths.max() <= Pixels::ZERO {
            return;
        }
        let radii = style
            .corner_radii
            .to_pixels(rem)
            .clamp_radii_for_quad_size(bounds.size);
        let mut clear = color;
        clear.a = 0.;
        window.paint_quad(quad(
            bounds,
            radii,
            clear,
            widths,
            color,
            style.border_style,
        ));
    }
}
