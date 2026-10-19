//! The bar atop the session: where it sits, what it does, and the
//! view's controls; and the session's state for the inspector.

use ev_client::LABEL_BLOCKED;
use gpui::{
    Context, Div, Entity, InteractiveElement, ParentElement, Stateful, Styled, div, prelude::*, px,
};

use super::{Connection, SessionView};
use crate::cards;
use crate::crumbs::{self, Trail};
use crate::icons::{self, Icon};
use crate::theme;
use crate::tools;

impl SessionView {
    /// The bar along the top: where the session sits, what it is doing,
    /// and the view's controls, in a window `width` wide.
    pub(super) fn bar(&self, title: String, width: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let running = self.transcript.state.can_stop();
        let room = width
            - crate::layout::Panes::sidebar_width(cx)
            - crate::layout::Panes::inspector_width(cx);
        let crumbs = self.crumbs(title, room, &cx.entity());
        let status = self.status();
        let all_folded = self.folds.open.is_empty() && self.transcript.turns().next().is_some();
        cards::drag_region("session-bar")
            .h(px(theme::BAR))
            .flex_none()
            .flex()
            .items_center()
            .px_6()
            .child(crumbs)
            .child(
                div()
                    .ml_4()
                    .flex_none()
                    .flex()
                    .items_center()
                    .text_xs()
                    .text_color(if running {
                        theme::accent()
                    } else {
                        theme::faint()
                    })
                    .child(div().size(px(6.)).rounded_full().bg(if running {
                        theme::accent()
                    } else {
                        theme::border()
                    }))
                    .child(div().ml_1p5().max_w(px(220.)).truncate().child(status))
                    .children(self.current_step().map(|step| {
                        div()
                            .ml_2()
                            .max_w(px(220.))
                            .truncate()
                            .text_color(theme::faint())
                            .child(step)
                    })),
            )
            .children(running.then(|| self.stop_button(cx)))
            .child(
                div().ml_4().flex_none().child(
                    bar_button("fold-all", false)
                        .on_click(cx.listener(|view, _, _, cx| view.toggle_all(cx)))
                        .child(if all_folded { "Unfold all" } else { "Fold all" }),
                ),
            )
            .child(
                div().ml_1().flex_none().child(
                    bar_button("changes-toggle", self.changing.open)
                        .on_click(
                            cx.listener(|view, _, window, cx| view.toggle_changes(window, cx)),
                        )
                        .child("Changes"),
                ),
            )
            .child(
                div().ml_1().flex_none().child(
                    bar_button("timeline-toggle", self.strip.open)
                        .on_click(cx.listener(|view, _, _, cx| view.toggle_timeline(cx)))
                        .child("Timeline"),
                ),
            )
            .child({
                let open = crate::layout::Panes::of(cx).inspector_open;
                div().ml_1().flex_none().child(
                    bar_button("inspector-toggle", open)
                        .py_1()
                        .on_click(|_, _, cx| {
                            crate::layout::Panes::toggle(cx);
                            crate::layout::Panes::save(cx);
                        })
                        .child(icons::icon(
                            Icon::PanelRight,
                            13.,
                            if open { theme::text() } else { theme::muted() },
                        )),
                )
            })
    }

    /// The crumbs from the project to `title`, with the middle ones
    /// folded when the path is long or the bar has no room for it.
    fn crumbs(&self, title: String, width: f32, view: &Entity<Self>) -> Div {
        let trail = &self.trail;
        let mut labels: Vec<&str> = trail
            .project
            .iter()
            .map(|(_, name)| name.as_str())
            .collect();
        labels.extend(trail.parents.iter().map(|p| p.label.as_str()));
        labels.push(&title);
        let open = self.crumbs_open.as_ref() == Some(&self.parent_ids());
        let narrow = !crumbs::fits(&labels, width - CHROME - self.controls_width());
        let folded = crumbs::hidden(trail.parents.len(), open, narrow);
        crumbs::render(trail, self.title_crumb(title, view), &folded, view)
    }

    /// Shows where the session sits, as the window's listing says.
    pub fn set_trail(&mut self, trail: Trail, cx: &mut Context<Self>) {
        if self.trail != trail {
            self.trail = trail;
            cx.notify();
        }
    }

    /// Shows the crumbs that the bar folded into "...".
    pub fn expand_crumbs(&mut self, cx: &mut Context<Self>) {
        self.crumbs_open = Some(self.parent_ids());
        cx.notify();
    }

    fn parent_ids(&self) -> Vec<String> {
        self.trail.parents.iter().map(|p| p.id.clone()).collect()
    }

    /// The session's state for the inspector: from its log and the live
    /// status, which are fresher than a listing.
    pub fn state_line(&self) -> crate::attention::Status {
        let state = &self.transcript.state;
        let last = self.transcript.turns().last();
        let status = if state.closed {
            "closed"
        } else if state.approval.is_some() {
            "approval"
        } else if state.question.is_some() {
            "question"
        } else if state.can_stop() {
            "running"
        } else {
            "idle"
        };
        // the approval's call in one line, as a listing's hint says it.
        let waiting = match (&state.approval, &state.question) {
            (Some(a), _) => last
                .and_then(|t| {
                    t.items.iter().find_map(|item| match item {
                        ev_protocol::Item::Tool(tool) if tool.call.id == a.call_id => {
                            Some(tools::hint(&tool.call))
                        }
                        _ => None,
                    })
                })
                .filter(|h| !h.is_empty())
                .unwrap_or_else(|| a.tool.clone()),
            (None, Some(q)) => q
                .questions
                .first()
                .map(|q| q.question.clone())
                .unwrap_or_default(),
            (None, None) => String::new(),
        };
        let facts = crate::attention::Facts {
            status,
            activity: if state.turn.is_none() && state.can_stop() {
                "background work"
            } else {
                &self.activity
            },
            started: last.filter(|t| t.end.is_none()).map(|t| t.start),
            ended: last
                .and_then(|t| t.end.as_ref())
                .map(|(time, end)| (*time, end.status.as_str(), end.error.as_str())),
            waiting: &waiting,
            blocked: self
                .label
                .as_ref()
                .filter(|l| l.state == LABEL_BLOCKED)
                .map(|l| l.next.as_str()),
        };
        crate::attention::status(&facts, chrono::Utc::now().fixed_offset())
    }

    /// The plan step in progress while a turn runs, for the bar.
    fn current_step(&self) -> Option<String> {
        let state = &self.transcript.state;
        let plan = state.plan.as_ref().filter(|_| state.turn.is_some())?;
        let step = plan.current()?;
        let number = plan.steps.iter().position(|s| std::ptr::eq(s, step))? + 1;
        Some(format!("{number}/{} {}", plan.steps.len(), step.text))
    }

    /// About how much of the bar its status and buttons take.
    fn controls_width(&self) -> f32 {
        let stop = if self.transcript.state.can_stop() {
            90.
        } else {
            0.
        };
        // the status and the step truncate at 220 pixels.
        #[allow(clippy::cast_precision_loss)]
        let truncated = |text: &str| (text.chars().count() as f32 * 6.5).min(220.);
        let status = truncated(&self.status());
        let plan = self.current_step().map_or(0., |s| truncated(&s) + 8.);
        status + plan + 230. + stop
    }

    /// Stops the running turn; it names the take-over when another client
    /// has control.
    fn stop_button(&self, cx: &mut Context<Self>) -> Div {
        let label = match (&self.steering.stopping, self.takes()) {
            (Some(_), _) => "Stopping",
            (None, Some(_)) => "Take control and stop",
            (None, None) => "Stop",
        };
        let button = bar_button("stop", false)
            .text_color(theme::danger())
            .child(label);
        let button = if self.steering.stopping.is_some() {
            button
        } else {
            button.on_click(cx.listener(|view, _, _, cx| view.interrupt(cx)))
        };
        div().ml_4().flex_none().child(button)
    }

    /// What the session is doing, or why the view lost it.
    fn status(&self) -> String {
        let s = &self.transcript.state;
        match &self.connection {
            Connection::Connecting => "connecting".into(),
            Connection::Live if s.turn.is_some() && !self.activity.is_empty() => {
                self.activity.clone()
            }
            Connection::Live if s.turn.is_some() => "running".into(),
            Connection::Live if s.closed => "closed".into(),
            Connection::Live if s.can_stop() => "background work".into(),
            Connection::Live => "idle".into(),
            Connection::Lost(why) => format!("reconnecting: {why}"),
            Connection::Ended(None) => "closed".into(),
            Connection::Ended(Some(why)) => format!("stopped: {why}"),
        }
    }
}

/// What the bar takes beside its crumbs and controls: its padding and
/// some room.
const CHROME: f32 = 20. + 48.;

/// A quiet button in the session's bar.
fn bar_button(id: &'static str, active: bool) -> Stateful<Div> {
    cards::clickable(id)
        .px_2()
        .py_0p5()
        .rounded_md()
        .text_xs()
        .text_color(if active {
            theme::text()
        } else {
            theme::muted()
        })
        .when(active, |b| b.bg(theme::selected()))
        .hover(|b| b.bg(theme::hover()).text_color(theme::text()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Key;
    use crate::session::rows::tool_view;
    use serde_json::json;

    fn with_background(mut check: impl FnMut(&mut SessionView, &mut Context<SessionView>)) {
        let mut cx = gpui::TestAppContext::single();
        cx.new(|cx| {
            let (_tx, rx) = async_channel::unbounded();
            let client = ev_client::Client::new(
                ev_client::Endpoint::Socket("/nonexistent/ev-view-test.sock".into()),
                "ev-view-test",
            );
            let mut view = SessionView::with_feed(
                "test".into(), "test".into(), client,
                crate::subagent::Clients::default(), rx, cx,
            );
            for (kind, payload) in [
                ("session", json!({"id":"parent","cwd":"/tmp"})),
                ("turn.start", json!({"id":"turn"})),
                ("message", json!({"role":"assistant","tool_calls":[{"id":"call","name":"subagent","arguments":{"task":"work"}}]})),
                ("delegation", json!({"action":"start","child":ev_protocol::child_id("parent", "call"),"call":"call","task":"work","permissions":"ask","status":"starting"})),
                ("message", json!({"role":"tool","tool_call_id":"call","text":"handle"})),
                ("turn.end", json!({"id":"turn","status":"done"})),
            ] {
                apply(&mut view, cx, kind, payload);
            }
            view.connection = Connection::Live;
            check(&mut view, cx);
            view
        });
    }

    fn apply(
        view: &mut SessionView,
        cx: &mut Context<SessionView>,
        kind: &str,
        payload: serde_json::Value,
    ) {
        let mut event = json!({"seq":view.transcript.state.last_seq + 1,"time":"2026-10-18T10:00:00Z","type":kind});
        event[kind.replace('.', "_")] = payload;
        view.apply(
            vec![crate::feed::Followed::Signal(ev_client::Signal::Event(
                Box::new(serde_json::from_value(event).unwrap()),
            ))],
            cx,
        );
    }

    #[test]
    fn background_children_are_explicit_on_both_status_surfaces() {
        with_background(|view, _| {
            assert!(view.transcript.state.turn.is_none());
            assert!(view.transcript.state.can_stop());
            assert_eq!(view.status(), "background work");
            let line = view.state_line();
            assert_eq!(line.word, "Running");
            assert_eq!(line.detail, "background work");
        });
    }

    #[test]
    fn lifecycle_rebuilds_only_spawn_cards() {
        with_background(|view, cx| {
            for (kind, payload) in [
                ("turn.start", json!({"id":"next"})),
                (
                    "message",
                    json!({"role":"assistant","tool_calls":[{"id":"ls","name":"shell","arguments":{"command":"ls"}}]}),
                ),
                (
                    "message",
                    json!({"role":"tool","tool_call_id":"ls","text":"exit 0"}),
                ),
            ] {
                apply(view, cx, kind, payload);
            }
            let card = |view: &SessionView, entry: usize| {
                let Some(ev_protocol::Entry::Turn(turn)) = view.transcript.entries.get(entry)
                else {
                    panic!("no turn at {entry}");
                };
                let Some(ev_protocol::Item::Tool(tool)) = turn.items.last() else {
                    panic!("no call in turn {entry}");
                };
                tool_view(
                    &view.tool_views,
                    Key::top(entry, turn.items.len() - 1),
                    tool,
                )
            };
            let turns = view.turn_entries();
            let (spawn, shell) = (card(view, turns[0]), card(view, turns[1]));
            apply(
                view,
                cx,
                "delegation",
                json!({"action":"update","child":ev_protocol::child_id("parent", "call"),"status":"running"}),
            );
            assert!(std::rc::Rc::ptr_eq(&shell, &card(view, turns[1])));
            assert_ne!(spawn.status, card(view, turns[0]).status);
        });
    }

    #[test]
    fn lifecycle_refreshes_completed_turn_summary() {
        with_background(|view, cx| {
            for (kind, payload) in [
                (
                    "delegation",
                    json!({"action":"update","child":ev_protocol::child_id("parent", "call"),"status":"running"}),
                ),
                ("delegation", json!({"action":"pause"})),
                (
                    "delegation",
                    json!({"action":"update","child":ev_protocol::child_id("parent", "call"),"status":"done","text":"result"}),
                ),
            ] {
                apply(view, cx, kind, payload);
                assert_eq!(
                    view.summary,
                    crate::summary::summarize(&view.transcript, chrono::Utc::now().fixed_offset())
                );
            }
        });
    }
}
