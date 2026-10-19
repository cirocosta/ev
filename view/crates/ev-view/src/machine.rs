//! The page of one machine: how loaded it is, the last minutes of it,
//! what its sessions did in the last hour, and its sessions by project.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use ev_client::{
    Activity, Counts, Host, MachineReport, Project, SESSION_APPROVAL, SESSION_IDLE,
    SESSION_QUESTION, SESSION_RUNNING, Server, SessionInfo,
};
use gpui::{
    AnyElement, AppContext as _, Context, Div, Entity, EventEmitter, FontWeight, IntoElement,
    ParentElement, Render, Styled, Subscription, Task, Window, div, prelude::*, px, relative,
};

use crate::activity;
use crate::cards::{clickable, drag_region};
use crate::crumbs::{self, Reveal};
use crate::feed::{self, Health};
use crate::memory::{MemoryPanel, OpenSource, Scope};
use crate::processes;
use crate::projects;
use crate::root::{machine_projects, project_name};
use crate::session::OpenSession;
use crate::theme;

/// How far back the sparklines reach.
const WINDOW: Duration = Duration::from_secs(120);
/// How many samples a sparkline shows: one per 2px of its width.
const SLOTS: usize = 40;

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
    pub(crate) commands: processes::Expanded,
    sessions: Result<Vec<SessionInfo>, String>,
    /// What the sessions did lately; `None` hides the section.
    activity: Option<Activity>,
    /// What runs on the machine; `Ok(None)` from a server without the
    /// report, `None` before the first answer.
    report: Option<Result<Option<MachineReport>, String>>,
    /// The machine's facts.
    memory: Entity<MemoryPanel>,
    _memory_events: Subscription,
    _poll: Task<()>,
}

impl EventEmitter<OpenSession> for MachineView {}
impl EventEmitter<Reveal> for MachineView {}

impl MachineView {
    pub fn new(
        server: &Server,
        sessions: Result<Vec<SessionInfo>, String>,
        activity: Option<Activity>,
        cx: &mut Context<Self>,
    ) -> Self {
        let task = feed::deliver(feed::health(server.client.clone()), cx, Self::apply);
        let memory = cx.new(|cx| MemoryPanel::new(server.client.clone(), Scope::Machine, cx));
        let memory_events = cx.subscribe(&memory, |_, _, open: &OpenSource, cx| {
            cx.emit(OpenSession {
                machine: open.machine.clone(),
                session: open.session.clone(),
            });
        });
        Self {
            memory,
            _memory_events: memory_events,
            machine: server.machine.clone(),
            host: server.host.clone(),
            error: None,
            history: History::default(),
            commands: processes::Expanded::default(),
            sessions,
            activity,
            report: None,
            _poll: task,
        }
    }

    /// Supplies listener ownership to render fixtures without polling a server.
    #[cfg(feature = "perf")]
    pub(crate) fn commands_fixture(cx: &mut Context<Self>) -> Self {
        let memory =
            cx.new(|_| MemoryPanel::detached(crate::bench::offline_client(), Scope::Machine));
        let memory_events = cx.subscribe(&memory, |_, _, _: &OpenSource, _| {});
        Self {
            machine: "fixture-machine".into(),
            host: None,
            error: None,
            history: History::default(),
            commands: processes::Expanded::default(),
            sessions: Ok(Vec::new()),
            activity: None,
            report: None,
            memory,
            _memory_events: memory_events,
            _poll: Task::ready(()),
        }
    }

    fn apply(&mut self, update: Health, cx: &mut Context<Self>) {
        if let Ok(Some(report)) = &update.report {
            self.commands
                .retain(report.sessions.as_deref().unwrap_or_default());
        }
        self.report = Some(update.report);
        match update.host {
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

    /// Takes the latest report of what the sessions did.
    pub fn set_activity(&mut self, activity: Option<Activity>) {
        self.activity = activity;
    }

    /// The bar's crumbs, `Cluster > name`, then what the machine runs.
    fn bar(&self, cx: &mut Context<Self>) -> Div {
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
            .text_sm()
            .child(
                crumbs::link("crumb-cluster", "Cluster".into())
                    .flex_none()
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Reveal::Cluster))),
            )
            .child(crumbs::separator())
            .child(
                div()
                    .flex_none()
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

    fn metrics(&self, host: &Host) -> Div {
        // the listing also counts sessions the server has not loaded.
        let tallied = self.sessions.as_deref().map_or(host.sessions, tally);
        let cpus = if host.cpus == 1 { "CPU" } else { "CPUs" };
        let load = row("load").child(metric(
            format!("{:.1} of {} {cpus}", host.load1, host.cpus),
            Some(host.load1 / f64::from(host.cpus.max(1))),
            &self.history.load(),
        ));
        let memory = row("memory").child(match used(host) {
            Some(share) => metric(
                format!(
                    "{} of {} GB",
                    gigabytes(host.mem_total - host.mem_available),
                    gigabytes(host.mem_total)
                ),
                Some(share),
                &self.history.memory(),
            ),
            None if host.mem_total > 0 => metric(
                format!("{} GB, use not reported", gigabytes(host.mem_total)),
                None,
                &[],
            ),
            None => metric("not reported".into(), None, &[]),
        });
        let sessions = row("sessions").child(
            div()
                .flex_1()
                .text_color(theme::faint())
                .child(counts(tallied, host.shells)),
        );
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(load)
            .child(memory)
            .child(sessions)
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
        if sessions.is_empty() {
            return list.child(
                div()
                    .text_sm()
                    .text_color(theme::faint())
                    .child("No sessions on this machine"),
            );
        }
        let now = chrono::Utc::now().fixed_offset();
        let mut list = list;
        for (name, members) in machine_projects(&self.machine, sessions) {
            list = list.child(
                div()
                    .mt_2()
                    .h(px(26.))
                    .px_2()
                    .flex()
                    .items_center()
                    .text_xs()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(theme::muted())
                            .child(name),
                    )
                    .child(
                        div()
                            .ml_1p5()
                            .text_color(theme::faint())
                            .child(members.len().to_string()),
                    ),
            );
            for s in members {
                list = list.child(self.session_row(s, now, cx));
            }
        }
        list
    }

    /// A session as the sidebar shows it: a status mark, the title, and
    /// how long ago it changed.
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
        // the page stays still: a static dot, by the sidebar's colors.
        let mark = crate::attention::dot(crate::attention::mark(&self.machine, s, None), None);
        clickable(gpui::ElementId::Name(
            format!("machine-session/{}", s.id).into(),
        ))
        .flex()
        .items_center()
        .px_2()
        .py_1p5()
        .rounded_md()
        .text_sm()
        .hover(|row| row.bg(theme::hover()))
        .on_click(cx.listener(move |_, _, _, cx| cx.emit(request.clone())))
        .child(mark)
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
                .ml_2()
                .flex_none()
                .text_xs()
                .text_color(theme::faint())
                .child(theme::ago(s.updated, now)),
        )
        .into_any_element()
    }
}

impl MachineView {
    /// Each project's name as the sidebar shows it: by the repository of a
    /// session there, else by its directory.
    fn names(&self, projects: &[Project]) -> Vec<String> {
        let sessions = self.sessions.as_deref().unwrap_or_default();
        projects
            .iter()
            .map(|p| {
                let repo = sessions
                    .iter()
                    .find(|s| s.cwd == p.dir && !s.repo.is_empty())
                    .map(|s| s.repo.as_str());
                project_name(repo.unwrap_or(&p.dir))
            })
            .collect()
    }

    /// The projects and processes sections; nothing from a server without
    /// the report.
    fn introspection(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let report = match &self.report {
            None | Some(Ok(None)) => return Vec::new(),
            Some(Err(why)) => {
                return vec![projects::note(why.clone()).text_color(theme::danger())];
            }
            Some(Ok(Some(report))) => report,
        };
        let now = chrono::Utc::now().fixed_offset();
        let found = report.projects.as_deref().unwrap_or_default();
        let shells = report.sessions.as_deref().unwrap_or_default();
        vec![
            projects::section(found, &self.names(found)),
            processes::section(&self.machine, shells, &self.commands, now, cx),
        ]
    }
}

impl Render for MachineView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _trace = crate::perf::span("machine");
        let mut body = div()
            .w_full()
            .max_w(px(theme::MEASURE))
            .flex()
            .flex_col()
            .gap_8();
        body = match self.host.clone() {
            Some(host) => body.child(self.metrics(&host)),
            None => body.child(
                div()
                    .text_sm()
                    .text_color(theme::faint())
                    .child("Asking the machine"),
            ),
        };
        if let Some(a) = &self.activity {
            body = body.child(activity::section(&self.machine, a, cx));
        }
        body = body.children(self.introspection(cx));
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(projects::heading("Memory", String::new()))
                .child(div().text_sm().child(self.memory.clone())),
        );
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
                    .child(self.bar(cx)),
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
                    .pt_8()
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
pub(crate) fn used(host: &Host) -> Option<f64> {
    (host.mem_total > 0 && host.mem_available > 0 && host.mem_available <= host.mem_total)
        .then(|| (host.mem_total - host.mem_available) as f64 / host.mem_total as f64)
}

/// A row of the page: a faint label, then its value.
fn row(label: &'static str) -> Div {
    div().flex().items_start().text_sm().child(
        div()
            .w(px(96.))
            .flex_none()
            .text_color(theme::faint())
            .child(label),
    )
}

/// A value, a thin bar of its share, and the last minutes at its right.
#[allow(clippy::cast_possible_truncation)] // a share of a bar
fn metric(value: String, share: Option<f64>, history: &[f64]) -> Div {
    let line = div()
        .flex()
        .items_center()
        .child(div().flex_1().min_w_0().truncate().child(value))
        .when(!history.is_empty(), |line| line.child(sparkline(history)));
    div()
        .flex_1()
        .min_w_0()
        .max_w(px(420.))
        .flex()
        .flex_col()
        .gap_1p5()
        .child(line)
        .children(share.map(|share| {
            div().h(px(2.)).bg(theme::hover()).child(
                div()
                    .h_full()
                    .w(relative(share.clamp(0., 1.) as f32))
                    .bg(if share >= HIGH {
                        theme::accent()
                    } else {
                        theme::muted()
                    }),
            )
        }))
}

/// The share past which a resource reads as busy.
const HIGH: f64 = 0.9;

/// The last samples as 1px columns, newest on the right; a share of 1
/// fills the strip, unless one went higher.
#[allow(clippy::cast_possible_truncation)] // a share of a strip
fn sparkline(shares: &[f64]) -> Div {
    let shown = &shares[shares.len().saturating_sub(SLOTS)..];
    let top = shown.iter().copied().fold(1., f64::max);
    let mut strip = div()
        .ml_4()
        .w(px(80.))
        .h(px(16.))
        .flex_none()
        .flex()
        .items_end()
        .justify_end()
        .gap(px(1.));
    for &share in shown {
        strip = strip.child(
            div()
                .w(px(1.))
                .h(relative(((share / top) as f32).max(0.06)))
                .bg(theme::faint()),
        );
    }
    strip
}

/// Sessions by status; closed ones do not count.
fn tally(sessions: &[SessionInfo]) -> Counts {
    let mut c = Counts::default();
    for s in sessions {
        match s.status.as_str() {
            SESSION_RUNNING => c.running += 1,
            SESSION_APPROVAL | SESSION_QUESTION => c.approval += 1,
            SESSION_IDLE => c.idle += 1,
            _ => {}
        }
    }
    c
}

/// Sessions by status and shells, zeros left out: `1 running, 2 idle`.
fn counts(c: Counts, shells: u32) -> String {
    let name = if shells == 1 { "shell" } else { "shells" };
    let parts: Vec<String> = [
        (c.running, "running"),
        (c.approval, "waiting"),
        (c.idle, "idle"),
        (shells, name),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, name)| format!("{n} {name}"))
    .collect();
    if parts.is_empty() {
        "none".into()
    } else {
        parts.join(", ")
    }
}

/// Bytes as gigabytes with one decimal: `3.5`.
#[allow(clippy::cast_precision_loss)] // shown with one decimal
pub(crate) fn gigabytes(n: u64) -> String {
    format!("{:.1}", n as f64 / (1u64 << 30) as f64)
}

/// An uptime in its two largest units: `37d 4h`, `5h 12m`, `8m`.
pub(crate) fn uptime(seconds: u64) -> String {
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
        assert_eq!(history.0.len(), 41, "two minutes of samples, both ends");
        assert_eq!(history.load().last(), Some(&0.5));
        assert_eq!(history.memory().len(), 41);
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
    fn counts_leave_out_zeros() {
        let mut c = Counts::default();
        assert_eq!(counts(c, 0), "none");
        c.running = 1;
        c.idle = 2;
        assert_eq!(counts(c, 0), "1 running, 2 idle");
        assert_eq!(counts(c, 1), "1 running, 2 idle, 1 shell");
    }

    #[test]
    fn short_sizes_and_times() {
        assert_eq!(gigabytes(512 << 20), "0.5");
        assert_eq!(gigabytes(7_900_000_000), "7.4");
        assert_eq!(uptime(480), "8m");
        assert_eq!(uptime(5 * 3600 + 720), "5h 12m");
        assert_eq!(uptime(37 * 86_400 + 4 * 3600 + 5), "37d 4h");
    }
}
