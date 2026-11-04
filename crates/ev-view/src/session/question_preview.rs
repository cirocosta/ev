//! Offline question-mode preview using the production session and composer.

use ev_gui::{
    App, AppContext as _, Bounds, Context, Entity, IntoElement, ParentElement, Render, Styled,
    Window, WindowBounds, WindowOptions, div, prelude::*, px, size,
};
use serde_json::json;

use super::super::{SessionView, perf};
use crate::theme;

pub fn open(cx: &mut App) {
    crate::shortcuts::init(cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1120.), px(850.)),
                cx,
            ))),
            ..Default::default()
        },
        |window, cx| {
            theme::set_appearance(window.appearance());
            let session = session(cx, 0);
            cx.new(|_| Preview {
                session,
                variant: 0,
            })
        },
    )
    .expect("open question composer preview");
    cx.activate(true);
}

fn session(cx: &mut App, variant: usize) -> Entity<SessionView> {
    let questions = if variant == 1 {
        json!([{"question":"Which session has the draft you want to recover?","options":[]}])
    } else {
        json!([
            {"question":"What should happen if the composer already has text?",
             "hint":"Saved text should never overwrite a message you are writing.",
             "options":[
                 {"title":"Keep both for review","description":"Preserve your current message and keep the saved draft available.","recommended":true},
                 {"title":"Leave saved text untouched","description":"Only restore drafts into empty composers."}]},
            {"question":"Which recovery details should we show?","multiple":true,
             "options":[{"title":"Session and machine"},{"title":"Text preview"},{"title":"Saved time"}]}
        ])
    };
    let log = [
        json!({"type":"session","session":{"id":"question-preview","cwd":"/synthetic/ev","settings":{"model":"example-model","effort":"medium"}}}),
        json!({"type":"input","input":{"id":"i1","text":"Automatically restore safe drafts. Keep it simple.","mode":"queue"}}),
        json!({"type":"turn.start","turn_start":{"id":"t1"}}),
        json!({"type":"message","message":{"role":"user","text":"Automatically restore safe drafts. Keep it simple.","input":"i1"}}),
        json!({"type":"message","message":{"role":"assistant","text":"I'll restore a saved draft into its matching empty composer. Nothing will be sent automatically, and existing text will stay untouched."}}),
        json!({"type":"question","question":{"id":"q1","call_id":"ask1","questions":questions}}),
    ];
    let events: Vec<_> = log
        .into_iter()
        .enumerate()
        .map(|(i, mut event)| {
            event["seq"] = json!(i + 1);
            event["time"] = json!("2026-10-20T12:00:00Z");
            serde_json::from_value(event).expect("valid question preview event")
        })
        .collect();
    let session = perf::session_view(cx, &events);
    session.update(cx, |view, cx| {
        view.prefill("Also cover the empty-draft case in the tests.", cx);
        view.answer_mode(true, cx);
        if variant == 1 {
            view.asking.editor.update(cx, |editor, cx| {
                editor.set_text("The ev session on my Mac from this morning.", cx);
            });
        } else {
            view.pick_option(0, cx);
            view.asking.editor.update(cx, |editor, cx| {
                editor.set_text("Never overwrite anything I've started writing.", cx);
            });
        }
        if variant == 2 {
            view.answer_mode(false, cx);
        }
    });
    session
}

struct Preview {
    session: Entity<SessionView>,
    variant: usize,
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::ground())
            .text_color(theme::text())
            .font_family(theme::SANS)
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
                            .child("Question composer · synthetic content · no server"),
                    )
                    .children(
                        ["Choices", "Free text", "Message"]
                            .into_iter()
                            .enumerate()
                            .map(|(variant, label)| {
                                div()
                                    .id(label)
                                    .px_3()
                                    .py_1()
                                    .text_sm()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .bg(if self.variant == variant {
                                        theme::selected()
                                    } else {
                                        theme::panel()
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.variant = variant;
                                        this.session = session(cx, variant);
                                        cx.notify();
                                    }))
                                    .child(label)
                            }),
                    ),
            )
            .child(div().flex_1().min_h_0().child(self.session.clone()))
    }
}
