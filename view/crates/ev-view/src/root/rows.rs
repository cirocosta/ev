//! What draws each row of the sidebar: section and project headers,
//! machines, sessions with their subagents, and the rows that start a
//! session or show what was archived.

use gpui::{
    AnyElement, Context, Div, MouseButton, MouseDownEvent, ParentElement, Styled, div, prelude::*,
    px,
};

use super::card;
use super::listing::{Entry, activity, archived, project_name};
use super::machine_card;
use super::sidebar::{At, SIDE_PAD, Side, Toggle, toggle};
use super::{Key, Root};
use crate::attention::{self, Mark};
use crate::cards::{chevron, clickable};
use crate::feed::MachineSessions;
use crate::icons::{self, Icon};
use crate::theme;

impl Root {
    /// A machine's row: its name opens the machine's page, and its
    /// chevron folds its sessions.
    pub(super) fn machine_header(
        &self,
        m: &MachineSessions,
        open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = m.server.machine.clone();
        let shown = self
            .machine_page
            .as_ref()
            .is_some_and(|p| p.read(cx).machine == name);
        let (dot, state) = match &m.sessions {
            Ok(_) if m.stale.is_some() => (theme::faint(), "offline".to_string()),
            Ok(sessions) => (theme::added(), activity(sessions)),
            Err(_) => (theme::danger(), "unreachable".to_string()),
        };
        let needing = match &m.sessions {
            Ok(sessions) => {
                let mine: Vec<Entry> = sessions.iter().map(|s| (name.as_str(), s)).collect();
                self.needing(&mine)
            }
            Err(_) => 0,
        };
        let page = name.clone();
        let hover_key = machine_card::key(&name);
        let card = (self.card.as_ref() == Some(&hover_key) && self.placing.is_none())
            .then(|| self.machine_card(m, cx));
        clickable(gpui::ElementId::Name(format!("machine/{name}").into()))
            .relative()
            .on_hover(cx.listener(move |root, on: &bool, _, cx| {
                root.hovered(hover_key.clone(), *on, cx);
            }))
            .h(px(28.))
            .px_2()
            .flex()
            .items_center()
            .rounded_md()
            .text_sm()
            .when(shown, |row| row.bg(theme::selected()))
            .when(!shown, |row| row.hover(|h| h.bg(theme::hover())))
            .on_click(cx.listener(move |root, _, _, cx| root.show_machine(&page, cx)))
            .child(div().min_w_0().truncate().child(name.clone()))
            .child(
                div()
                    .ml_1p5()
                    .flex_none()
                    .size(px(5.))
                    .rounded_full()
                    .bg(dot),
            )
            .child(
                div()
                    .ml_auto()
                    .pl_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_xs()
                    .text_color(theme::faint())
                    .child(state)
                    .children((needing > 0 && !open).then(|| attention::badge(needing)))
                    .child(
                        clickable(gpui::ElementId::Name(format!("fold/{name}").into()))
                            .h(px(20.))
                            .flex()
                            .items_center()
                            .rounded_sm()
                            .hover(|h| h.bg(theme::hover()))
                            .on_click(cx.listener(move |root, _, _, cx| {
                                cx.stop_propagation();
                                toggle(&mut root.opened_machines, name.clone());
                                cx.notify();
                            }))
                            .child(chevron(open)),
                    ),
            )
            .children(card)
            .into_any_element()
    }

    /// A section's header, such as Projects, which folds the section.
    pub(super) fn section_header(
        label: &'static str,
        open: bool,
        needing: usize,
        cx: &mut Context<Self>,
        on_toggle: impl Fn(&mut Self) + 'static,
    ) -> AnyElement {
        clickable(gpui::ElementId::Name(format!("section/{label}").into()))
            .mt_3()
            .flex()
            .items_center()
            .h(px(24.))
            .px_2()
            .rounded_md()
            .text_xs()
            .text_color(theme::faint())
            .hover(|h| h.bg(theme::hover()))
            .on_click(cx.listener(move |root, _, _, cx| {
                on_toggle(root);
                cx.notify();
            }))
            .child(label)
            .child(div().flex_1())
            // the rows' dots say it while the section is open.
            .children((needing > 0 && !open).then(|| div().mr_1().child(attention::badge(needing))))
            .child(chevron(open))
            .into_any_element()
    }

    /// A project's header, which folds its sessions.
    pub(super) fn project_header(
        id: String,
        key: &str,
        (count, needing): (usize, usize),
        (open, hovered): (bool, bool),
        cx: &mut Context<Self>,
        on_toggle: impl Fn(&mut Self) + 'static,
    ) -> AnyElement {
        // a project keyed by its origin has memory; a local path has none.
        let has_memory = !key.starts_with('/') && key.contains('/');
        // only the header under the pointer builds its memory button, so
        // the headers in view build no hidden ones.
        let memory = (has_memory && hovered).then(|| {
            let key = key.to_string();
            clickable(gpui::ElementId::Name(format!("memory-{id}").into()))
                .absolute()
                .right(px(28.))
                .top(px(5.))
                .size(px(18.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .hover(|b| b.bg(theme::selected()))
                .on_click(cx.listener(move |root, _, _, cx| root.show_memory(&key, cx)))
                .child(crate::icons::icon(
                    crate::icons::Icon::Bookmark,
                    11.,
                    theme::faint(),
                ))
        });
        let hover_id = id.clone();
        let header = clickable(gpui::ElementId::Name(id.into()))
            .on_hover(cx.listener(move |root, on: &bool, _, cx| {
                if *on {
                    root.header_hover = Some(hover_id.clone());
                } else if root.header_hover.as_ref() == Some(&hover_id) {
                    root.header_hover = None;
                }
                cx.notify();
            }))
            .flex()
            .items_center()
            .h(px(28.))
            .px_2()
            .rounded_md()
            .text_sm()
            .hover(|h| h.bg(theme::hover()))
            .on_click(cx.listener(move |root, _, _, cx| {
                on_toggle(root);
                cx.notify();
            }))
            .child(div().min_w_0().truncate().child(project_name(key)))
            .child(
                div()
                    .ml_1p5()
                    .flex_none()
                    .text_xs()
                    .text_color(theme::faint())
                    .child(count.to_string()),
            )
            .child(div().flex_1())
            .children(
                (needing > 0 && !open)
                    .then(|| div().ml_2().mr_1().child(attention::badge(needing))),
            )
            .when(has_memory, |h| h.child(div().w(px(20.)).flex_none()))
            .child(div().pl_2().child(chevron(open)));
        match memory {
            Some(memory) => div()
                .relative()
                .child(header)
                .child(memory)
                .into_any_element(),
            None => header.into_any_element(),
        }
    }

    /// A delicate row atop a project that starts a session, outlined in
    /// dashes only under the pointer. In a project across machines it
    /// starts where Auto places it; its chevron, a right click, or an
    /// Option-click opens the placement menu instead.
    pub(super) fn new_row(
        key: &str,
        (machine, s): Entry,
        project: Option<&str>,
        auto: Option<&(String, String)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (machine, cwd) = auto
            .cloned()
            .unwrap_or((machine.to_string(), s.cwd.clone()));
        let target = project.map(|_| machine.clone());
        let project = project.map(str::to_string);
        let (clicked, pressed) = (project.clone(), project.clone());
        clickable(gpui::ElementId::Name(key.to_string().into()))
            .group("new-row")
            .flex()
            .items_center()
            .h(px(24.))
            .my(px(2.))
            .px_2()
            .rounded_md()
            .border_1()
            .border_dashed()
            .border_color(gpui::transparent_black())
            .text_xs()
            .text_color(theme::faint())
            .hover(|h| h.border_color(theme::border()).text_color(theme::muted()))
            .on_click(cx.listener(move |root, e: &gpui::ClickEvent, window, cx| {
                // a right click opens the menu on its way down.
                if !e.standard_click() {
                    return;
                }
                if let Some(project) = clicked.clone().filter(|_| e.modifiers().alt) {
                    root.open_placing(project, e.position(), cx);
                    return;
                }
                root.new_session(machine.clone(), cwd.clone(), window, cx);
            }))
            .when_some(pressed, |row, project| {
                row.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |root, e: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        root.open_placing(project.clone(), e.position, cx);
                    }),
                )
            })
            .child(
                div()
                    .w(px(14.))
                    .flex_none()
                    .child(icons::icon(Icon::Plus, 11., theme::faint())),
            )
            .child("New session")
            .children(project.map(|project| Self::place_button(key, project, target, cx)))
            .into_any_element()
    }

    /// A faint row that shows or hides what was archived under it.
    pub(super) fn archived_row(
        key: &str,
        label: String,
        shown: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let toggled = key.to_string();
        clickable(gpui::ElementId::Name(format!("archived/{key}").into()))
            .flex()
            .items_center()
            .h(px(24.))
            .px_2()
            .rounded_md()
            .text_xs()
            .text_color(theme::faint())
            .hover(|h| h.bg(theme::hover()).text_color(theme::muted()))
            .on_click(cx.listener(move |root, _, _, cx| {
                toggle(&mut root.archives, toggled.clone());
                cx.notify();
            }))
            .child(label)
            .child(div().ml_1().child(chevron(shown)))
            .into_any_element()
    }

    /// A project's header, which folds what `which` names.
    pub(super) fn project_row(
        &self,
        id: &str,
        key: &str,
        count: (usize, usize),
        open: bool,
        which: &Toggle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let which = which.clone();
        let hovered = self.header_hover.as_deref() == Some(id);
        Self::project_header(
            id.to_string(),
            key,
            count,
            (open, hovered),
            cx,
            move |root| match &which {
                Toggle::Project(key) => toggle(&mut root.opened_projects, key.clone()),
                Toggle::Machine(machine, key) => {
                    toggle(&mut root.opened, (machine.clone(), key.clone()));
                }
            },
        )
    }

    /// Draws row `ix` of the sidebar's list.
    pub(super) fn side_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.side.get(ix) else {
            return div().into_any_element();
        };
        let machines = self
            .machines
            .as_ref()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let entry = |(mi, si): At| -> Option<Entry> {
            let m = machines.get(mi)?;
            Some((
                m.server.machine.as_str(),
                m.sessions.as_ref().ok()?.get(si)?,
            ))
        };
        let body = match &row.side {
            Side::Notice(notice) => div()
                .px_2()
                .pb_2()
                .text_xs()
                .text_color(theme::accent())
                .child(notice.clone())
                .into_any_element(),
            Side::Message(text, danger) => message(text, *danger),
            Side::Section {
                projects: true,
                open,
                needing,
            } => Self::section_header("Projects", *open, *needing, cx, |root| {
                root.projects_folded = !root.projects_folded;
            }),
            Side::Section { open, .. } => Self::section_header("Cluster", *open, 0, cx, |root| {
                root.cluster_folded = !root.cluster_folded;
            }),
            Side::Project {
                id,
                key,
                count,
                open,
                toggle,
            } => self.project_row(id, key, *count, *open, toggle, cx),
            Side::Archived { key, label, shown } => {
                Self::archived_row(key, label.clone(), *shown, cx)
            }
            Side::New {
                key,
                at,
                project,
                auto,
            } => match entry(*at) {
                Some(entry) => Self::new_row(key, entry, project.as_deref(), auto.as_ref(), cx),
                None => div().into_any_element(),
            },
            Side::Session {
                at,
                kids,
                unfolded,
                parent_gone,
            } => match entry(*at) {
                Some(entry) => {
                    let now = chrono::Utc::now().fixed_offset();
                    self.session_row(entry, (*kids, *unfolded), *parent_gone, now, cx)
                }
                None => div().into_any_element(),
            },
            Side::Machine(mi) => match machines.get(*mi) {
                Some(m) => {
                    let open = self.opened_machines.contains(&m.server.machine);
                    self.machine_header(m, open, cx)
                }
                None => div().into_any_element(),
            },
            Side::Routines { open, count } => Self::routines_header(*open, *count, cx),
            Side::NewRoutine => Self::new_routine_row(cx),
            Side::Routine { mi, ri, open } => self.routine_row(*mi, *ri, *open, cx),
            Side::MachineError(mi) => div()
                .px_2()
                .text_xs()
                .text_color(theme::danger())
                .children(
                    machines
                        .get(*mi)
                        .and_then(|m| m.sessions.as_ref().err().cloned()),
                )
                .into_any_element(),
        };
        // the list lays rows out apart from the tree: they inherit no
        // text style.
        div()
            .w_full()
            .pl(px(SIDE_PAD + row.indent))
            .pr(px(SIDE_PAD))
            .font_family(theme::SANS)
            .text_color(theme::text())
            .text_base()
            .child(body)
            .into_any_element()
    }

    /// A toggle for a session's subagents, after its title; the
    /// inspector says where the session runs.
    pub(super) fn subagents(
        (machine, s): Entry,
        (children, unfolded): (usize, bool),
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if children == 0 {
            return None;
        }
        let key = (machine.to_string(), s.id.clone());
        let icon = if unfolded {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        let kids = clickable(gpui::ElementId::Name(
            format!("kids/{machine}/{}", s.id).into(),
        ))
        .ml_2()
        .flex()
        .flex_none()
        .items_center()
        .px_1()
        .rounded_sm()
        .text_xs()
        .text_color(theme::faint())
        .hover(|b| b.bg(theme::hover()).text_color(theme::muted()))
        .on_click(cx.listener(move |root, _, _, cx| {
            cx.stop_propagation();
            toggle(&mut root.unfolded, key.clone());
            cx.notify();
        }))
        .child(icons::icon(icon, 11., theme::faint()))
        .child(div().ml_0p5().child(children.to_string()))
        .into_any_element();
        Some(kids)
    }

    pub(super) fn session_row(
        &self,
        entry: Entry,
        fold: (usize, bool),
        parent_gone: bool,
        now: ev_protocol::Time,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (machine, s) = entry;
        // a subagent of an archived session is archived with it.
        let gone = archived(s) || parent_gone;
        let selected = self
            .selected
            .as_ref()
            .is_some_and(|(m, id)| m == machine && *id == s.id);
        let client = self.client(machine);
        let machine = machine.to_string();
        let id = s.id.clone();
        let untitled = s.display_title().is_empty();
        let title = if untitled {
            "No input yet".to_string()
        } else {
            s.display_title().to_string()
        };
        let kids = Self::subagents(entry, fold, cx);
        let mark = attention::mark(machine.as_str(), s, Some(&self.seen));
        let key: Key = (machine.clone(), s.id.clone());
        let card = (self.card.as_ref() == Some(&key))
            .then(|| self.card(&key, cx))
            .flatten();
        let unread = mark == Mark::Unread;
        let (hover_key, menu_key) = (key.clone(), key);
        let armed = self.armed.as_deref() == Some(&format!("{machine}/{}/archive", s.id));
        let archive = (!gone).then(|| Self::archive_button(&machine, &s.id, armed, cx));
        let stale = self.stale(&machine);
        clickable(gpui::ElementId::Name(format!("{machine}/{}", s.id).into()))
            .group("session-row")
            .when(stale, |row| row.opacity(0.55))
            .relative()
            .flex()
            .px_2()
            .py_1()
            .rounded_md()
            .when(selected, |row| row.bg(theme::selected()))
            .when(!selected, |row| row.hover(|row| row.bg(theme::hover())))
            .on_hover(cx.listener(move |root, on: &bool, _, cx| {
                root.hovered(hover_key.clone(), *on, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |root, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    root.open_menu(menu_key.clone(), e.position, cx);
                }),
            )
            .on_click(cx.listener(move |root, _, _, cx| {
                root.hide_card(cx);
                if let Some(client) = client.clone() {
                    root.select(machine.clone(), id.clone(), client, cx);
                }
            }))
            .child(attention::dot(mark, Some(&self.spots)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .text_size(px(13.))
                    .child(
                        div()
                            .flex_shrink()
                            .min_w_0()
                            .truncate()
                            .when(gone || untitled, |t| t.text_color(theme::faint()))
                            .when(unread, |t| t.font_weight(gpui::FontWeight::MEDIUM))
                            .child(title),
                    )
                    .child(div().flex_1())
                    .children(kids)
                    .child(
                        div()
                            .relative()
                            .ml_2()
                            .flex_none()
                            .text_xs()
                            .text_color(theme::faint())
                            .child(theme::ago(s.updated, now))
                            .children(archive),
                    ),
            )
            .children(card)
            .into_any_element()
    }

    /// The row's archive button, which shows while the pointer is on it.
    /// While `armed`, it asks before it stops what runs or takes control.
    pub(super) fn archive_button(
        machine: &str,
        id: &str,
        armed: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let key: Key = (machine.to_string(), id.to_string());
        clickable(gpui::ElementId::Name(
            format!("archive/{machine}/{id}").into(),
        ))
        .absolute()
        .right_0()
        .top_0()
        .bottom_0()
        .px_1()
        .flex()
        .items_center()
        .rounded_sm()
        .bg(theme::hover())
        .when(!armed, |b| {
            b.invisible()
                .group_hover("session-row", gpui::StyleRefinement::visible)
        })
        .on_click(cx.listener(move |root, _, _, cx| {
            cx.stop_propagation();
            root.act(key.clone(), card::Act::Archive, cx);
        }))
        .when(armed, |b| {
            b.text_xs()
                .text_color(theme::danger())
                .child("Stop and archive?")
        })
        .when(!armed, |b| {
            b.child(icons::icon(Icon::Archive, 12., theme::muted()))
        })
    }
}

/// Why the sidebar lists nothing, in red when it went wrong.
fn message(text: &str, danger: bool) -> AnyElement {
    let color = if danger {
        theme::danger()
    } else {
        theme::faint()
    };
    div()
        .px_2()
        .text_sm()
        .text_color(color)
        .child(text.to_string())
        .into_any_element()
}
