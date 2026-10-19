//! A machine row's hover card in the Cluster section: its state, load,
//! memory, sessions, and checkouts at a glance, from the listings the
//! sidebar already polls. It shows and hides as a session's card does.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use ev_client::SessionInfo;
use gpui::{
    AnyElement, Context, Corner, Div, FontWeight, SharedString, anchored, deferred, div,
    prelude::*, px, relative,
};

use super::listing::{Entry, project_name};
use super::{Key, Root};
use crate::attention;
use crate::cards::clickable;
use crate::feed::MachineSessions;
use crate::icons::{self, Icon};
use crate::machine::{gigabytes, uptime, used};
use crate::placement::load_per_cpu;
use crate::theme;

const CARD_WIDTH: f32 = 316.;
const META: f32 = 12.;
/// How many of a machine's projects the card names.
const PROJECTS: usize = 3;

/// The hover key of a machine's row: a session key without an id.
pub(super) fn key(machine: &str) -> Key {
    (machine.to_string(), String::new())
}

impl Root {
    /// The card of machine `m`, beside its row.
    pub(super) fn machine_card(&self, m: &MachineSessions, cx: &mut Context<Self>) -> AnyElement {
        let name = m.server.machine.as_str();
        let sessions = m.sessions.as_deref().unwrap_or_default();
        let mine: Vec<Entry> = sessions.iter().map(|s| (name, s)).collect();
        let card = div()
            .id("machine-card")
            .occlude()
            .w(px(CARD_WIDTH))
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .rounded(px(8.))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::border())
            .shadow_md()
            .text_size(px(13.))
            .text_color(theme::text())
            .on_hover(cx.listener(|root, on: &bool, _, cx| {
                root.card_hovered = *on;
                if !*on {
                    Self::hide_card_later(cx);
                }
            }))
            .child(heading(m))
            .children(health(m))
            .child(counts(sessions, self.needing(&mine)))
            .children(self.checkouts(name))
            .child(about(m))
            .child(self.machine_footer(name, cx));
        let anchored = anchored()
            .anchor(Corner::TopLeft)
            .snap_to_window_with_margin(px(8.))
            .child(card);
        div()
            .absolute()
            .top(px(-6.))
            .right(px(-18.))
            .child(deferred(anchored).with_priority(1))
            .into_any_element()
    }

    /// The projects with a checkout on the machine, newest first.
    fn checkouts(&self, machine: &str) -> Option<Div> {
        let keys = self.placements.checkouts.get(machine)?;
        let names: Vec<String> = keys
            .iter()
            .take(PROJECTS)
            .map(|(k, _)| project_name(k))
            .collect();
        let more = keys.len().saturating_sub(PROJECTS);
        let noun = if keys.len() == 1 {
            "project"
        } else {
            "projects"
        };
        let mut line = format!("{} {noun}: {}", keys.len(), names.join(", "));
        if more > 0 {
            let _ = write!(line, ", {more} more");
        }
        Some(meta(line))
    }

    fn machine_footer(&self, machine: &str, cx: &mut Context<Self>) -> Div {
        // a session here starts in the machine's newest project, or in the
        // server's own directory when none has a checkout here.
        let (project, cwd) = self
            .placements
            .checkouts
            .get(machine)
            .and_then(|keys| keys.first())
            .map_or((None, String::new()), |(key, cwd)| (Some(key), cwd.clone()));
        let label: SharedString = match project {
            Some(key) => format!("New session in {}", project_name(key)).into(),
            None => "New session".into(),
        };
        let (page, here) = (machine.to_string(), machine.to_string());
        div()
            .pt_2()
            .border_t_1()
            .border_color(theme::border())
            .flex()
            .items_center()
            .gap_1()
            .child(
                ghost(
                    format!("machine-card/open/{machine}"),
                    Icon::ArrowUpRight,
                    "Open".into(),
                )
                .on_click(cx.listener(move |root, _, _, cx| {
                    root.hide_card(cx);
                    root.show_machine(&page, cx);
                })),
            )
            .child(
                ghost(format!("machine-card/new/{machine}"), Icon::Plus, label).on_click(
                    cx.listener(move |root, e: &gpui::ClickEvent, window, cx| {
                        if !e.standard_click() {
                            return;
                        }
                        root.hide_card(cx);
                        root.new_session(here.clone(), cwd.clone(), window, cx);
                    }),
                ),
            )
    }
}

/// The name, and whether the machine answers.
fn heading(m: &MachineSessions) -> Div {
    let (dot, state) = match &m.sessions {
        Ok(_) if m.stale.is_some() => (theme::faint(), "offline"),
        Ok(_) => (theme::added(), "online"),
        Err(_) => (theme::danger(), "unreachable"),
    };
    let why = m
        .stale
        .clone()
        .or_else(|| m.sessions.as_ref().err().cloned());
    div()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .child(m.server.machine.clone()),
                )
                .child(div().flex_none().size(px(5.)).rounded_full().bg(dot))
                .child(
                    div()
                        .text_size(px(META))
                        .text_color(theme::faint())
                        .child(state),
                ),
        )
        .children(why.map(|why| meta(why).line_clamp(2)))
}

/// Load per CPU and memory in use, each with a thin bar.
fn health(m: &MachineSessions) -> Option<Div> {
    let host = m.server.host.as_ref()?;
    let mut rows = div().flex().flex_col().gap_1();
    if let Some(load) = load_per_cpu(host) {
        let cpus = if host.cpus == 1 { "CPU" } else { "CPUs" };
        rows = rows.child(bar(
            "load",
            format!(
                "{load:.2} per CPU, {:.1} of {} {cpus}",
                host.load1, host.cpus
            ),
            load,
        ));
    }
    if let Some(share) = used(host) {
        rows = rows.child(bar(
            "memory",
            format!(
                "{} of {} GB",
                gigabytes(host.mem_total - host.mem_available),
                gigabytes(host.mem_total)
            ),
            share,
        ));
    }
    Some(rows)
}

/// A label, a value, and a thin bar of its share under them.
#[allow(clippy::cast_possible_truncation)] // a share of a bar
fn bar(label: &'static str, value: String, share: f64) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(
            div()
                .flex()
                .text_size(px(META))
                .child(
                    div()
                        .w(px(56.))
                        .flex_none()
                        .text_color(theme::faint())
                        .child(label),
                )
                .child(div().min_w_0().truncate().child(value)),
        )
        .child(
            div().ml(px(56.)).h(px(2.)).bg(theme::hover()).child(
                div()
                    .h_full()
                    .w(relative(share.clamp(0., 1.) as f32))
                    .bg(if share >= 0.9 {
                        theme::accent()
                    } else {
                        theme::muted()
                    }),
            ),
        )
}

/// Its sessions by state, the waiting ones in the attention badge, and
/// its open shells.
fn counts(sessions: &[SessionInfo], waiting: usize) -> Div {
    let count = |status: &str| sessions.iter().filter(|s| s.status == status).count();
    let shells: usize = sessions
        .iter()
        .filter(|s| s.status != "closed")
        .map(|s| s.shells as usize)
        .sum();
    let mut row = div()
        .flex()
        .items_center()
        .gap_1p5()
        .text_size(px(META))
        .text_color(theme::muted());
    row = row.child(format!("{} running", count("running")));
    if waiting > 0 {
        row = row.child(attention::badge(waiting)).child("waiting on you");
    }
    row.child(format!("{} idle", count("idle"))).child(format!(
        "{shells} {}",
        if shells == 1 { "shell" } else { "shells" }
    ))
}

/// The system, when it last answered, and the server's build.
fn about(m: &MachineSessions) -> Div {
    let mut parts = Vec::new();
    if let Some(h) = &m.server.host {
        parts.push(format!("{}/{}", h.os, h.arch));
        if h.uptime > 0 {
            parts.push(format!("up {}", uptime(h.uptime)));
        }
    }
    if let Some(at) = m.heard {
        parts.push(format!("heard {}", heard(at, Instant::now())));
    }
    if !m.server.build.is_empty() {
        parts.push(format!("ev {}", m.server.build));
    }
    meta(parts.join(" \u{b7} "))
}

/// How long ago a machine answered: `now` within a listing's interval.
fn heard(at: Instant, now: Instant) -> String {
    let ago = now.saturating_duration_since(at);
    if ago < Duration::from_secs(6) {
        "now".into()
    } else if ago < Duration::from_secs(60) {
        format!("{}s ago", ago.as_secs())
    } else if ago < Duration::from_secs(3600) {
        format!("{}m ago", ago.as_secs() / 60)
    } else {
        format!("{}h ago", ago.as_secs() / 3600)
    }
}

fn meta(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(META))
        .text_color(theme::faint())
        .truncate()
        .child(text.into())
}

/// A quiet button with an icon, as the session card's footer has.
fn ghost(id: String, icon: Icon, label: SharedString) -> gpui::Stateful<Div> {
    clickable(gpui::ElementId::Name(id.into()))
        .h(px(24.))
        .px_1p5()
        .flex()
        .items_center()
        .gap_1()
        .rounded(px(6.))
        .text_size(px(META))
        .text_color(theme::muted())
        .hover(|b| b.bg(theme::hover()).text_color(theme::text()))
        .child(icons::icon(icon, 12., theme::muted()))
        .child(div().truncate().child(label))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heard_reads_as_a_short_age() {
        let now = Instant::now();
        let ago = |s| now.checked_sub(Duration::from_secs(s)).unwrap();
        assert_eq!(heard(ago(2), now), "now");
        assert_eq!(heard(ago(42), now), "42s ago");
        assert_eq!(heard(ago(300), now), "5m ago");
        assert_eq!(heard(ago(7300), now), "2h ago");
    }
}
