//! A visible, offline session feed for developer visual review (`perf` only).

#![cfg(feature = "perf")]

use ev_protocol::{Entry, Item};
use gpui::{
    App, AppContext as _, Bounds, Context, Entity, IntoElement, ParentElement, Render, Styled,
    Window, WindowBounds, WindowOptions, div, prelude::*, px, size,
};

use super::{Key, SessionView, perf};
use crate::theme;

#[path = "preview_fixture.rs"]
mod fixture;

#[path = "composer_preview.rs"]
mod composers;
pub use composers::open as open_composers;

#[path = "question_preview.rs"]
mod questions;
pub use questions::open as open_questions;

/// Opens a real native window, without connecting to a session server.
pub fn open(cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1120.), px(860.)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            show: true,
            focus: true,
            ..Default::default()
        },
        |_, cx| {
            let session = session(cx, true);
            cx.new(|_| Preview {
                session,
                busy: true,
                scroll_pending: true,
            })
        },
    )
    .expect("open synthetic session feed preview");
    cx.activate(true);
}

fn session(cx: &mut App, busy: bool) -> Entity<SessionView> {
    // no live marker: child links render, but cannot start child follows.
    let view = perf::session_view(cx, &fixture::events(busy));
    view.update(cx, |view, cx| {
        let mut expanded_memory = false;
        for (entry, value) in view.transcript.entries.iter().enumerate() {
            let Entry::Turn(turn) = value else { continue };
            for (item, value) in turn.items.iter().enumerate() {
                let Item::Tool(tool) = value else { continue };
                let key = Key::top(entry, item);
                if tool.call.name == "plan" {
                    view.folds.plans.insert(key);
                }
                if tool.call.name == "memory" && !expanded_memory && busy {
                    view.folds.runs.insert(key);
                    view.folds.calls.insert(key);
                    expanded_memory = true;
                }
            }
        }
        view.relayout(true);
        scroll_top(view, cx);
    });
    view
}

fn scroll_top(view: &mut SessionView, cx: &mut gpui::Context<SessionView>) {
    view.at_tail.set(false);
    view.list.scroll_to(gpui::ListOffset {
        item_ix: 0,
        offset_in_item: px(0.),
    });
    view.panes.redraw_transcript(cx);
}

struct Preview {
    session: Entity<SessionView>,
    busy: bool,
    scroll_pending: bool,
}

impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.scroll_pending {
            self.scroll_pending = false;
            let session = self.session.clone();
            window.on_next_frame(move |_, cx| {
                session.update(cx, scroll_top);
            });
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme::ground())
            .text_color(theme::text())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(theme::border())
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .child("Session feed · synthetic preview"),
                    )
                    .children([(false, "Sparse"), (true, "Busy")].into_iter().map(
                        |(busy, label)| {
                            div()
                                .id(label)
                                .px_3()
                                .py_1()
                                .text_sm()
                                .rounded_md()
                                .cursor_pointer()
                                .bg(if self.busy == busy {
                                    theme::selected()
                                } else {
                                    theme::panel()
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if this.busy != busy {
                                        this.session = session(cx, busy);
                                        this.busy = busy;
                                        this.scroll_pending = true;
                                        cx.notify();
                                    }
                                }))
                                .child(label)
                        },
                    )),
            )
            .child(div().flex_1().min_h_0().child(self.session.clone()))
    }
}
