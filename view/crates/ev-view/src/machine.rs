//! The page of one machine: how loaded it is, a few minutes of history,
//! and its sessions by project.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use ev_client::{Host, Server, SessionInfo};
use gpui::{
    AnyElement, Context, Div, EventEmitter, FontWeight, IntoElement, ParentElement, Render, Rgba,
    Styled, Task, Window, div, prelude::*, px, relative,
};

use crate::cards::{clickable, drag_region};
use crate::feed;
use crate::root::machine_projects;
use crate::session::{OpenSession, short};
use crate::theme;

/// How far back the sparklines reach.
const WINDOW: Duration = Duration::from_secs(300);

/// One answer of the machine.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Sample {
    at: Instant,
    load1: f64,
    cpus: u32,
    /// The share of memory in use, when the machine reports it.
    memory: Option<f64>,
}

/// The samples of the last few minutes, oldest first.
#[derive(Debug, Default)]
struct History(VecDeque<Sample>);

impl History {
    fn push(&mut self, sample: Sample) {
        self.0.push_back(sample);
        while self
            .0
            .front()
            .is_some_and(|s| sample.at.duration_since(s.at) > WINDOW)
        {
            self.0.pop_front();
        }
    }

    /// The load of each sample against its CPUs.
    fn load(&self) -> Vec<f64> {
        self.0
            .iter()
            .map(|s| s.load1 / f64::from(s.cpus.max(1)))
            .collect()
    }

    fn memory(&self) -> Vec<f64> {
        self.0.iter().filter_map(|s| s.memory).collect()
    }
}

pub struct MachineView {
    pub machine: String,
    host: Option<Host>,
    /// Why the last poll failed.
    error: Option<String>,
    history: History,
    sessions: Result<Vec<SessionInfo>, String>,
    _poll: Task<()>,
}

impl EventEmitter<OpenSession> for MachineView {}

impl MachineView {
    pub fn new(
        server: &Server,
        sessions: Result<Vec<SessionInfo>, String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let rx = feed::health(server.client.clone());
        let task = cx.spawn(async move |this, cx| {
            while let Ok(update) = rx.recv().await {
                if this.update(cx, |view, cx| view.apply(update, cx)).is_err() {
                    return;
                }
            }
        });
        Self {
            machine: server.machine.clone(),
            host: server.host.clone(),
            error: None,
            history: History::default(),
            sessions,
            _poll: task,
        }
    }

    fn apply(&mut self, update: Result<Host, String>, cx: &mut Context<Self>) {
        match update {
            Ok(host) => {
                self.history.push(Sample {
                    at: Instant::now(),
                    load1: host.load1,
                    cpus: host.cpus,
                    memory: used(&host),
                });
                self.host = Some(host);
                self.error = None;
            }
            Err(why) => self.error = Some(why),
        }
        cx.notify();
    }

    /// Takes the latest listing of the machine's sessions.
    pub fn set_sessions(&mut self, sessions: Result<Vec<SessionInfo>, String>) {
        self.sessions = sessions;
    }

    fn bar(&self) -> Div {
        let detail = self.host.as_ref().map(|h| {
            let mut parts = vec![format!("{}/{}", h.os, h.arch)];
            if h.uptime > 0 {
                parts.push(format!("up {}", uptime(h.uptime)));
            }
            parts.join(" · ")
        });
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child(self.machine.clone()),
            )
            .children(detail.map(|d| {
                div()
                    .ml_3()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme::faint())
                    .child(d)
            }))
            .children(self.error.clone().map(|why| {
                div()
                    .ml_auto()
                    .pl_4()
                    .max_w(px(360.))
                    .truncate()
                    .text_xs()
                    .text_color(theme::danger())
                    .child(why)
            }))
    }

    fn load_card(&self, host: &Host) -> Div {
        let share = host.load1 / f64::from(host.cpus.max(1));
        let cpus = if host.cpus == 1 { "CPU" } else { "CPUs" };
        card("Load")
            .child(figure(
                format!("{:.2}", host.load1),
                format!("of {} {cpus}", host.cpus),
            ))
            .child(gauge(share))
            .child(sparkline(&self.history.load()))
    }

    fn memory_card(&self, host: &Host) -> Div {
        let card = card("Memory");
        match used(host) {
            Some(share) => card
                .child(figure(
                    bytes(host.mem_total - host.mem_available),
                    format!("used of {}", bytes(host.mem_total)),
                ))
                .child(gauge(share))
                .child(sparkline(&self.history.memory())),
            None if host.mem_total > 0 => card.child(figure(
                bytes(host.mem_total),
                "total; use not reported".into(),
            )),
            None => card.child(figure("-".into(), "not reported".into())),
        }
    }

    fn counts(host: &Host) -> Div {
        let c = host.sessions;
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(chip(c.running, "running", theme::accent()))
            .child(chip(c.approval, "approval", theme::danger()))
            .child(chip(c.idle, "idle", theme::faint()))
            .child(chip(
                host.shells,
                if host.shells == 1 { "shell" } else { "shells" },
                theme::tool(),
            ))
    }

    fn sessions(&self, cx: &mut Context<Self>) -> Div {
        let list = div().flex().flex_col();
        let sessions = match &self.sessions {
            Ok(sessions) => sessions,
            Err(why) => {
                return list.child(
                    div()
                        .text_sm()
                        .text_color(theme::danger())
                        .child(why.clone()),
                );
            }
        };
        let header = div()
            .flex()
            .items_center()
            .text_xs()
            .text_color(theme::muted())
            .child(div().font_weight(FontWeight::MEDIUM).child("Sessions"))
            .child(
                div()
                    .ml_1p5()
                    .text_color(theme::faint())
                    .child(sessions.len().to_string()),
            );
        let mut list = list.child(header);
        if sessions.is_empty() {
            return list.child(
                div()
                    .pt_2()
                    .text_sm()
                    .text_color(theme::faint())
                    .child("No sessions on this machine"),
            );
        }
        let now = chrono::Utc::now().fixed_offset();
        for (name, members) in machine_projects(&self.machine, sessions) {
            list = list.child(
                div()
                    .pt_4()
                    .pb_1()
                    .px_2()
                    .text_xs()
                    .text_color(theme::faint())
                    .child(name),
            );
            for s in members {
                list = list.child(self.session_row(s, now, cx));
            }
        }
        list
    }

    fn session_row(
        &self,
        s: &SessionInfo,
        now: ev_protocol::Time,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let request = OpenSession {
            machine: self.machine.clone(),
            session: s.id.clone(),
        };
        let title = s.title.lines().next().unwrap_or_default().to_string();
        let status = if s.parent.is_some() {
            format!("subagent · {}", s.status)
        } else {
            s.status.clone()
        };
        clickable(gpui::ElementId::Name(
            format!("machine-session/{}", s.id).into(),
        ))
        .flex()
        .items_center()
        .gap_3()
        .px_2()
        .py_1p5()
        .rounded_md()
        .text_sm()
        .hover(|row| row.bg(theme::hover()))
        .on_click(cx.listener(move |_, _, _, cx| cx.emit(request.clone())))
        .child(
            div()
                .size(px(6.))
                .flex_none()
                .rounded_full()
                .bg(status_color(&s.status)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(title.is_empty(), |t| t.text_color(theme::faint()))
                .child(if title.is_empty() {
                    "No input yet".to_string()
                } else {
                    title
                }),
        )
        .child(
            div()
                .flex_none()
                .text_xs()
                .text_color(theme::faint())
                .child(format!(
                    "{status} · {} · {}",
                    short(&s.id),
                    theme::ago(s.updated, now)
                )),
        )
        .into_any_element()
    }
}

impl Render for MachineView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div()
            .w_full()
            .max_w(px(theme::MEASURE))
            .flex()
            .flex_col()
            .gap_6();
        match self.host.clone() {
            Some(host) => {
                body = body
                    .child(
                        div()
                            .flex()
                            .gap_4()
                            .child(self.load_card(&host))
                            .child(self.memory_card(&host)),
                    )
                    .child(Self::counts(&host));
            }
            None => {
                body = body.child(
                    div()
                        .text_sm()
                        .text_color(theme::faint())
                        .child("Asking the machine"),
                );
            }
        }
        body = body.child(self.sessions(cx));
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::ground())
            .child(
                drag_region("machine-bar")
                    .h(px(theme::BAR))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px_6()
                    .child(self.bar()),
            )
            .child(
                div()
                    .id("machine-page")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .border_t_1()
                    .border_color(theme::border())
                    .px_8()
                    .pt_6()
                    .pb_12()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(body),
            )
    }
}

/// The share of memory in use, when the machine reports what is
/// available.
#[allow(clippy::cast_precision_loss)] // a share needs no precision
fn used(host: &Host) -> Option<f64> {
    (host.mem_total > 0 && host.mem_available > 0 && host.mem_available <= host.mem_total)
        .then(|| (host.mem_total - host.mem_available) as f64 / host.mem_total as f64)
}

/// How busy a share of a resource reads: calm, busy, or saturated.
fn level(share: f64) -> Rgba {
    if share >= 1. {
        theme::danger()
    } else if share >= 0.7 {
        theme::accent()
    } else {
        theme::added()
    }
}

fn card(title: &'static str) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .rounded_lg()
        .border_1()
        .border_color(theme::border())
        .bg(theme::raised())
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::muted())
                .child(title),
        )
}

fn figure(value: String, detail: String) -> Div {
    div()
        .flex()
        .items_baseline()
        .gap_2()
        .child(div().text_xl().font_weight(FontWeight::MEDIUM).child(value))
        .child(div().text_xs().text_color(theme::faint()).child(detail))
}

#[allow(clippy::cast_possible_truncation)] // a share of a bar
fn gauge(share: f64) -> Div {
    div()
        .h(px(6.))
        .rounded_full()
        .overflow_hidden()
        .bg(theme::code_bg())
        .child(
            div()
                .h_full()
                .w(relative(share.clamp(0., 1.) as f32))
                .rounded_full()
                .bg(level(share)),
        )
}

/// The last few minutes as thin columns, newest on the right; a share of
/// 1 fills the strip, unless one went higher.
#[allow(clippy::cast_possible_truncation)] // a share of a strip
fn sparkline(shares: &[f64]) -> Div {
    let slots = usize::try_from(WINDOW.as_secs() / feed::HEALTH_EVERY.as_secs()).unwrap_or(1);
    let shown = &shares[shares.len().saturating_sub(slots)..];
    let top = shown.iter().copied().fold(1., f64::max);
    let mut strip = div().h(px(32.)).flex().items_end().gap(px(1.));
    for _ in shown.len()..slots {
        strip = strip.child(div().flex_1());
    }
    for &share in shown {
        strip = strip.child(
            div()
                .flex_1()
                .h(relative(((share / top) as f32).max(0.04)))
                .rounded_sm()
                .bg(level(share))
                .opacity(0.7),
        );
    }
    let span = if shown.is_empty() {
        "Waiting for the first sample".to_string()
    } else {
        "Last 5 minutes".to_string()
    };
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(strip)
        .child(div().text_xs().text_color(theme::faint()).child(span))
}

/// A count of something the machine runs, such as `2 running`.
fn chip(count: u32, name: &str, color: Rgba) -> Div {
    let dim = count == 0;
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .px_2p5()
        .py_1()
        .rounded_full()
        .border_1()
        .border_color(theme::border())
        .text_xs()
        .text_color(if dim { theme::faint() } else { theme::text() })
        .child(
            div()
                .size(px(6.))
                .rounded_full()
                .bg(if dim { theme::border() } else { color }),
        )
        .child(format!("{count} {name}"))
}

pub fn status_color(status: &str) -> Rgba {
    match status {
        "running" => theme::accent(),
        "approval" => theme::danger(),
        "closed" => theme::border(),
        _ => theme::faint(),
    }
}

/// Bytes in the fewest characters: `512 MB`, `7.9 GB`.
#[allow(clippy::cast_precision_loss)] // shown with one decimal
fn bytes(n: u64) -> String {
    const GB: f64 = (1u64 << 30) as f64;
    const MB: f64 = (1u64 << 20) as f64;
    let n = n as f64;
    if n >= GB {
        format!("{:.1} GB", n / GB)
    } else {
        format!("{:.0} MB", n / MB)
    }
}

/// An uptime in its two largest units: `37d 4h`, `5h 12m`, `8m`.
fn uptime(seconds: u64) -> String {
    let (d, h, m) = (
        seconds / 86_400,
        seconds % 86_400 / 3600,
        seconds % 3600 / 60,
    );
    match (d, h) {
        (0, 0) => format!("{m}m"),
        (0, _) => format!("{h}h {m}m"),
        _ => format!("{d}d {h}h"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(at: Instant, load1: f64) -> Sample {
        Sample {
            at,
            load1,
            cpus: 4,
            memory: Some(0.5),
        }
    }

    #[test]
    fn history_keeps_the_last_minutes() {
        let start = Instant::now();
        let mut history = History::default();
        for i in 0..200 {
            history.push(sample(start + Duration::from_secs(i * 3), 2.));
        }
        assert_eq!(history.0.len(), 101, "five minutes of samples, both ends");
        assert_eq!(history.load().last(), Some(&0.5));
        assert_eq!(history.memory().len(), 101);
    }

    #[test]
    fn memory_in_use() {
        let host = Host {
            mem_total: 8 << 30,
            mem_available: 2 << 30,
            ..Host::default()
        };
        assert_eq!(used(&host), Some(0.75));
        let unknown = Host {
            mem_total: 8 << 30,
            ..Host::default()
        };
        assert_eq!(used(&unknown), None);
    }

    #[test]
    fn short_sizes_and_times() {
        assert_eq!(bytes(512 << 20), "512 MB");
        assert_eq!(bytes(7_900_000_000), "7.4 GB");
        assert_eq!(uptime(480), "8m");
        assert_eq!(uptime(5 * 3600 + 720), "5h 12m");
        assert_eq!(uptime(37 * 86_400 + 4 * 3600 + 5), "37d 4h");
    }
}
