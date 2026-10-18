//! The window: machines and sessions on the left, the selected session's
//! transcript in the middle, and its details on the right.

use ev_client::{Client, SessionInfo};
use gpui::{
    AnyElement, Context, Div, Entity, FocusHandle, IntoElement, ParentElement, Render, Styled,
    Subscription, Task, Window, div, prelude::*, px,
};

use std::collections::HashSet;

use crate::cards::{chevron, clickable, drag_region};
use crate::feed::{self, MachineSessions};
use crate::session::{OpenSession, SessionView, short};
use crate::theme;

pub struct Root {
    pub focus: FocusHandle,
    machines: Result<Vec<MachineSessions>, String>,
    selected: Option<(String, String)>,
    session: Option<Entity<SessionView>>,
    /// A session to open once a machine lists it: a machine name, or
    /// empty for any, and an id prefix.
    open: Option<(String, String)>,
    /// Why the last request to open a session failed.
    notice: Option<String>,
    session_events: Option<Subscription>,
    /// Machines the reader folded, by name.
    folded_machines: HashSet<String>,
    /// Project groups the reader opened, by machine and directory; they
    /// start folded.
    opened: HashSet<(String, String)>,
    /// Sessions whose subagents show under them, by machine and id.
    unfolded: HashSet<(String, String)>,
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
            focus: cx.focus_handle(),
            machines: Ok(Vec::new()),
            selected: None,
            session: None,
            open: open.map(|prefix| (String::new(), prefix)),
            notice: None,
            session_events: None,
            folded_machines: HashSet::new(),
            opened: HashSet::new(),
            unfolded: HashSet::new(),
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
        self.reveal(&machine, &id);
        // a newer choice replaces a request still waiting for its session.
        self.open = None;
        self.notice = None;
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
        let bar = drag_region("sidebar-bar")
            .h(px(theme::BAR))
            .flex_none()
            .flex()
            .items_center()
            .justify_end()
            .px_3();
        let mut list = div()
            .id("sidebar")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .px_2()
            .pb_4()
            .overflow_y_scroll()
            .children(self.notice.clone().map(|notice| {
                div()
                    .px_2()
                    .pb_2()
                    .text_xs()
                    .text_color(theme::accent())
                    .child(notice)
            }));
        match &self.machines {
            Err(why) => {
                list = list.child(
                    div()
                        .px_2()
                        .text_sm()
                        .text_color(theme::danger())
                        .child(why.clone()),
                );
            }
            Ok(machines) if machines.is_empty() => {
                list = list.child(
                    div()
                        .px_2()
                        .text_sm()
                        .text_color(theme::faint())
                        .child("Looking for ev servers"),
                );
            }
            Ok(machines) => {
                let now = chrono::Utc::now().fixed_offset();
                for m in machines {
                    list = list.child(self.machine(m, now, cx));
                }
            }
        }
        div()
            .w(px(272.))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(theme::panel())
            .border_r_1()
            .border_color(theme::border())
            .child(bar)
            .child(list)
            .into_any_element()
    }

    /// Opens the machine, project, and parent that hold a session, so the
    /// sidebar shows it.
    fn reveal(&mut self, machine: &str, id: &str) {
        let Ok(machines) = &self.machines else {
            return;
        };
        let Some(sessions) = machines
            .iter()
            .find(|m| m.server.machine == machine)
            .and_then(|m| m.sessions.as_ref().ok())
        else {
            return;
        };
        let Some(mut s) = sessions.iter().find(|s| s.id == id) else {
            return;
        };
        // a nested subagent shows under its parent, in the parent's project.
        if let Some(parent) = s
            .parent
            .as_ref()
            .and_then(|p| sessions.iter().find(|o| o.id == p.session))
        {
            self.unfolded
                .insert((machine.to_string(), parent.id.clone()));
            s = parent;
        }
        self.folded_machines.remove(machine);
        self.opened
            .insert((machine.to_string(), project_key(&s.cwd)));
    }

    fn machine(
        &self,
        m: &MachineSessions,
        now: ev_protocol::Time,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cpus = m
            .server
            .host
            .as_ref()
            .map(|h| format!("{} CPU", h.cpus))
            .unwrap_or_default();
        let name = m.server.machine.clone();
        let open = !self.folded_machines.contains(&name);
        let mut group = div().flex().flex_col().pt_2().child(
            clickable(gpui::ElementId::Name(format!("machine/{name}").into()))
                .h(px(28.))
                .px_2()
                .flex()
                .items_center()
                .rounded_md()
                .text_xs()
                .hover(|h| h.bg(theme::hover()))
                .on_click(cx.listener(move |root, _, _, cx| {
                    if !root.folded_machines.remove(&name) {
                        root.folded_machines.insert(name.clone());
                    }
                    cx.notify();
                }))
                .child(chevron(open))
                .child(
                    div()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme::muted())
                        .child(m.server.machine.clone()),
                )
                .child(
                    div()
                        .ml_2()
                        .size(px(6.))
                        .rounded_full()
                        .bg(if m.sessions.is_ok() {
                            theme::added()
                        } else {
                            theme::faint()
                        }),
                )
                .child(div().ml_auto().text_color(theme::faint()).child(cpus)),
        );
        if !open {
            return group.into_any_element();
        }
        let sessions = match &m.sessions {
            Ok(sessions) => sessions,
            Err(why) => {
                return group
                    .child(
                        div()
                            .px_2()
                            .text_xs()
                            .text_color(theme::danger())
                            .child(why.clone()),
                    )
                    .into_any_element();
            }
        };
        let machine = m.server.machine.clone();
        let (top, children) = nest(sessions);
        for (cwd, members) in by_project(&top) {
            let key = (machine.clone(), cwd.clone());
            let open = self.opened.contains(&key);
            group = group.child(self.project_header(key, members.len(), cx));
            if !open {
                continue;
            }
            for s in members {
                let mine: Vec<_> = children
                    .iter()
                    .filter(|c| c.parent.as_ref().is_some_and(|p| p.session == s.id))
                    .collect();
                let key = (machine.clone(), s.id.clone());
                let unfolded = self.unfolded.contains(&key);
                group = group.child(self.session_row(m, s, mine.len(), unfolded, now, cx));
                if unfolded {
                    for child in mine {
                        group = group.child(
                            div()
                                .ml(px(15.))
                                .pl_1()
                                .border_l_1()
                                .border_color(theme::border())
                                .child(self.session_row(m, child, 0, false, now, cx)),
                        );
                    }
                }
            }
        }
        group.into_any_element()
    }

    /// A project's header, which folds its sessions.
    fn project_header(
        &self,
        key: (String, String),
        count: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.opened.contains(&key);
        let (machine, cwd) = key.clone();
        clickable(gpui::ElementId::Name(
            format!("project/{machine}/{cwd}").into(),
        ))
        .mt_2()
        .flex()
        .items_center()
        .h(px(26.))
        .px_2()
        .rounded_md()
        .text_xs()
        .hover(|h| h.bg(theme::hover()))
        .on_click(cx.listener(move |root, _, _, cx| {
            if !root.opened.remove(&key) {
                root.opened.insert(key.clone());
            }
            cx.notify();
        }))
        .child(chevron(open))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(theme::muted())
                .child(project_name(&cwd)),
        )
        .child(
            div()
                .ml_1p5()
                .flex_none()
                .text_color(theme::faint())
                .child(count.to_string()),
        )
        .into_any_element()
    }

    /// A session's second line: its state and id, and a toggle for its
    /// subagents.
    fn subtitle(
        machine: &str,
        s: &SessionInfo,
        children: usize,
        unfolded: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut detail = vec![if s.parent.is_some() {
            format!("subagent · {}", s.status)
        } else {
            s.status.clone()
        }];
        detail.push(short(&s.id).to_string());
        let mut subtitle = div()
            .flex()
            .items_center()
            .text_xs()
            .text_color(theme::faint())
            .child(div().min_w_0().truncate().child(detail.join(" · ")));
        if children > 0 {
            let key = (machine.to_string(), s.id.clone());
            subtitle = subtitle.child(
                clickable(gpui::ElementId::Name(
                    format!("kids/{machine}/{}", s.id).into(),
                ))
                .ml_2()
                .px_1()
                .flex_none()
                .rounded_sm()
                .hover(|b| b.bg(theme::hover()).text_color(theme::text()))
                .on_click(cx.listener(move |root, _, _, cx| {
                    cx.stop_propagation();
                    if !root.unfolded.remove(&key) {
                        root.unfolded.insert(key.clone());
                    }
                    cx.notify();
                }))
                .child(format!(
                    "{} {children} {}",
                    if unfolded { "▾" } else { "▸" },
                    if children == 1 {
                        "subagent"
                    } else {
                        "subagents"
                    }
                )),
            );
        }
        subtitle
    }

    fn session_row(
        &self,
        m: &MachineSessions,
        s: &SessionInfo,
        children: usize,
        unfolded: bool,
        now: ev_protocol::Time,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let machine = m.server.machine.clone();
        let selected = self.selected.as_ref() == Some(&(machine.clone(), s.id.clone()));
        let client = m.server.client.clone();
        let id = s.id.clone();
        let title = if s.title.is_empty() {
            "No input yet".to_string()
        } else {
            s.title.lines().next().unwrap_or_default().to_string()
        };
        let running = s.status == "running";
        let mark = if running {
            theme::accent()
        } else if s.status == "closed" {
            gpui::transparent_black().into()
        } else {
            theme::faint()
        };
        let subtitle = Self::subtitle(&machine, s, children, unfolded, cx);
        clickable(gpui::ElementId::Name(format!("{machine}/{}", s.id).into()))
            .flex()
            .px_2()
            .py_1p5()
            .rounded_md()
            .when(selected, |row| row.bg(theme::selected()))
            .when(!selected, |row| row.hover(|row| row.bg(theme::hover())))
            .on_click(cx.listener(move |root, _, _, cx| {
                root.select(machine.clone(), id.clone(), client.clone(), cx);
            }))
            .child(
                div()
                    .w(px(14.))
                    .h(px(20.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .child(div().size(px(6.)).rounded_full().bg(mark)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .text_sm()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .when(s.title.is_empty(), |t| t.text_color(theme::faint()))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .ml_2()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(theme::faint())
                                    .child(theme::ago(s.updated, now)),
                            ),
                    )
                    .child(subtitle),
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
        let key = project_key(&s.cwd);
        match groups.iter_mut().find(|(cwd, _)| *cwd == key) {
            Some((_, members)) => members.push(s),
            None => groups.push((key, vec![s])),
        }
    }
    groups
}

/// A directory as the sidebar groups it: on macOS `/tmp` and `/var` are
/// links into `/private`, so both spellings name one project.
fn project_key(cwd: &str) -> String {
    match cwd.strip_prefix("/private") {
        Some(rest)
            if ["/tmp", "/var"]
                .iter()
                .any(|d| rest == *d || rest.starts_with(&format!("{d}/"))) =>
        {
            rest.to_string()
        }
        _ => cwd.to_string(),
    }
}

/// A directory by its last two parts, such as `cirocosta/ev`.
fn project_name(cwd: &str) -> String {
    let parts: Vec<&str> = cwd.trim_end_matches('/').rsplit('/').take(2).collect();
    match parts.as_slice() {
        [name, parent] if !parent.is_empty() => format!("{parent}/{name}"),
        [name, ..] if !name.is_empty() => (*name).to_string(),
        _ => cwd.to_string(),
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        theme::set_appearance(window.appearance());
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
                .text_sm()
                .child("Select a session")
                .into_any_element(),
        };
        div()
            .track_focus(&self.focus)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_tmp_is_tmp() {
        assert_eq!(project_key("/private/tmp/ev-live"), "/tmp/ev-live");
        assert_eq!(project_key("/private/var"), "/var");
        assert_eq!(project_key("/private/tmpfoo"), "/private/tmpfoo");
        assert_eq!(project_key("/Users/x/ev"), "/Users/x/ev");
    }
}
