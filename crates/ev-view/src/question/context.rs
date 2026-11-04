//! Local disclosure state, shared by question forms and compact surfaces.

use std::time::Duration;

use ev_gui::{
    AnyElement, App, Context, Div, ElementId, Entity, FontWeight, MouseButton, Pixels, Point,
    Render, RenderOnce, Subscription, Task, Window, anchored, deferred, div, prelude::*, px,
};
use ev_protocol::Query;

use crate::theme;

/// A context trigger and an independently positioned, bounded panel.
/// Use a surface-specific identity, not just the protocol question ID.
pub fn context(id: String, queries: &[Query]) -> ContextTrigger {
    ContextTrigger {
        id,
        queries: queries.to_vec(),
        on_create: None,
        detached: false,
    }
}

type OnCreate = Box<dyn FnOnce(Entity<QuestionContext>, &mut App)>;

/// A lazy trigger so list and sidebar callers do not need a window.
#[derive(ev_gui::IntoElement)]
pub struct ContextTrigger {
    id: String,
    queries: Vec<Query>,
    on_create: Option<OnCreate>,
    detached: bool,
}

impl ContextTrigger {
    /// The sidebar card already defers drawing; its popup belongs at the root.
    pub fn detached(mut self) -> Self {
        self.detached = true;
        self
    }

    pub fn on_create(
        mut self,
        callback: impl FnOnce(Entity<QuestionContext>, &mut App) + 'static,
    ) -> Self {
        self.on_create = Some(Box::new(callback));
        self
    }
}

impl RenderOnce for ContextTrigger {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let entity = window.use_keyed_state(ElementId::Name(self.id.into()), cx, |_, _| {
            QuestionContext {
                queries: self.queries.clone(),
                detached: self.detached,
                anchor: Point::default(),
                state: Disclosure::Closed,
                trigger_hovered: false,
                panel_hovered: false,
                task: None,
                keys: None,
            }
        });
        entity.update(cx, |state, _| state.queries = self.queries);
        if let Some(callback) = self.on_create {
            callback(entity.clone(), cx);
        }
        entity
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Disclosure {
    Closed,
    Hovered,
    Pinned,
}

/// UI-only state; no draft or notification data is mutated here.
pub struct QuestionContext {
    queries: Vec<Query>,
    detached: bool,
    anchor: Point<Pixels>,
    state: Disclosure,
    trigger_hovered: bool,
    panel_hovered: bool,
    task: Option<Task<()>>,
    keys: Option<Subscription>,
}

impl QuestionContext {
    pub fn is_open(&self) -> bool {
        self.state != Disclosure::Closed
    }

    fn hover(&mut self, inside: bool, cx: &mut Context<Self>) {
        self.task = None;
        if self.state == Disclosure::Pinned || (!inside && self.panel_hovered) {
            return;
        }
        self.task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(if inside { 350 } else { 220 }))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.state = if inside {
                    Disclosure::Hovered
                } else {
                    Disclosure::Closed
                };
                cx.notify();
            });
        }));
    }

    pub(crate) fn toggle(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.state == Disclosure::Pinned {
            self.close(cx);
        } else {
            self.task = None;
            self.anchor = window.mouse_position() + ev_gui::point(px(12.), px(12.));
            self.state = Disclosure::Pinned;
            cx.notify();
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.task = None;
        self.state = Disclosure::Closed;
        cx.notify();
    }

    fn contents(&self) -> Div {
        let mut body = div().flex().flex_col().gap_3();
        for query in &self.queries {
            let mut section = div().flex().flex_col().gap_2().child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .child(query.question.clone()),
            );
            if !query.hint.trim().is_empty() {
                section = section.child(div().text_color(theme::muted()).child(query.hint.clone()));
            }
            for option in &query.options {
                if option.description.trim().is_empty() {
                    continue;
                }
                section = section.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .child(option.title.clone()),
                        )
                        .child(
                            div()
                                .text_color(theme::muted())
                                .child(option.description.clone()),
                        ),
                );
            }
            body = body.child(section);
        }
        body
    }
}

impl Render for QuestionContext {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.keys.is_none() {
            let entity = cx.weak_entity();
            let handle = window.window_handle();
            self.keys = Some(cx.intercept_keystrokes(move |event, window, cx| {
                if event.keystroke.key != "escape" || window.window_handle() != handle {
                    return;
                }
                let _ = entity.update(cx, |state, cx| {
                    if state.is_open() {
                        state.close(cx);
                        cx.stop_propagation();
                    }
                });
            }));
        }
        let mut trigger = div().id("question-context").relative().text_xs().child(
            div()
                .id("question-context-trigger")
                .debug_selector(|| "context-trigger".into())
                .cursor_pointer()
                .py_1()
                .text_color(theme::faint())
                .hover(|s| s.text_color(theme::text()))
                .on_hover(cx.listener(|this, inside, window, cx| {
                    if *inside && !this.is_open() {
                        this.anchor = window.mouse_position() + ev_gui::point(px(12.), px(12.));
                    }
                    this.trigger_hovered = *inside;
                    this.hover(*inside, cx);
                }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.toggle(window, cx);
                }))
                .child("Context"),
        );
        if self.is_open() && !self.detached {
            trigger = trigger.child(self.popup(window, cx));
        }
        trigger
    }
}

/// A sibling overlay for a Context trigger inside an already deferred surface.
#[derive(ev_gui::IntoElement)]
pub struct ContextPanel(pub Entity<QuestionContext>);

impl RenderOnce for ContextPanel {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        self.0.update(cx, |state, cx| state.popup(window, cx))
    }
}

impl QuestionContext {
    fn popup(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let viewport = window.viewport_size();
        let panel = div()
            .id("question-context-panel")
            .debug_selector(|| "context-panel".into())
            .occlude()
            .w((viewport.width - px(24.)).max(px(0.)).min(px(420.)))
            .min_h_0()
            .max_h((viewport.height - px(32.)).max(px(0.)).min(px(360.)))
            .overflow_y_scroll()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(theme::border())
            .bg(theme::raised())
            .shadow_md()
            .text_sm()
            .text_color(theme::text())
            .on_hover(cx.listener(|this, inside, _, cx| {
                this.panel_hovered = *inside;
                if *inside {
                    this.task = None;
                } else {
                    this.hover(false, cx);
                }
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if !this.trigger_hovered {
                    this.close(cx);
                }
            }))
            .child(self.contents());

        let mut anchor = anchored().snap_to_window_with_margin(px(12.));
        if self.detached {
            anchor = anchor.position(self.anchor);
        }
        deferred(anchor.child(panel))
            .with_priority(3)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_gui::{Modifiers, TestAppContext, VisualTestContext, size};

    #[ev_gui::test]
    fn question_context_is_bounded_and_does_not_move_its_trigger(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| QuestionContext {
            detached: false,
            anchor: Point::default(),
            queries: vec![Query {
                question: "Choose an approach".into(),
                hint: "Long explanatory context. ".repeat(160),
                ..Query::default()
            }],
            state: Disclosure::Closed,
            trigger_hovered: false,
            panel_hovered: false,
            task: None,
            keys: None,
        });
        cx.simulate_resize(size(px(400.), px(240.)));
        let draw = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear();
            });
        };
        draw(cx);
        let before = cx.debug_bounds("context-trigger").unwrap();
        let previous_focus = cx.update(|window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus);
            focus
        });
        cx.simulate_click(before.center(), Modifiers::default());
        draw(cx);
        view.read_with(cx, |state, _| assert!(state.state == Disclosure::Pinned));
        assert_eq!(before, cx.debug_bounds("context-trigger").unwrap());
        let panel = cx.debug_bounds("context-panel").unwrap();
        assert!(panel.size.width <= px(376.));
        assert!(panel.size.height <= px(208.));
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |state, _| assert!(state.state == Disclosure::Closed));
        cx.update(|window, _| {
            assert!(
                previous_focus.is_focused(window),
                "disclosure stole form/composer focus"
            );
        });
        view.update(cx, |state, cx| state.hover(true, cx));
        cx.run_until_parked();
        view.read_with(cx, |state, _| assert!(!state.is_open(), "hover is delayed"));
        cx.executor().advance_clock(Duration::from_millis(350));
        cx.run_until_parked();
        view.read_with(cx, |state, _| assert!(state.state == Disclosure::Hovered));
        view.update(cx, |state, cx| state.hover(false, cx));
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        view.read_with(cx, |state, _| {
            assert!(state.is_open(), "pointer transfer has a grace period");
        });
        view.update(cx, |state, _| state.task = None);
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();
        view.read_with(cx, |state, _| {
            assert!(state.is_open(), "entering the panel cancels dismissal");
        });
        draw(cx);
        cx.simulate_click(ev_gui::point(px(390.), px(230.)), Modifiers::default());
        view.read_with(cx, |state, _| {
            assert!(!state.is_open(), "outside click closes context");
        });
    }
}
