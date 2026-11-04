//! The page of one machine: how loaded it is, the last minutes of it,
//! what its sessions did in the last hour, and its sessions by project.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use ev_client::{
    Activity, Counts, Host, MachineReport, Project, SESSION_APPROVAL, SESSION_IDLE,
    SESSION_QUESTION, SESSION_RUNNING, Server, SessionInfo,
};
use ev_gui::{
    AnyElement, AppContext as _, Context, Div, Entity, EventEmitter, FontWeight, IntoElement,
    ParentElement, Render, Styled, Subscription, Task, Window, div, prelude::*, px, relative,
};

use crate::activity;
use crate::cards::{clickable, window_bar};
use crate::crumbs::{self, Reveal};
use crate::feed::{self, Health};
use crate::memory::{MemoryPanel, OpenSource, Scope};
use crate::processes;
use crate::projects;
use crate::root::{machine_projects, project_name};
use crate::session::OpenSession;
use crate::theme;

mod provider_metrics;
use provider_metrics::ProviderMetrics;

/// How far back the sparklines reach.
const WINDOW: Duration = Duration::from_secs(120);
/// How many samples a sparkline shows: one per 2px of its width.
const SLOTS: usize = 40;
/// How many sessions one page of the list shows.
const SESSION_PAGE_SIZE: usize = 25;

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
    providers: Option<Vec<ev_client::provider_settings::ProviderInfo>>,
    providers_stale: bool,
    build: String,
    build_disconnected: bool,
    client: ev_client::Client,
    refresh: Option<feed::Refresh>,
    refreshing: bool,
    refresh_error: Option<String>,
    refresh_task: Option<Task<()>>,
    /// Why the last poll failed.
    error: Option<String>,
    history: History,
    pub(crate) commands: processes::Expanded,
    sessions: Result<std::sync::Arc<Vec<SessionInfo>>, String>,
    work_projects: Vec<ev_client::WorkProject>,
    session_page: usize,
    scroll: ev_gui::ScrollHandle,
    sessions_anchor: ev_gui::ScrollAnchor,
    /// What the sessions did lately; `None` hides the section.
    activity: Option<Activity>,
    /// What runs on the machine; `None` before the first answer.
    report: Option<Result<MachineReport, String>>,
    /// The machine's facts.
    memory: Entity<MemoryPanel>,
    _memory_events: Subscription,
    provider_metrics: Entity<ProviderMetrics>,
    poll: Task<()>,
}

impl EventEmitter<OpenSession> for MachineView {}
impl EventEmitter<Reveal> for MachineView {}

impl MachineView {
    pub fn new(
        server: &Server,
        sessions: Result<std::sync::Arc<Vec<SessionInfo>>, String>,
        refresh: Option<feed::Refresh>,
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
        let scroll = ev_gui::ScrollHandle::new();
        Self {
            sessions_anchor: ev_gui::ScrollAnchor::for_handle(scroll.clone()),
            scroll,
            memory,
            _memory_events: memory_events,
            client: server.client.clone(),
            refresh,
            refreshing: false,
            refresh_error: None,
            refresh_task: None,
            machine: server.machine.clone(),
            host: server.host.clone(),
            providers: None,
            providers_stale: false,
            build: server.build.clone(),
            build_disconnected: false,
            error: None,
            history: History::default(),
            commands: processes::Expanded::default(),
            sessions,
            work_projects: Vec::new(),
            session_page: 0,
            activity: None,
            report: None,
            provider_metrics: cx.new(|cx| ProviderMetrics::new(server.client.clone(), cx)),
            poll: task,
        }
    }

    /// Supplies listener ownership to render fixtures without polling a server.
    #[cfg(any(test, feature = "perf"))]
    pub(crate) fn commands_fixture(cx: &mut Context<Self>) -> Self {
        let memory = cx.new(|_| {
            MemoryPanel::detached(
                ev_client::Client::new(
                    ev_client::Endpoint::Socket("/nonexistent".into()),
                    "fixture",
                ),
                Scope::Machine,
            )
        });
        let memory_events = cx.subscribe(&memory, |_, _, _: &OpenSource, _| {});
        let scroll = ev_gui::ScrollHandle::new();
        Self {
            sessions_anchor: ev_gui::ScrollAnchor::for_handle(scroll.clone()),
            scroll,
            client: ev_client::Client::new(
                ev_client::Endpoint::Socket("/nonexistent".into()),
                "fixture",
            ),
            refresh: None,
            refreshing: false,
            refresh_error: None,
            refresh_task: None,
            machine: "fixture-machine".into(),
            host: None,
            providers: None,
            providers_stale: false,
            build: String::new(),
            build_disconnected: false,
            error: None,
            history: History::default(),
            commands: processes::Expanded::default(),
            sessions: Ok(std::sync::Arc::default()),
            work_projects: Vec::new(),
            session_page: 0,
            activity: None,
            report: None,
            memory,
            _memory_events: memory_events,
            provider_metrics: cx.new(|_| {
                ProviderMetrics::detached(ev_client::Client::new(
                    ev_client::Endpoint::Socket("/nonexistent".into()),
                    "fixture",
                ))
            }),
            poll: Task::ready(()),
        }
    }

    /// Synthetic configuration and host capacity for screenshot fixtures only.
    #[cfg(feature = "perf")]
    pub(crate) fn health_fixture(cx: &mut Context<Self>) -> Self {
        let mut view = Self::commands_fixture(cx);
        view.provider_metrics
            .update(cx, |metrics, _| metrics.synthetic());
        view.machine = "development".into();
        view.build = "synthetic fixture".into();
        view.host = Some(Host {
            os: "macos".into(),
            arch: "aarch64".into(),
            cpus: 8,
            load1: 1.7,
            mem_total: 24 << 30,
            mem_available: 14 << 30,
            disk: Some(ev_client::Disk {
                path: "/fixture/ev/data".into(),
                total: 512 << 30,
                available: 180 << 30,
            }),
            ..Host::default()
        });
        view.providers = Some(vec![
            ev_client::provider_settings::ProviderInfo {
                id: "primary".into(),
                name: "OpenAI".into(),
                adapter: "openai".into(),
                models: vec!["gpt-5.4".into()],
                auth_configured: true,
                auth_source: "key".into(),
                ..Default::default()
            },
            ev_client::provider_settings::ProviderInfo {
                id: "claude".into(),
                name: "Claude Code".into(),
                adapter: "claude".into(),
                auth_source: "cli".into(),
                ..Default::default()
            },
        ]);
        view
    }

    fn apply(&mut self, update: Health, cx: &mut Context<Self>) {
        if let Ok(report) = &update.report {
            self.commands
                .retain(report.sessions.as_deref().unwrap_or_default());
        }
        let report_error = update.report.as_ref().err().cloned();
        if update.report.is_ok() || self.report.is_none() {
            self.report = Some(update.report);
        }
        if update.activity.is_some() {
            self.activity = update.activity;
        }
        self.providers_stale = update.providers.is_err();
        if let Ok(providers) = update.providers {
            self.providers = Some(providers);
        }
        self.refreshing = false;
        self.build_disconnected = update.build.is_err();
        if let Ok(build) = update.build {
            self.build = build;
        }
        match update.host {
            Ok(host) => {
                self.history.push(Sample {
                    at: Instant::now(),
                    load1: host.load1,
                    cpus: host.cpus,
                    memory: used(&host),
                });
                self.host = Some(host);
                self.error = report_error;
            }
            Err(why) => self.error = Some(why),
        }
        cx.notify();
    }

    fn request_refresh(&mut self, cx: &mut Context<Self>) {
        if self.refreshing {
            return;
        }
        let Some(refresh) = &self.refresh else {
            return;
        };
        match refresh.request(self.machine.clone()) {
            Ok(reply) => self.wait_for_refresh(reply, cx),
            Err(why) => {
                self.refresh_error = Some(why);
                cx.notify();
            }
        }
    }

    fn wait_for_refresh(
        &mut self,
        reply: async_channel::Receiver<Result<Server, String>>,
        cx: &mut Context<Self>,
    ) {
        self.refreshing = true;
        self.refresh_error = None;
        // old health answers must not finish this new check.
        self.poll = Task::ready(());
        self.refresh_task = Some(cx.spawn(async move |this, cx| {
            let answer = reply.recv().await.unwrap_or_else(|_| {
                Err("machines feed closed; reopen the window and try again".into())
            });
            let _ = this.update(cx, |view, cx| view.finish_discovery(answer, cx));
        }));
        cx.notify();
    }

    fn finish_discovery(&mut self, answer: Result<Server, String>, cx: &mut Context<Self>) {
        match answer {
            Ok(server) => {
                self.build = server.build;
                self.build_disconnected = false;
                self.client = server.client;
                self.provider_metrics.update(cx, |metrics, cx| {
                    metrics.set_client(self.client.clone(), cx);
                });
                self.memory
                    .update(cx, |panel, cx| panel.set_client(self.client.clone(), cx));
            }
            Err(why) => {
                self.refreshing = false;
                self.refresh_error = Some(why);
                self.build_disconnected = true;
            }
        }
        self.poll = feed::deliver(feed::health(self.client.clone()), cx, Self::apply);
        cx.notify();
    }

    /// Takes the latest listing of the machine's sessions.
    pub fn set_sessions(&mut self, sessions: Result<std::sync::Arc<Vec<SessionInfo>>, String>) {
        if let Ok(sessions) = &sessions {
            self.session_page = self.session_page.min(last_session_page(sessions.len()));
        }
        self.sessions = sessions;
    }

    pub fn set_work_projects(&mut self, projects: Vec<ev_client::WorkProject>) {
        self.work_projects = projects;
    }

    fn build_label(&self) -> String {
        let build = if self.build.is_empty() {
            "unknown"
        } else {
            &self.build
        };
        let suffix = if self.build_disconnected && !self.build.is_empty() {
            " · last-known (disconnected)"
        } else if self.build_disconnected {
            " · disconnected"
        } else {
            ""
        };
        format!("Server build {build}{suffix}")
    }

    /// The bar's crumbs, `Cluster > name`, then what the machine runs.
    fn bar(&self, cx: &mut Context<Self>) -> Div {
        let host_detail = self.host.as_ref().map(|h| {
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
            .debug_selector(|| "page-title".into())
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
            .child(
                div()
                    .ml_3()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme::faint())
                    .child(match host_detail {
                        Some(host) => format!("{host} · {}", self.build_label()),
                        None => self.build_label(),
                    }),
            )
            .child(div().flex_1())
            .children(
                self.refresh_error
                    .as_ref()
                    .or(self.error.as_ref())
                    .cloned()
                    .map(|why| {
                        div()
                            .min_w_0()
                            .pl_4()
                            .max_w(px(360.))
                            .truncate()
                            .text_xs()
                            .text_color(theme::danger())
                            .child(why)
                    }),
            )
            .child(
                clickable("machine-refresh")
                    .flex_none()
                    .debug_selector(|| "machine-refresh".into())
                    .ml_3()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .text_xs()
                    .text_color(if self.refreshing {
                        theme::faint()
                    } else {
                        theme::muted()
                    })
                    .child(if self.refreshing {
                        "Refreshing…"
                    } else {
                        "Refresh"
                    })
                    .when(self.refresh.is_some() && !self.refreshing, |button| {
                        button
                            .hover(|b| b.bg(theme::hover()))
                            .on_click(cx.listener(|view, _, _, cx| view.request_refresh(cx)))
                    }),
            )
    }

    fn metrics(&self, host: &Host) -> Div {
        // the listing also counts sessions the server has not loaded.
        let tallied = self.sessions.as_deref().map_or(host.sessions, |s| tally(s));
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
        let disk = row("disk").child(match host.disk.as_ref() {
            Some(disk) => {
                let path = disk.path.clone();
                metric(disk_label(disk), disk_share(disk), &[])
                    .id("machine-disk")
                    .tooltip(move |_, cx| cx.new(|_| DiskTip(path.clone())).into())
                    .into_any_element()
            }
            None => metric("not reported".into(), None, &[]).into_any_element(),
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
            .child(disk)
            .child(sessions)
    }

    fn providers_section(&self) -> Div {
        let mut section = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(projects::heading(
                "Configured providers",
                if self.providers_stale {
                    "last-known · disconnected".into()
                } else {
                    String::new()
                },
            ))
            .child(
                div()
                    .text_xs()
                    .text_color(theme::faint())
                    .child("Configuration only · credentials and connectivity are not verified"),
            );
        let Some(providers) = self.providers.as_ref().filter(|p| !p.is_empty()) else {
            return section.child(projects::note(
                "No configured provider information reported",
            ));
        };
        for provider in providers {
            let name = if provider.name.is_empty() {
                &provider.id
            } else {
                &provider.name
            };
            section = section.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_sm()
                    .child(div().child(format!("{name} · {} · {}", provider.id, provider.adapter)))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::muted())
                            .child(provider_status(provider)),
                    )
                    .when(!provider.models.is_empty(), |row| {
                        row.child(
                            div()
                                .text_xs()
                                .text_color(theme::faint())
                                .child(format!("Models: {}", provider.models.join(", "))),
                        )
                    })
                    .when(!provider.problem.is_empty(), |row| {
                        row.child(
                            div()
                                .text_xs()
                                .text_color(theme::danger())
                                .child(provider.problem.clone()),
                        )
                    }),
            );
        }
        section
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
        let page = session_page(sessions, self.session_page);
        let mut list = list.children(self.session_pager(sessions.len(), "top", cx));
        for (name, members) in machine_projects(&self.machine, &page, &self.work_projects) {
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
        list.children(self.session_pager(sessions.len(), "bottom", cx))
    }

    /// The range shown and buttons to the pages around it; nothing when
    /// every session fits on one page.
    fn session_pager(
        &self,
        total: usize,
        position: &str,
        cx: &mut Context<Self>,
    ) -> Option<ev_gui::Stateful<Div>> {
        if total <= SESSION_PAGE_SIZE {
            return None;
        }
        let page = self.session_page.min(last_session_page(total));
        let start = page * SESSION_PAGE_SIZE;
        let mut row = div()
            .id(ev_gui::ElementId::Name(
                format!("machine-pager/{position}").into(),
            ))
            .flex()
            .items_center()
            .gap_3()
            .py_2()
            .text_xs()
            .when(position == "top", |row| {
                row.anchor_scroll(Some(self.sessions_anchor.clone()))
            });
        row = row.child(format!(
            "{}-{} of {} sessions",
            start + 1,
            (start + SESSION_PAGE_SIZE).min(total),
            total
        ));
        for (label, target) in [
            ("Previous", page.checked_sub(1)),
            (
                "Next",
                (page < last_session_page(total)).then_some(page + 1),
            ),
        ] {
            row = row.child(
                clickable(ev_gui::ElementId::Name(
                    format!("machine-sessions/{position}/{label}").into(),
                ))
                .px_2()
                .py_1()
                .rounded_md()
                .text_color(if target.is_some() {
                    theme::muted()
                } else {
                    theme::faint()
                })
                .when_some(target, |button, target| {
                    button.hover(|b| b.bg(theme::hover())).on_click(cx.listener(
                        move |view, _, window, cx| {
                            view.session_page = target;
                            view.sessions_anchor.scroll_to(window, cx);
                            cx.notify();
                        },
                    ))
                })
                .child(label),
            );
        }
        Some(row)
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
        let title = s.display_title().to_string();
        // the page stays still: a static dot, by the sidebar's colors.
        let mark = crate::attention::dot(crate::attention::mark(&self.machine, s, None), None);
        clickable(ev_gui::ElementId::Name(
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
        let sessions = self.sessions.as_deref().map_or(&[][..], Vec::as_slice);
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

    /// The projects and processes sections; nothing before the first
    /// report.
    fn introspection(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let report = match &self.report {
            None => return Vec::new(),
            Some(Err(why)) => {
                return vec![projects::note(why.clone()).text_color(theme::danger())];
            }
            Some(Ok(report)) => report,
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
        let _trace = crate::perf::span(c"machine");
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
        body = body.child(self.providers_section());
        body = body.child(self.provider_metrics.clone());
        if let Some(a) = &self.activity {
            body = body.child(activity::section(&self.machine, a, cx));
        }
        body = body.children(self.introspection(cx));
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap_4()
                .child(projects::heading("Memory", String::new()))
                .child(div().text_sm().child(self.memory.clone())),
        );
        body = body.child(self.sessions(cx));
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::ground())
            .child(window_bar("machine-bar", cx).child(self.bar(cx)))
            .child(
                div()
                    .id("machine-page")
                    .track_scroll(&self.scroll)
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

struct DiskTip(String);

impl Render for DiskTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(theme::ground())
            .text_xs()
            .child(format!("Server data filesystem · {}", self.0))
    }
}

#[allow(clippy::cast_precision_loss)] // a share needs no byte precision
fn disk_share(disk: &ev_client::Disk) -> Option<f64> {
    (disk.total > 0 && disk.available <= disk.total)
        .then(|| (disk.total - disk.available) as f64 / disk.total as f64)
}

fn disk_label(disk: &ev_client::Disk) -> String {
    if disk_share(disk).is_none() {
        return "capacity not reported".into();
    }
    format!(
        "{} of {} GiB · {} GiB available",
        gigabytes(disk.total - disk.available),
        gigabytes(disk.total),
        gigabytes(disk.available)
    )
}

fn provider_status(provider: &ev_client::provider_settings::ProviderInfo) -> String {
    if provider.adapter == "claude" || provider.auth_source == "cli" {
        return "External CLI authentication · state unknown".into();
    }
    let status = if provider.auth_configured {
        "Authentication configured"
    } else {
        "Authentication not configured"
    };
    if provider.auth_source.is_empty() {
        status.into()
    } else {
        format!("{status} · {}", provider.auth_source)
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

fn last_session_page(total: usize) -> usize {
    total.saturating_sub(1) / SESSION_PAGE_SIZE
}

/// One page of sessions, most recently updated first.
fn session_page(sessions: &[SessionInfo], page: usize) -> Vec<&SessionInfo> {
    let mut sorted: Vec<_> = sessions.iter().collect();
    sorted.sort_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.id.cmp(&b.id)));
    let start = page.min(last_session_page(sessions.len())) * SESSION_PAGE_SIZE;
    sorted.truncate(start + SESSION_PAGE_SIZE);
    sorted.split_off(start.min(sorted.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_capacity_handles_full_missing_and_invalid_samples() {
        let mut disk = ev_client::Disk {
            path: "/state".into(),
            total: 10 << 30,
            available: 4 << 30,
        };
        assert_eq!(disk_label(&disk), "6.0 of 10.0 GiB · 4.0 GiB available");
        assert_eq!(disk_share(&disk), Some(0.6));
        disk.available = 0;
        assert_eq!(disk_share(&disk), Some(1.));
        disk.available = disk.total + 1;
        assert_eq!(disk_share(&disk), None);
        assert_eq!(disk_label(&disk), "capacity not reported");
        disk.total = 0;
        disk.available = 0;
        assert_eq!(disk_share(&disk), None);
    }

    #[test]
    fn provider_auth_configuration_is_not_live_readiness() {
        let mut provider = ev_client::provider_settings::ProviderInfo::default();
        assert_eq!(provider_status(&provider), "Authentication not configured");
        provider.auth_configured = true;
        provider.auth_source = "key".into();
        assert_eq!(
            provider_status(&provider),
            "Authentication configured · key"
        );
        provider.adapter = "claude".into();
        assert_eq!(
            provider_status(&provider),
            "External CLI authentication · state unknown"
        );
        provider.adapter = "other".into();
        provider.auth_source = "cli".into();
        provider.auth_configured = false;
        assert_eq!(
            provider_status(&provider),
            "External CLI authentication · state unknown"
        );
    }

    #[ev_gui::test]
    fn providers_survive_failed_health_but_clear_on_empty_success(cx: &mut ev_gui::TestAppContext) {
        let view = cx.new(MachineView::commands_fixture);
        view.update(cx, |view, cx| {
            view.providers = Some(vec![ev_client::provider_settings::ProviderInfo::default()]);
            view.apply(
                Health {
                    providers: Err("offline".into()),
                    build: Err("offline".into()),
                    host: Err("offline".into()),
                    report: Ok(MachineReport::default()),
                    activity: None,
                },
                cx,
            );
            assert_eq!(view.providers.as_ref().unwrap().len(), 1);
            assert!(view.providers_stale);
            view.apply(
                Health {
                    providers: Ok(Vec::new()),
                    build: Ok(String::new()),
                    host: Ok(Host::default()),
                    report: Ok(MachineReport::default()),
                    activity: None,
                },
                cx,
            );
            assert_eq!(view.providers.as_ref().unwrap().as_slice(), []);
            assert!(!view.providers_stale);
        });
    }

    #[ev_gui::test]
    fn build_refreshes_without_host_and_failure_marks_last_known(cx: &mut ev_gui::TestAppContext) {
        let view = cx.new(MachineView::commands_fixture);
        view.update(cx, |view, cx| {
            assert_eq!(view.build_label(), "Server build unknown");
            view.apply(
                Health {
                    providers: Ok(Vec::new()),
                    build: Ok("v-new".into()),
                    host: Err("no host metadata".into()),
                    report: Ok(MachineReport::default()),
                    activity: None,
                },
                cx,
            );
            assert_eq!(view.build_label(), "Server build v-new");
            view.apply(
                Health {
                    providers: Ok(Vec::new()),
                    build: Err("offline".into()),
                    host: Err("offline".into()),
                    report: Err("offline".into()),
                    activity: None,
                },
                cx,
            );
            assert_eq!(
                view.build_label(),
                "Server build v-new · last-known (disconnected)"
            );
            view.apply(
                Health {
                    providers: Ok(Vec::new()),
                    build: Ok(String::new()),
                    host: Ok(Host::default()),
                    report: Ok(MachineReport::default()),
                    activity: None,
                },
                cx,
            );
            assert_eq!(view.build_label(), "Server build unknown");
        });
    }

    #[ev_gui::test]
    fn failed_health_preserves_last_machine_report(cx: &mut ev_gui::TestAppContext) {
        let view = cx.new(MachineView::commands_fixture);
        view.update(cx, |view, cx| {
            view.apply(
                Health {
                    providers: Ok(Vec::new()),
                    build: Ok(String::new()),
                    host: Ok(Host::default()),
                    report: Ok(serde_json::from_value(serde_json::json!({
                        "time": "2026-01-01T00:00:00Z", "sessions": [], "projects": []
                    }))
                    .unwrap()),
                    activity: None,
                },
                cx,
            );
            view.apply(
                Health {
                    providers: Ok(Vec::new()),
                    build: Ok(String::new()),
                    host: Err("offline".into()),
                    report: Err("offline".into()),
                    activity: None,
                },
                cx,
            );
            assert!(
                matches!(view.report, Some(Ok(_))),
                "last report stays visible while offline"
            );
            assert!(view.host.is_some());
            assert_eq!(view.error.as_deref(), Some("offline"));
        });
    }

    #[ev_gui::test]
    fn header_refresh_is_clickable_offline_and_retries_after_failure(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let (refresh, next_request) = feed::refresh_fixture();
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut view = MachineView::commands_fixture(cx);
            view.refresh = Some(refresh);
            view.error = Some(
                "offline: a long connection error that must not hide the refresh action".repeat(8),
            );
            view
        });
        cx.simulate_resize(ev_gui::size(px(640.), px(600.)));
        let draw = |cx: &mut ev_gui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear();
            });
        };
        draw(cx);
        let button = cx.debug_bounds("machine-refresh").unwrap();
        assert!(button.size.width > px(40.));
        assert!(button.right() <= px(640.));
        cx.simulate_click(button.center(), ev_gui::Modifiers::default());
        let (machine, reply) = next_request();
        assert_eq!(machine, "fixture-machine");
        view.update(cx, |view, cx| {
            assert!(view.refreshing);
            view.request_refresh(cx);
        });
        draw(cx);
        let button = cx.debug_bounds("machine-refresh").unwrap();
        cx.simulate_click(button.center(), ev_gui::Modifiers::default());
        reply
            .try_send(Err("tailnet down; try again".into()))
            .unwrap();
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(!view.refreshing);
            assert_eq!(
                view.refresh_error.as_deref(),
                Some("tailnet down; try again")
            );
        });
        draw(cx);
        let button = cx.debug_bounds("machine-refresh").unwrap();
        cx.simulate_click(button.center(), ev_gui::Modifiers::default());
        let (machine, reply) = next_request();
        assert_eq!(machine, "fixture-machine");
        view.read_with(cx, |view, _| assert!(view.refreshing));
        drop(reply);
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(!view.refreshing));
    }

    #[ev_gui::test]
    fn refreshing_cancels_old_health_and_keeps_page_position(cx: &mut ev_gui::TestAppContext) {
        let view = cx.new(MachineView::commands_fixture);
        let (old, health) = async_channel::bounded(1);
        let (_reply, answer) = async_channel::bounded(1);
        view.update(cx, |view, cx| {
            view.set_sessions(Ok(conversations(53).into()));
            view.session_page = 1;
            view.history.push(sample(Instant::now(), 2.));
            view.poll = feed::deliver(health, cx, MachineView::apply);
            view.wait_for_refresh(answer, cx);
            view.request_refresh(cx);
            assert!(view.refreshing);
            assert_eq!(view.session_page, 1);
            assert_eq!(view.history.0.len(), 1);
        });
        cx.run_until_parked();
        assert!(old.is_closed(), "old poll cannot end the new check");
        view.read_with(cx, |view, _| assert!(view.refreshing));
    }

    #[ev_gui::test]
    fn discovery_rebinds_client_and_health_finishes_the_check(cx: &mut ev_gui::TestAppContext) {
        let view = cx.new(MachineView::commands_fixture);
        let client = ev_client::Client::new(
            ev_client::Endpoint::Socket("/nonexistent/new-address".into()),
            "fixture",
        );
        view.update(cx, |view, cx| {
            view.refreshing = true;
            view.finish_discovery(
                Ok(Server {
                    machine: view.machine.clone(),
                    client: client.clone(),
                    local: false,
                    host: None,
                    build: "discovered-build".into(),
                }),
                cx,
            );
            assert_eq!(view.client.endpoint(), client.endpoint());
            assert_eq!(view.build_label(), "Server build discovered-build");
            assert!(view.refreshing, "discovery alone is not a health check");
            view.poll = Task::ready(());
            view.apply(
                Health {
                    providers: Ok(Vec::new()),
                    build: Ok(String::new()),
                    host: Ok(Host::default()),
                    report: Err("could not refresh processes; try again".into()),
                    activity: None,
                },
                cx,
            );
            assert!(!view.refreshing);
            assert_eq!(
                view.error.as_deref(),
                Some("could not refresh processes; try again")
            );
        });
    }

    #[ev_gui::test]
    fn discovery_error_is_visible_and_a_closed_feed_allows_retry(cx: &mut ev_gui::TestAppContext) {
        let view = cx.new(MachineView::commands_fixture);
        let (reply, answer) = async_channel::bounded(1);
        view.update(cx, |view, cx| view.wait_for_refresh(answer, cx));
        reply
            .try_send(Err("tailnet check failed; try again".into()))
            .unwrap();
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(!view.refreshing);
            assert_eq!(
                view.refresh_error.as_deref(),
                Some("tailnet check failed; try again")
            );
        });
        let (reply, answer) = async_channel::bounded(1);
        view.update(cx, |view, cx| {
            view.wait_for_refresh(answer, cx);
            assert!(view.refresh_error.is_none());
        });
        drop(reply);
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(!view.refreshing);
            assert!(
                view.refresh_error
                    .as_deref()
                    .unwrap()
                    .contains("reopen the window")
            );
        });
    }

    #[ev_gui::test]
    fn leaving_and_reopening_machine_does_not_receive_old_completion(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let old = cx.new(MachineView::commands_fixture);
        let (reply, answer) = async_channel::bounded(1);
        old.update(cx, |view, cx| view.wait_for_refresh(answer, cx));
        drop(old);
        let new = cx.new(MachineView::commands_fixture);
        cx.run_until_parked();
        assert!(reply.is_closed());
        new.read_with(cx, |view, _| {
            assert!(!view.refreshing);
            assert!(view.refresh_error.is_none());
        });
    }

    fn conversations(count: usize) -> Vec<SessionInfo> {
        (0..count)
            .map(|i| {
                serde_json::from_value(serde_json::json!({
                    "id": format!("{i:03}"), "cwd": format!("/project/{}", i % 3),
                    "status": "idle", "updated": "2026-01-01T00:00:00Z"
                }))
                .unwrap()
            })
            .collect()
    }

    #[test]
    fn conversation_pages_are_bounded_and_disjoint() {
        let mut sessions = conversations(53);
        sessions.reverse();
        let first = session_page(&sessions, 0);
        let second = session_page(&sessions, 1);
        let last = session_page(&sessions, 2);
        assert_eq!(first.len(), 25);
        assert_eq!(second.len(), 25);
        assert_eq!(last.len(), 3);
        assert_eq!(first[0].id, "000");
        assert_eq!(second[0].id, "025");
        assert_eq!(last[0].id, "050");
        assert_eq!(session_page(&sessions, usize::MAX)[0].id, last[0].id);
        assert_eq!(session_page(&[], 0).len(), 0);
    }

    #[test]
    fn machine_session_groups_resolve_organizational_names() {
        let projects: Vec<_> = ["Research", "Planning"]
            .into_iter()
            .enumerate()
            .map(|(i, name)| ev_client::WorkProject {
                archived: false,
                id: format!("{i:032x}"),
                name: name.into(),
                description: None,
            })
            .collect();
        let mut sessions = conversations(2);
        for (session, project) in sessions.iter_mut().zip(&projects) {
            session.project_id = Some(project.id.clone());
            session.general = true;
        }
        let page = session_page(&sessions, 0);
        let groups = machine_projects("local", &page, &projects);
        assert_eq!(groups.len(), 2);
        assert!(groups.iter().any(|(name, _)| name == "Research"));
        assert!(groups.iter().any(|(name, _)| name == "Planning"));
    }

    #[test]
    fn conversation_page_ignores_repository_and_directory_metadata() {
        let mut sessions = conversations(26);
        for session in &mut sessions {
            session.cwd = "/checkout".into();
        }
        // another page's remote once named this page's project.
        sessions[25].repo = "github.com/owner/repository".into();
        let page = session_page(&sessions, 0);
        let groups = machine_projects("local", &page, &[]);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].0, "Unassigned");
        assert_eq!(groups[0].1.len(), 25);
    }

    #[test]
    fn conversation_pages_select_recent_sessions_across_projects() {
        let mut sessions = conversations(26);
        for (i, session) in sessions.iter_mut().enumerate() {
            session.project_id = Some(format!("{:032x}", i % 3));
        }
        sessions[25].updated += chrono::Duration::seconds(1);
        let page = session_page(&sessions, 0);
        assert_eq!(page[0].id, "025");
        assert_eq!(page.len(), 25);
        assert!(!page.iter().any(|s| s.id == "024"));
        let groups = machine_projects("local", &page, &[]);
        assert_eq!(groups.len(), 3);
        assert_eq!(
            groups
                .iter()
                .map(|(_, members)| members.len())
                .sum::<usize>(),
            25
        );
    }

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
