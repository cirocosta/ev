//! Parts of the session view drawn as views of their own: the bar, the
//! transcript and the inspector. Each draws again only when the session
//! view notifies, so a frame that changes only the rest, such as a key
//! typed in the box or a frame of the sidebar's dots, reuses them as
//! they were drawn.

use gpui::{
    AnyElement, AnyView, AppContext as _, Context, Entity, IntoElement, ParentElement, Render,
    StyleRefinement, Styled, Subscription, WeakEntity, Window, div, px, relative,
};

use super::SessionView;

type Draw = fn(
    &mut SessionView,
    &Entity<SessionView>,
    &mut Window,
    &mut Context<SessionView>,
) -> AnyElement;

pub(super) struct Pane {
    session: WeakEntity<SessionView>,
    draw: Draw,
}

impl Render for Pane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let draw = self.draw;
        match self.session.upgrade() {
            Some(session) => {
                let entity = session.clone();
                session.update(cx, |view, cx| draw(view, &entity, window, cx))
            }
            None => div().into_any_element(),
        }
    }
}

/// The panes of a session view, and what keeps them in step with it.
pub(super) struct Panes {
    bar: Entity<Pane>,
    transcript: Entity<Pane>,
    inspector: Entity<Pane>,
    _notify: Subscription,
}

impl Panes {
    pub(super) fn new(cx: &mut Context<SessionView>) -> Self {
        let session = cx.weak_entity();
        let mut pane = |draw: Draw| {
            let session = session.clone();
            cx.new(|_| Pane { session, draw })
        };
        let bar = pane(|view, _, window, cx| {
            let width = f32::from(window.viewport_size().width);
            view.bar(view.title(), width, cx).into_any_element()
        });
        let transcript = pane(|view, entity, _, _| {
            // a cached view's root lays out as a block: fill it, and let
            // the list fill the column.
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(view.transcript_list(entity))
                .into_any_element()
        });
        let inspector = pane(|view, entity, _, cx| {
            view.inspector(entity, cx)
                .unwrap_or_else(|| div().into_any_element())
        });
        let notify = cx.observe_self(|view, cx| {
            let panes = &view.panes;
            for pane in [&panes.bar, &panes.transcript, &panes.inspector] {
                pane.update(cx, |_, cx| cx.notify());
            }
        });
        Self {
            bar,
            transcript,
            inspector,
            _notify: notify,
        }
    }

    /// The bar, as high as it always is.
    pub(super) fn bar(&self) -> AnyElement {
        let mut style = fill(None);
        style.size.height = Some(px(crate::theme::BAR).into());
        style.flex_shrink = Some(0.);
        AnyView::from(self.bar.clone())
            .cached(style)
            .into_any_element()
    }

    /// The transcript, at the size the column gives it.
    pub(super) fn transcript(&self) -> AnyElement {
        div()
            .flex_1()
            .min_h_0()
            .child(AnyView::from(self.transcript.clone()).cached(fill(None)))
            .into_any_element()
    }

    /// The inspector, `width` wide, unless it is hidden.
    pub(super) fn inspector(&self, width: f32) -> Option<AnyElement> {
        (width > 0.).then(|| {
            let mut style = fill(Some(width));
            style.flex_shrink = Some(0.);
            AnyView::from(self.inspector.clone())
                .cached(style)
                .into_any_element()
        })
    }
}

/// The style of a cached pane: the full height, and `width` or the full
/// width.
fn fill(width: Option<f32>) -> StyleRefinement {
    let mut style = StyleRefinement::default();
    style.size.width = Some(width.map_or_else(|| relative(1.).into(), |w| px(w).into()));
    style.size.height = Some(relative(1.).into());
    style
}
