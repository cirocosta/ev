//! The window: machines and sessions on the left, the selected session's
//! transcript in the middle, and its details on the right.

use ev_client::{Client, SessionInfo};
use gpui::{
    AnyElement, Context, Entity, IntoElement, ParentElement, Render, Styled, Subscription, Task,
    Window, div, prelude::*, px,
};

use crate::feed::{self, MachineSessions};
use crate::session::{OpenSession, SessionView, short};
use crate::theme;

pub struct Root {
    machines: Result<Vec<MachineSessions>, String>,
    selected: Option<(String, String)>,
    session: Option<Entity<SessionView>>,
    /// A session to open once a machine lists it: a machine name, or
    /// empty for any, and an id prefix.
    open: Option<(String, String)>,
    /// Why the last request to open a session failed.
    notice: Option<String>,
    session_events: Option<Subscription>,
    _machines: Task<()>,
}

impl Root {
    pub fn new(open: Option<String>, cx: &mut Context<Self>) -> Self {
        let rx = feed::machines();
        let task = cx.spawn(async move |this, cx| {
            while let Ok(update) = rx.recv().await {
                let applied = this.update(cx, |root, cx| {
                    root.machines = update;
                    root.open_requested(cx);
                    cx.notify();
                });
                if applied.is_err() {
                    return;
                }
            }
        });
        Self {
            machines: Ok(Vec::new()),
            selected: None,
            session: None,
            open: open.map(|prefix| (String::new(), prefix)),
            notice: None,
            session_events: None,
            _machines: task,
        }
    }

    fn open_requested(&mut self, cx: &mut Context<Self>) {
        let (Some((machine, prefix)), Ok(machines)) = (&self.open, &self.machines) else {
            return;
        };
        let found = machines
            .iter()
            .filter(|m| machine.is_empty() || m.server.machine == *machine)
            .find_map(|m| {
                let sessions = m.sessions.as_ref().ok()?;
                let s = sessions
                    .iter()
                    .find(|s| s.id.starts_with(prefix.as_str()))?;
                Some((
                    m.server.machine.clone(),
                    s.id.clone(),
                    m.server.client.clone(),
                ))
            });
        if let Some((machine, id, client)) = found {
            self.open = None;
            self.notice = None;
            self.select(machine, id, client, cx);
        }
    }

    /// Opens a session another view points at, such as a subagent's child.
    fn open_session(&mut self, request: &OpenSession, cx: &mut Context<Self>) {
        self.open = Some((request.machine.clone(), request.session.clone()));
        self.open_requested(cx);
        if self.open.is_some() {
            self.notice = Some(format!(
                "{} is not listed on {} yet",
                short(&request.session),
                request.machine
            ));
            cx.notify();
        }
    }

    fn select(&mut self, machine: String, id: String, client: Client, cx: &mut Context<Self>) {
        if self.selected.as_ref() == Some(&(machine.clone(), id.clone())) {
            return;
        }
        self.selected = Some((machine.clone(), id.clone()));
        let session = cx.new(|cx| SessionView::new(machine, id, client, cx));
        self.session_events = Some(
            cx.subscribe(&session, |root, _, request: &OpenSession, cx| {
                root.open_session(request, cx);
            }),
        );
        self.session = Some(session);
        cx.notify();
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut column = div()
            .id("sidebar")
            .w(px(280.))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .py_3()
            .overflow_y_scroll()
            .bg(theme::panel())
            .border_r_1()
            .border_color(theme::border())
            .child(
                div()
                    .px_4()
                    .pb_1()
                    .text_xs()
                    .text_color(theme::muted())
                    .child("MACHINES"),
            )
            .children(self.notice.clone().map(|notice| {
                div()
                    .px_4()
                    .pb_2()
                    .text_xs()
                    .text_color(theme::tool())
                    .child(notice)
            }));
        match &self.machines {
            Err(why) => {
                column = column.child(
                    div()
                        .px_4()
                        .text_sm()
                        .text_color(theme::danger())
                        .child(why.clone()),
                );
            }
            Ok(machines) if machines.is_empty() => {
                column = column.child(
                    div()
                        .px_4()
                        .text_sm()
                        .text_color(theme::muted())
                        .child("looking for ev servers"),
                );
            }
            Ok(machines) => {
                for m in machines {
                    column = column.child(self.machine(m, cx));
                }
            }
        }
        column.into_any_element()
    }

    fn machine(&self, m: &MachineSessions, cx: &mut Context<Self>) -> AnyElement {
        let cpus = m
            .server
            .host
            .as_ref()
            .map(|h| format!("{} CPU", h.cpus))
            .unwrap_or_default();
        let mut group = div().flex().flex_col().gap_1().pt_2().child(
            div()
                .px_4()
                .flex()
                .gap_2()
                .items_center()
                .child(div().size_2().rounded_full().bg(if m.sessions.is_ok() {
                    theme::accent()
                } else {
                    theme::muted()
                }))
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(m.server.machine.clone()),
                )
                .child(
                    div()
                        .ml_auto()
                        .text_xs()
                        .text_color(theme::muted())
                        .child(cpus),
                ),
        );
        let sessions = match &m.sessions {
            Ok(sessions) => sessions,
            Err(why) => {
                return group
                    .child(
                        div()
                            .px_8()
                            .text_xs()
                            .text_color(theme::danger())
                            .child(why.clone()),
                    )
                    .into_any_element();
            }
        };
        let (top, children) = nest(sessions);
        for (cwd, members) in by_project(&top) {
            group = group.child(
                div()
                    .px_8()
                    .pt_1()
                    .font_family(theme::MONO)
                    .text_xs()
                    .text_color(theme::muted())
                    .child(format!("{} · {}", project_name(&cwd), members.len())),
            );
            for s in members {
                group = group.child(self.session_row(m, s, 0, cx));
                for child in children
                    .iter()
                    .filter(|c| c.parent.as_ref().is_some_and(|p| p.session == s.id))
                {
                    group = group.child(self.session_row(m, child, 1, cx));
                }
            }
        }
        group.into_any_element()
    }

    fn session_row(
        &self,
        m: &MachineSessions,
        s: &SessionInfo,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let machine = m.server.machine.clone();
        let selected = self.selected.as_ref() == Some(&(machine.clone(), s.id.clone()));
        let client = m.server.client.clone();
        let id = s.id.clone();
        let title = if s.title.is_empty() {
            "(no input yet)".to_string()
        } else {
            s.title.clone()
        };
        // a nested child sits under its parent; one shown on its own says
        // what it is.
        let subagent = if s.parent.is_some() && depth == 0 {
            " · subagent"
        } else {
            ""
        };
        div()
            .id(gpui::ElementId::Name(format!("{machine}/{}", s.id).into()))
            .mx_2()
            .ml(if depth > 0 { px(40.) } else { px(24.) })
            .when(depth > 0, |row| {
                row.border_l_1().border_color(theme::border())
            })
            .px_2()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .when(selected, |row| row.bg(theme::selected()))
            .hover(|row| row.bg(theme::raised()))
            .on_click(cx.listener(move |root, _, _, cx| {
                root.select(machine.clone(), id.clone(), client.clone(), cx);
            }))
            .child(div().text_sm().truncate().child(title))
            .child(
                div()
                    .font_family(theme::MONO)
                    .text_xs()
                    .text_color(theme::muted())
                    .child(format!(
                        "{} · {} · {}{subagent}",
                        short(&s.id),
                        theme::local(s.updated, "%H:%M"),
                        s.status
                    )),
            )
            .into_any_element()
    }
}

/// Splits sessions into those shown at the top, and subagent sessions
/// whose parent is listed on the same machine, which show under it.
fn nest(sessions: &[SessionInfo]) -> (Vec<&SessionInfo>, Vec<&SessionInfo>) {
    sessions.iter().partition(|s| {
        let parent = s.parent.as_ref().map(|p| p.session.as_str());
        !parent.is_some_and(|parent| sessions.iter().any(|other| other.id == parent))
    })
}

/// Sessions grouped by directory, in the order the server lists them
/// (most recently updated first).
fn by_project<'a>(sessions: &[&'a SessionInfo]) -> Vec<(String, Vec<&'a SessionInfo>)> {
    let mut groups: Vec<(String, Vec<&SessionInfo>)> = Vec::new();
    for &s in sessions {
        match groups.iter_mut().find(|(cwd, _)| *cwd == s.cwd) {
            Some((_, members)) => members.push(s),
            None => groups.push((s.cwd.clone(), vec![s])),
        }
    }
    groups
}

fn project_name(cwd: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    match cwd.strip_prefix(&home) {
        Some(rest) if !home.is_empty() => format!("~{rest}"),
        _ => cwd.to_string(),
    }
}

impl Render for Root {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let main = match &self.session {
            Some(session) => div()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(session.clone())
                .into_any_element(),
            None => div()
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme::muted())
                .child("Select a session")
                .into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .bg(theme::ground())
            .text_color(theme::text())
            .font_family(theme::SANS)
            .text_base()
            .child(self.sidebar(cx))
            .child(main)
    }
}
