//! A natural-height Markdown subtree, clipped without truncating its source.
use super::{hashed, link_button, setup_toggle_key};
use crate::session::{Key, SessionView};
use gpui::{
    AnyElement, App, Bounds, Element, ElementId, Entity, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, ParentElement, Pixels, Styled, Window, div, prelude::*, px,
};
use std::{cell::Cell, rc::Rc};

pub(crate) const CAP: f32 = 240.;
pub(crate) struct Disclosure {
    key: Key,
    full: bool,
    child: Option<AnyElement>,
    body: Option<AnyElement>,
    view: Entity<SessionView>,
    clip_bounds: Option<crate::selection::ClipBounds>,
}
impl Disclosure {
    pub(crate) fn clip_bounds(mut self, bounds: crate::selection::ClipBounds) -> Self {
        self.clip_bounds = Some(bounds);
        self
    }
}
pub(crate) fn less(key: Key, view: &Entity<SessionView>) -> AnyElement {
    let mouse = view.clone();
    let keyboard = view.clone();
    link_button(hashed("stream-less", key))
        .debug_selector(|| "stream-less".into())
        .focusable()
        .tab_index(0)
        .on_key_down(move |event, _, cx| {
            if setup_toggle_key(&event.keystroke.key) {
                cx.stop_propagation();
                keyboard.update(cx, |v, cx| v.toggle_full(key, cx));
            }
        })
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            mouse.update(cx, |v, cx| v.toggle_full(key, cx));
        })
        .child("View less")
        .into_any_element()
}
pub(crate) fn markdown(
    key: Key,
    full: bool,
    child: AnyElement,
    view: &Entity<SessionView>,
) -> Disclosure {
    Disclosure {
        key,
        full,
        child: Some(child),
        body: None,
        view: view.clone(),
        clip_bounds: None,
    }
}
impl IntoElement for Disclosure {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}
impl Element for Disclosure {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        Some(hashed("answer-disclosure", self.key))
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let (overflow, focus) = window.with_element_state(
            id.expect("disclosure has an id"),
            |state: Option<(Rc<Cell<bool>>, gpui::FocusHandle)>, _| {
                let state =
                    state.unwrap_or_else(|| (Rc::default(), cx.focus_handle().tab_stop(true)));
                (state.clone(), state)
            },
        );
        let probe = Probe {
            child: self.child.take().expect("layout requested once"),
            overflow: overflow.clone(),
            clip_bounds: self.clip_bounds.clone(),
            full: self.full,
            key: self.key,
            view: self.view.clone(),
        };
        let mut clip = div()
            .w_full()
            .flex_shrink_0()
            .debug_selector(|| "answer-clip".into())
            .child(probe);
        if !self.full {
            clip = clip.max_h(px(CAP)).overflow_hidden();
        }
        let mut body = div()
            .w_full()
            .flex()
            .flex_col()
            .debug_selector(|| "answer-body".into())
            .child(clip);
        if overflow.get() && self.view.read(cx).text_fold_locked(self.key) {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(crate::theme::muted())
                    .child("Finish the comment to collapse this reply"),
            );
        } else if overflow.get() {
            let key = self.key;
            let mouse = self.view.clone();
            let keyboard = self.view.clone();
            body = body.child(
                link_button(hashed("answer-more", key))
                    .debug_selector(|| "answer-more".into())
                    .track_focus(&focus)
                    .tab_index(0)
                    .on_key_down(move |event, _, cx| {
                        if setup_toggle_key(&event.keystroke.key) {
                            cx.stop_propagation();
                            keyboard.update(cx, |v, cx| v.toggle_full(key, cx));
                        }
                    })
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        mouse.update(cx, |v, cx| v.toggle_full(key, cx));
                    })
                    .child(if self.full { "View less" } else { "View more" }),
            );
        }
        self.body = Some(body.into_any_element());
        (self.body.as_mut().unwrap().request_layout(window, cx), ())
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
        self.body.as_mut().unwrap().prepaint(window, cx);
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.body.as_mut().unwrap().paint(window, cx);
    }
}
struct Probe {
    child: AnyElement,
    overflow: Rc<Cell<bool>>,
    clip_bounds: Option<crate::selection::ClipBounds>,
    full: bool,
    key: Key,
    view: Entity<SessionView>,
}
impl IntoElement for Probe {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}
impl Element for Probe {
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
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(shared) = &self.clip_bounds {
            let mut clip = bounds;
            clip.size.height = clip.size.height.min(px(CAP));
            shared.set((!self.full).then_some(clip));
        }
        let overflow = bounds.size.height > px(CAP);
        if self.overflow.replace(overflow) != overflow {
            let view = self.view.clone();
            let key = self.key;
            cx.defer(move |cx| {
                view.update(cx, |v, cx| v.text_disclosure_changed(key, cx));
            });
        }
        self.child.prepaint(window, cx);
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Render, TestAppContext};
    struct Preview {
        view: Entity<SessionView>,
        text: String,
        full: bool,
        width: f32,
    }
    impl Render for Preview {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let blocks = crate::markdown::parse(&self.text);
            div().w(px(self.width)).child(markdown(
                Key {
                    entry: 0,
                    item: 0,
                    call: None,
                },
                self.full,
                crate::markdown::render(&blocks, &crate::markdown::Diagrams::default()),
                &self.view,
            ))
        }
    }
    #[gpui::test]
    fn rendered_markdown_caps_real_geometry_and_keeps_the_footer(cx: &mut TestAppContext) {
        let view = cx.new(|cx| {
            let (_, rx) = async_channel::unbounded();
            SessionView::with_feed(
                "test".into(),
                "test".into(),
                crate::bench_client(),
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        });
        for width in [240., 640.] {
            for text in [
                "word ".repeat(800),
                "paragraph\n\n".repeat(40),
                format!("```rust\n{}\n```", "let x = 1;\n".repeat(40)),
                "- list item\n".repeat(40),
            ] {
                let (preview, cx) = cx.add_window_view(|_, _| Preview {
                    view: view.clone(),
                    text,
                    full: false,
                    width,
                });
                for _ in 0..3 {
                    preview.update(cx, |_, cx| cx.notify());
                    cx.update(|window, cx| window.draw(cx).clear());
                    cx.run_until_parked();
                }
                assert_eq!(cx.debug_bounds("answer-clip").unwrap().size.height, px(CAP));
                assert!(
                    cx.debug_bounds("answer-more").is_some(),
                    "overflow control must persist after learning"
                );
                preview.update(cx, |v, cx| {
                    v.full = true;
                    cx.notify();
                });
                cx.update(|window, cx| window.draw(cx).clear());
                assert!(cx.debug_bounds("answer-clip").unwrap().size.height > px(CAP));
                preview.update(cx, |v, cx| {
                    v.full = false;
                    v.text = "Short reply".into();
                    cx.notify();
                });
                for _ in 0..3 {
                    preview.update(cx, |_, cx| cx.notify());
                    cx.update(|window, cx| window.draw(cx).clear());
                    cx.run_until_parked();
                }
                assert!(cx.debug_bounds("answer-clip").unwrap().size.height < px(CAP));
                assert_eq!(
                    cx.debug_bounds("answer-body").unwrap().size.height,
                    cx.debug_bounds("answer-clip").unwrap().size.height,
                    "short replies have no disclosure footer"
                );
            }
        }
    }
}
