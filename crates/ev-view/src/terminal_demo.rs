//! Synthetic events rendered by the production session view; no commands execute.

use std::time::Duration;

use async_channel::Sender;
use ev_client::{Client, Endpoint, Signal};
use ev_protocol::{Event, TYPE_LIVE, TYPE_TURN_START};
use gpui::{
    Application, Bounds, Context, Entity, IntoElement, ParentElement, Render, Styled, Task,
    TitlebarOptions, Window, WindowBounds, WindowOptions, div, point, prelude::*, px, size,
};

use crate::{
    feed::Followed,
    session::{FindFeed, SessionView},
    theme,
};

pub(crate) mod activity;

const FIXTURE: &str = include_str!("../../ev-protocol/tests/fixtures/continuous-shell.jsonl");
const COMPACT_ROWS: &str = include_str!("terminal_demo/compact-rows.jsonl");

pub fn open(timeline: bool) {
    open_mode(timeline, false, false);
}

pub fn open_activity() {
    open_mode(false, true, false);
}

pub fn open_programs() {
    open_mode(false, false, true);
}

fn open_mode(timeline: bool, activity: bool, programs: bool) {
    Application::new()
        .with_assets(crate::icons::Assets)
        .run(move |cx| {
            crate::setup(cx);
            crate::layout::init(cx);
            if activity || programs {
                let mut panes = crate::layout::Panes::of(cx);
                panes.inspector_open = false;
                cx.set_global(panes);
            }
            crate::shortcuts::init(cx);
            cx.on_action(|_: &crate::Quit, cx| cx.quit());
            cx.set_menus(vec![gpui::Menu {
                name: "Synthetic session feed".into(),
                items: vec![gpui::MenuItem::action("Quit", crate::Quit)],
            }]);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                        None,
                        size(px(1120.), px(900.)),
                        cx,
                    ))),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Synthetic session feed — commands are not executed".into()),
                        appears_transparent: true,
                        traffic_light_position: Some(point(px(16.), px(16.))),
                    }),
                    window_min_size: Some(size(px(if programs { 360. } else { 580. }), px(620.))),
                    ..Default::default()
                },
                |window, cx| {
                    theme::set_appearance(window.appearance());
                    window
                        .observe_window_appearance(|window, _| {
                            theme::set_appearance(window.appearance());
                            window.refresh();
                        })
                        .detach();
                    cx.new(|cx| Host::new(timeline, activity, programs, cx))
                },
            )
            .expect("open synthetic session feed");
            cx.activate(true);
        });
}

struct Host {
    session: Entity<SessionView>,
    sender: Sender<Followed>,
    playback: Option<Task<()>>,
    timeline: bool,
    activity: bool,
    programs: bool,
}

impl Host {
    fn new(timeline: bool, activity: bool, programs: bool, cx: &mut Context<Self>) -> Self {
        let (sender, receiver) = async_channel::unbounded();
        let identity = ev_client::new_client_id();
        // /dev/null is not a directory: even normal composer/service requests
        // cannot reach a server, regardless of the user's configured endpoint.
        let client = Client::new(
            Endpoint::Socket(format!("/dev/null/ev-synthetic-{identity}.sock").into()),
            identity,
        );
        let session = cx.new(|cx| {
            SessionView::with_feed(
                "synthetic".into(),
                "synthetic-terminal".into(),
                client,
                std::rc::Rc::default(),
                receiver,
                cx,
            )
        });
        let mut host = Self {
            session,
            sender,
            playback: None,
            timeline,
            activity,
            programs,
        };
        if activity || programs {
            host.replay(cx);
        }
        host
    }

    fn section(&mut self, section: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.session.update(cx, |view, cx| match section {
            "Headers" => {
                for id in ["header-1", "header-2"] {
                    view.jump(activity::location(id), cx);
                }
                view.reveal(activity::location("header-0"), cx);
            }
            "Activity" => view.reveal(activity::location("command-0"), cx),
            "Results" => {
                view.jump(activity::location("identity"), cx);
                view.jump(activity::location("sessions"), cx);
                view.reveal(activity::location("identity"), cx);
            }
            "Agent" => {
                let call = activity::location("review");
                view.jump(call, cx);
                let mut batch = vec![Followed::Signal(Signal::Connected)];
                batch.extend(
                    activity::child()
                        .into_iter()
                        .map(|e| Followed::Signal(Signal::Event(Box::new(e)))),
                );
                batch.push(Followed::Ended(None));
                view.child_changed(call, batch, cx);
                view.reveal(call, cx);
            }
            "Image" => view.preview_study(activity::image(), window, cx),
            _ => {}
        });
    }

    fn replay(&mut self, cx: &mut Context<Self>) {
        // cancel the previous producer before queuing the reset.
        self.playback = None;
        let events = if self.activity {
            activity::events()
        } else if self.programs {
            include_str!("terminal_demo/programs.jsonl")
                .lines()
                .map(|line| serde_json::from_str(line).expect("valid synthetic program event"))
                .collect()
        } else {
            events(self.timeline)
        };
        let delay = if self.activity || self.programs {
            15
        } else {
            200
        };
        let sender = self.sender.clone();
        self.playback = Some(cx.spawn(async move |this, cx| {
            if sender.send(Followed::Signal(Signal::Reset)).await.is_err() {
                return;
            }
            if sender
                .send(Followed::Signal(Signal::Connected))
                .await
                .is_err()
            {
                return;
            }
            let mut live = false;
            for event in events {
                let first_turn = !live && event.kind == TYPE_TURN_START;
                if sender
                    .send(Followed::Signal(Signal::Event(Box::new(event))))
                    .await
                    .is_err()
                {
                    return;
                }
                // reveal the first turn before its messages arrive, so later
                // results exercise live updates to earlier terminal surfaces.
                if first_turn {
                    if sender.send(live_frame()).await.is_err() {
                        return;
                    }
                    live = true;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(delay))
                    .await;
            }
            let _ = sender.send(live_frame()).await;
            let _ = this.update(cx, |this, cx| {
                this.playback = None;
                cx.notify();
            });
        }));
        if self.timeline {
            self.session.update(cx, SessionView::show_timeline);
        }
        cx.notify();
    }
}

fn events(timeline: bool) -> Vec<Event> {
    let fixture = if timeline {
        include_str!("../../ev-protocol/tests/fixtures/timeline-study.jsonl")
    } else {
        FIXTURE
    };
    let extra = if timeline { "" } else { COMPACT_ROWS };
    fixture
        .lines()
        .chain(extra.lines())
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("valid synthetic session fixture"))
        .collect()
}

fn live_frame() -> Followed {
    let event = serde_json::from_value(serde_json::json!({
        "type": TYPE_LIVE,
        "time": "2026-10-20T12:00:00Z",
        "live": { "controller": "", "status": { "activity": "" } }
    }))
    .expect("valid synthetic live frame");
    Followed::Signal(Signal::Event(Box::new(event)))
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::ground())
            .font_family(theme::SANS)
            .text_color(theme::text())
            .on_action(cx.listener(|host, action: &FindFeed, window, cx| {
                host.session
                    .update(cx, |session, cx| session.find_feed(action, window, cx));
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap_3()
                    .pl(px(100.))
                    .pr_4()
                    .py_2()
                    .text_size(px(12.))
                    .text_color(theme::muted())
                    .child("Synthetic session feed — commands are not executed")
                    .when(self.activity, |bar| {
                        bar.children(["Headers", "Activity", "Results", "Agent", "Image"].map(
                            |section| {
                                div()
                                    .id(section)
                                    .cursor_pointer()
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .hover(|button| {
                                        button.bg(theme::hover()).text_color(theme::text())
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.section(section, window, cx);
                                    }))
                                    .child(section)
                            },
                        ))
                    })
                    .child(
                        div()
                            .id("synthetic-feed-replay")
                            .focusable()
                            .tab_index(0)
                            .cursor_pointer()
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                            .focus(|style| style.bg(theme::hover()).text_color(theme::text()))
                            .on_click(cx.listener(|this, _, _, cx| this.replay(cx)))
                            .child("Replay"),
                    ),
            )
            .child(div().flex_1().min_h_0().child(self.session.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn program_fixture_completes_an_admitted_turn() {
        let mut state = ev_protocol::State::default();
        for line in include_str!("terminal_demo/programs.jsonl").lines() {
            let event: Event = serde_json::from_str(line).unwrap();
            state.apply(&event).unwrap();
        }
        assert!(state.turn.is_none());
    }

    #[test]
    fn timeline_replay_does_not_append_the_terminal_only_study() {
        let timeline = events(true);
        assert_eq!(
            timeline.len(),
            include_str!("../../ev-protocol/tests/fixtures/timeline-study.jsonl")
                .lines()
                .count()
        );
        assert!(
            timeline
                .windows(2)
                .all(|pair| pair[0].seq < pair[1].seq && pair[0].time <= pair[1].time)
        );
        assert_eq!(
            events(false).len(),
            FIXTURE.lines().count() + COMPACT_ROWS.lines().count()
        );
    }

    #[test]
    fn synthetic_live_frame_decodes_and_never_changes_durable_replay() {
        let events = events(false);
        let expected = ev_protocol::Transcript::from_events(&events);
        let mut transcript = ev_protocol::Transcript::default();
        for event in events {
            transcript.push(&event);
            let Followed::Signal(Signal::Event(frame)) = live_frame() else {
                panic!("live event")
            };
            assert_eq!(frame.kind, TYPE_LIVE);
            transcript.push(&frame);
        }
        assert_eq!(transcript.entries, expected.entries);
        assert_eq!(transcript.shells, expected.shells);
    }
}
