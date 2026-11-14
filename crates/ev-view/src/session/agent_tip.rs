//! Agent-link details are snapshots of existing feeds, never another follow.

use std::{cell::RefCell, rc::Rc, sync::Arc};

use ev_client::SessionInfo;
use ev_gui::{
    Context, FontWeight, IntoElement, ParentElement, Render, Styled, Window, div, prelude::*, px,
};
use ev_protocol::{Entry, Time};

use super::{Key, SessionView};
use crate::{attention, feed::MachineSessions, subagent::linked_machine, theme};

#[cfg(test)]
mod tests;

pub(crate) struct Listing {
    machine: String,
    sessions: Arc<Vec<SessionInfo>>,
    stale: bool,
}

// all retained views share the current generation, not historical full listings.
pub(crate) type Listings = Rc<RefCell<Vec<Listing>>>;

pub(crate) fn listings(machines: &[MachineSessions]) -> Vec<Listing> {
    machines
        .iter()
        .filter_map(|machine| {
            Some(Listing {
                machine: machine.server.machine.clone(),
                sessions: machine.sessions.as_ref().ok()?.clone(),
                stale: machine.stale.is_some(),
            })
        })
        .collect()
}

pub(crate) struct AgentTip {
    machine: String,
    session: String,
    task: String,
    created: Option<Time>,
    status: &'static str,
    tone: attention::Tone,
    stale: bool,
    model: String,
    provider: String,
    effort: String,
}

impl SessionView {
    pub(crate) fn set_agent_listings(&mut self, listings: Listings) {
        self.agent_listings = listings;
    }

    pub(crate) fn agent_tip(&self, key: Key, machine: &str, session: &str, task: &str) -> AgentTip {
        let now = chrono::Utc::now().fixed_offset();
        let owner_machine = self.machine_for(key);
        let delegations = &self.shown_transcript(key).state.delegations;
        let machine = linked_machine(machine, owner_machine);
        let listings = self.agent_listings.borrow();
        let listing = listings.iter().find(|m| m.machine == machine);
        let listed = listing.filter(|_| !session.is_empty()).and_then(|m| {
            m.sessions.iter().find(|s| s.id == session).or_else(|| {
                let mut matches = m.sessions.iter().filter(|s| s.id.starts_with(session));
                let first = matches.next()?;
                matches.next().is_none().then_some(first)
            })
        });
        let delegation = delegations
            .iter()
            .find(|d| linked_machine(&d.machine, owner_machine) == machine && d.child == session);
        let mut tip = AgentTip {
            machine: machine.into(),
            session: listed.map_or(session, |s| s.id.as_str()).into(),
            task: preview(task),
            created: listed.and_then(|s| s.created),
            status: "Unavailable",
            tone: attention::Tone::Idle,
            stale: listing.is_some_and(|m| m.stale),
            model: listed.map(|s| s.model.clone()).unwrap_or_default(),
            provider: listed.map(|s| s.provider.clone()).unwrap_or_default(),
            effort: listed.map(|s| s.effort.clone()).unwrap_or_default(),
        };
        if let Some(listed) = listed {
            let status = attention::status(&attention::Facts::of(listed), now);
            (tip.status, tip.tone) = (status.word, status.tone);
        } else if let Some(delegation) = delegation {
            (tip.status, tip.tone) = delegation_status(&delegation.status);
            tip.stale = false;
        }
        let child = self
            .children
            .values()
            .filter(|c| {
                !session.is_empty()
                    && c.machine == machine
                    && (c.session == session || c.transcript.state.session.id == tip.session)
            })
            .max_by_key(|c| (c.transcript.state.last_seq, c.connection_status().is_none()));
        if let Some(child) = child {
            let state = &child.transcript.state;
            if !state.session.id.is_empty() {
                tip.session.clone_from(&state.session.id);
                tip.created = state.session.created.or(tip.created);
                tip.model.clone_from(&state.session.settings.model);
                // an omitted provider selects the codex connection.
                tip.provider.clone_from(&state.session.settings.provider);
                if tip.provider.is_empty() {
                    tip.provider.push_str("codex");
                }
                tip.effort.clone_from(&state.session.settings.effort);
                let ended = child.transcript.entries.iter().rev().find_map(|e| match e {
                    Entry::Turn(turn) => turn
                        .end
                        .as_ref()
                        .map(|(time, end)| (*time, end.status.as_str(), end.error.as_str())),
                    _ => None,
                });
                let status = attention::status(
                    &attention::Facts {
                        status: if state.closed {
                            "closed"
                        } else if state.approval.is_some() {
                            "approval"
                        } else if state.question.is_some() {
                            "question"
                        } else if state.can_stop() {
                            "running"
                        } else {
                            "idle"
                        },
                        ended,
                        ..Default::default()
                    },
                    now,
                );
                (tip.status, tip.tone) = (status.word, status.tone);
                tip.stale = false;
            }
            if let Some((connection, stale)) = child.connection_status() {
                (tip.status, tip.tone) = (connection, attention::Tone::Idle);
                tip.stale = stale;
            }
        }
        if let Some(delegation) = delegation
            && delegation.terminal()
            && child.is_some_and(crate::subagent::Child::missing)
        {
            (tip.status, tip.tone) = delegation_status(&delegation.status);
            tip.stale = false;
        }
        tip
    }
}

fn delegation_status(status: &str) -> (&'static str, attention::Tone) {
    match status {
        ev_protocol::DELEGATION_STARTING => ("Starting", attention::Tone::Running),
        ev_protocol::DELEGATION_RUNNING => ("Running", attention::Tone::Running),
        ev_protocol::TURN_DONE => ("Done", attention::Tone::Idle),
        ev_protocol::TURN_FAILED => ("Failed", attention::Tone::Failed),
        ev_protocol::TURN_INTERRUPTED => ("Stopped", attention::Tone::Idle),
        ev_protocol::DELEGATION_UNREACHABLE => ("Unreachable", attention::Tone::Idle),
        _ => ("Unavailable", attention::Tone::Idle),
    }
}

fn preview(task: &str) -> String {
    let mut chars = task.chars();
    let text: String = chars
        .by_ref()
        .take(320)
        .map(|c| if crate::tools::invisible(c) { ' ' } else { c })
        .collect();
    let mut text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if chars.next().is_some() {
        text.push_str("...");
    }
    text
}

fn field(id: &'static str, label: &'static str, value: &str) -> ev_gui::Div {
    div()
        .debug_selector(move || id.into())
        .flex()
        .gap_3()
        .child(
            div()
                .w(px(100.))
                .flex_none()
                .text_color(theme::muted())
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(if value.is_empty() {
                    "Unavailable".into()
                } else {
                    preview(value)
                }),
        )
}

impl Render for AgentTip {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let now = chrono::Utc::now().fixed_offset();
        let compact = window.viewport_size().height < px(320.);
        let started = self
            .created
            .map(|time| {
                format!(
                    "{} ({})",
                    theme::local(time, "%b %-d, %H:%M"),
                    theme::ago(time, now)
                )
            })
            .unwrap_or_default();
        let status = if self.stale {
            format!("{} / last known", self.status)
        } else {
            self.status.into()
        };
        div()
            .id("activity-child-tooltip")
            .debug_selector(|| "activity-child-tooltip".into())
            .w((window.viewport_size().width - px(16.))
                .min(px(400.))
                .max(px(0.)))
            .max_h((window.viewport_size().height - px(16.)).max(px(0.)))
            .overflow_hidden()
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(theme::border())
            .bg(theme::raised())
            .text_xs()
            .text_color(theme::text())
            .flex()
            .flex_col()
            .gap_1()
            .when(!compact, ev_gui::Styled::gap_2)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(div().font_weight(FontWeight::MEDIUM).child("Agent"))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(if self.stale {
                                theme::muted()
                            } else {
                                attention::tone_colors(self.tone).1
                            })
                            .child(status),
                    ),
            )
            .when(!compact && !self.task.is_empty(), |tip| {
                tip.child(
                    div()
                        .debug_selector(|| "activity-child-tooltip-task".into())
                        .line_clamp(2)
                        .text_color(theme::muted())
                        .child(self.task.clone()),
                )
            })
            .child(field("activity-child-machine", "Machine", &self.machine))
            .child(field("activity-child-started", "Session started", &started))
            .child(
                div()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme::border())
                    .text_color(theme::muted())
                    .child("Model settings"),
            )
            .child(field("activity-child-model", "Model", &self.model))
            .child(field("activity-child-provider", "Provider", &self.provider))
            .child(field("activity-child-effort", "Effort", &self.effort))
            .child(
                div()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme::border())
                    .debug_selector(|| "activity-child-session-id".into())
                    .font_family(theme::MONO)
                    .truncate()
                    .text_color(theme::faint())
                    .child(self.session.clone()),
            )
    }
}
