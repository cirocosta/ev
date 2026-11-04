//! Shared document find controls; each document owns its matching and reveal policy.
use std::rc::Rc;

use crate::editor::{Editor, EditorEvent};
use crate::theme;
use ev_gui::{
    App, Context, Entity, EventEmitter, Focusable, ParentElement, Subscription, Window, div,
    prelude::*, px,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub query: String,
    pub visible: bool,
}

#[derive(Clone, Debug)]
pub enum Event {
    Query(String),
    Next,
    Previous,
    Commit,
    Document,
    Close,
}

pub type Action = Rc<dyn Fn(Event, &mut Window, &mut App)>;

pub struct Bar {
    pub input: Entity<Editor>,
    scope: &'static str,
    count: String,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Event> for Bar {}

impl Bar {
    pub fn new(scope: &'static str, query: &str, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            let mut input = Editor::new("Find", cx).single_line().find_input();
            input.set_text(query, cx);
            input
        });
        let subscriptions = vec![
            cx.observe(&input, |bar, _, cx| {
                cx.emit(Event::Query(bar.input.read(cx).text().into()));
            }),
            cx.subscribe(&input, |_, _, event, cx| match event {
                EditorEvent::Send => cx.emit(Event::Next),
                EditorEvent::Queue => cx.emit(Event::Previous),
                EditorEvent::Interrupt => cx.emit(Event::Document),
                _ => {}
            }),
        ];
        Self {
            input,
            scope,
            count: String::new(),
            _subscriptions: subscriptions,
        }
    }

    pub fn set_count(&mut self, count: String, cx: &mut Context<Self>) {
        if self.count != count {
            self.count = count;
            cx.notify();
        }
    }

    pub fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        if self.input.read(cx).text() != query {
            self.input.update(cx, |input, cx| input.set_text(query, cx));
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &App) {
        self.input.focus_handle(cx).focus(window);
    }

    pub fn is_focused(&self, window: &Window, cx: &App) -> bool {
        self.input.focus_handle(cx).contains_focused(window, cx)
    }
}

impl Render for Bar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let me = cx.weak_entity();
        row(
            self.input.clone(),
            self.scope,
            self.count.clone(),
            Rc::new(move |event, _, cx| {
                let _ = me.update(cx, |_, cx| {
                    cx.emit(if matches!(event, Event::Commit) {
                        Event::Next
                    } else {
                        event
                    });
                });
            }),
        )
    }
}

/// The Vim prompt uses the same controls while retaining its origin/cancel lifecycle.
pub fn row(
    input: Entity<Editor>,
    scope: &'static str,
    count: String,
    action: Action,
) -> ev_gui::Stateful<ev_gui::Div> {
    let keys = action.clone();
    let key_input = input.clone();
    let previous = action.clone();
    let next = action.clone();
    div()
        .id("document-find")
        .debug_selector(|| "document-find".into())
        .h(px(28.))
        .flex_shrink_0()
        .px_3()
        .flex()
        .items_center()
        .gap_2()
        .border_t_1()
        .border_color(theme::border())
        .bg(theme::ground())
        .font_family(theme::MONO)
        .text_size(px(11.))
        .text_color(theme::muted())
        .capture_key_down(move |event, window, cx| {
            if key_input.read(cx).is_composing()
                && matches!(event.keystroke.key.as_str(), "enter" | "escape")
            {
                // leave the native default to the input method, not editor actions.
                cx.stop_propagation();
                return;
            }
            let command = match event.keystroke.key.as_str() {
                "enter" => Some(if event.keystroke.modifiers.shift {
                    Event::Previous
                } else {
                    Event::Commit
                }),
                "escape" => Some(Event::Document),
                _ => None,
            };
            if let Some(command) = command {
                keys(command, window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
        })
        .child(scope)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(13.))
                .text_color(theme::text())
                .child(input),
        )
        .child(count)
        .child(
            div()
                .id("find-previous")
                .debug_selector(|| "find-previous".into())
                .cursor_pointer()
                .px_1()
                .child("Prev")
                .on_click(move |_, window, cx| previous(Event::Previous, window, cx)),
        )
        .child(
            div()
                .id("find-next")
                .debug_selector(|| "find-next".into())
                .cursor_pointer()
                .px_1()
                .child("Next")
                .on_click(move |_, window, cx| next(Event::Next, window, cx)),
        )
        .child(
            div()
                .id("find-close")
                .debug_selector(|| "find-close".into())
                .cursor_pointer()
                .px_1()
                .child("Close")
                .on_click(move |_, window, cx| action(Event::Close, window, cx)),
        )
}

pub const LAUNCHER_WIDTH: ev_gui::Pixels = px(52.);

pub fn launcher(action: impl Fn(&mut Window, &mut App) + 'static) -> ev_gui::Stateful<ev_gui::Div> {
    div()
        .id("open-document-find")
        .debug_selector(|| "open-document-find".into())
        .h(px(28.))
        .w(LAUNCHER_WIDTH)
        .px_3()
        .flex()
        .items_center()
        .flex_shrink_0()
        .font_family(theme::MONO)
        .text_size(px(11.))
        .text_color(theme::muted())
        .cursor_pointer()
        .child("Find")
        .on_click(move |_, window, cx| action(window, cx))
}
