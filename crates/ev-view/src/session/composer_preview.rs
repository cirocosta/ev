//! Offline native preview of the production composers (`perf` only).

use ev_gui::{
    App, AppContext as _, Bounds, Context, Entity, IntoElement, ParentElement, Render, Styled,
    Window, WindowBounds, WindowOptions, div, px, size,
};

use super::super::{SessionView, perf};
use crate::{composer::Mode, theme};

/// `EV_VIEW_THEME=light cargo run -p ev-view --features perf -- composer-preview`.
pub fn open(cx: &mut App) {
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1040.), px(860.)),
                cx,
            ))),
            ..Default::default()
        },
        |window, cx| {
            theme::set_appearance(window.appearance());
            let modes = [Mode::Compose, Mode::Search, Mode::Goal, Mode::Plan];
            let views = modes.map(|mode| {
                let view = perf::session_view(cx, &super::fixture::events(false));
                view.update(cx, |view, cx| {
                    view.transcript.state.session.settings.model = "example-model".into();
                    view.transcript.state.session.settings.effort = "high".into();
                    // retained labeling deliberately cannot bring back a next-message chip.
                    view.label = Some(ev_client::Label {
                        next: "This suggestion must not be displayed".into(),
                        ..Default::default()
                    });
                    match mode {
                        Mode::Compose | Mode::Search | Mode::Answer | Mode::Comment | Mode::Fork => {}
                        Mode::Goal => {
                            view.transcript.state.goal = Some(ev_protocol::Goal {
                                status: ev_protocol::GOAL_WORKING.into(),
                                objective: "Make the composer consistent".into(),
                                ..Default::default()
                            });
                            view.attaching.restore(&[ev_protocol::Attachment {
                                name: "layout.png".into(),
                                mime: "image/png".into(),
                                size: 122_000,
                                ..Default::default()
                            }]);
                            view.attaching.pending[0].size = 122_000;
                            view.prefill("Keep working until the checks pass.\nPreserve the existing shortcuts.", cx);
                        }
                        Mode::Plan => {
                            view.transcript.state.planning = Some(ev_protocol::PlanningState {
                                enabled: true,
                                path: ".agi.local/plan.md".into(),
                            });
                            view.prefill("Outline the approach before changing code.", cx);
                        }
                    }
                    if mode == Mode::Search {
                        view.start_feed_search(window, cx);
                    }
                });
                view
            });
            cx.new(|_| Preview { views })
        },
    )
    .expect("open composer preview");
    cx.activate(true);
}

struct Preview {
    views: [Entity<SessionView>; 4],
}

impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::ground())
            .text_color(theme::text())
            .font_family(theme::SANS)
            .px_6()
            .py_6()
            .gap_3()
            .child(div().text_lg().child("Composer modes"))
            .child(
                div()
                    .text_sm()
                    .text_color(theme::muted())
                    .child("Synthetic content · production composer rendering · no server"),
            )
            .children(
                ["Message", "Search", "Goal", "Plan"]
                    .into_iter()
                    .zip(&self.views)
                    .map(|(label, view)| {
                        let composer =
                            view.update(cx, |session, cx| session.composer(view, window, cx));
                        div()
                            .flex()
                            .flex_col()
                            .pt_3()
                            .child(
                                div()
                                    .px(px(theme::READING_INSET))
                                    .text_sm()
                                    .text_color(theme::muted())
                                    .child(label),
                            )
                            .child(composer)
                    }),
            )
    }
}
