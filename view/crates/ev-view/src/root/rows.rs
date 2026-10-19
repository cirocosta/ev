//! What draws each row of the sidebar: section and project headers,
//! machines, sessions with their subagents, and the rows that start a
//! session or show what was archived.

use gpui::{
    AnyElement, Context, Div, MouseButton, MouseDownEvent, ParentElement, Styled, div, prelude::*,
    px,
};

use super::card::{self, Hover};
use super::listing::{Entry, activity, archived, project_name};
use super::sidebar::{Archive, At, Group, SIDE_PAD, Side, toggle};
use super::{Key, Page, Root};
use crate::attention::{self, Mark};
use crate::cards::{chevron, clickable};
use crate::feed::MachineSessions;
use crate::icons::{self, Icon};
use crate::theme;

impl Root {
    /// A machine's row: its name opens the machine's page, and its
    /// chevron folds its sessions.
    fn machine_header(
        &self,
        m: &MachineSessions,
        open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = m.server.machine.clone();
        let shown = matches!(&self.page, Some(Page::Machine(p)) if p.read(cx).machine == name);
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
        let hover = Hover::Machine(name.clone());
        let card = (self.card.as_ref() == Some(&hover) && self.placing.is_none())
            .then(|| self.machine_card(m, cx));
        clickable(gpui::ElementId::Name(format!("machine/{name}").into()))
            .relative()
            .on_hover(cx.listener(move |root, on: &bool, _, cx| {
                root.hovered(hover.clone(), *on, cx);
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
    fn section_header(
        label: &'static str,
        open: bool,
        needing: usize,
        cx: &mut Context<Self>,
        on_toggle: impl Fn(&mut Self) + 'static,
    ) -> AnyElement {
        section_row(label)
            .on_click(cx.listener(move |root, _, _, cx| {
                on_toggle(root);
                cx.notify();
            }))
            .child(div().flex_1())
            // the rows' dots say it while the section is open.
            .children((needing > 0 && !open).then(|| div().mr_1().child(attention::badge(needing))))
            .child(chevron(open))
            .into_any_element()
    }

    /// A project's header, which folds its group's sessions.
    pub(super) fn project_row(
        &self,
        group: &Group,
        (count, needing): (usize, usize),
        open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = group.key.as_str();
        // a project keyed by its origin has memory; a local path has none.
        let has_memory = !key.starts_with('/') && key.contains('/');
        // only the header under the pointer builds its memory button, so
        // the headers in view build no hidden ones.
        let hovered = self.header_hover.as_ref() == Some(group);
        let memory = (has_memory && hovered).then(|| {
            let key = key.to_string();
            clickable(gpui::ElementId::Name(format!("memory/{group}").into()))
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
                .child(icons::icon(Icon::Bookmark, 11., theme::faint()))
        });
        let (hover, toggled) = (group.clone(), group.clone());
        let header = clickable(gpui::ElementId::Name(format!("project/{group}").into()))
            .on_hover(cx.listener(move |root, on: &bool, _, cx| {
                if *on {
                    root.header_hover = Some(hover.clone());
                } else if root.header_hover.as_ref() == Some(&hover) {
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
                toggle(&mut root.opened, toggled.clone());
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
    fn new_row(
        group: &Group,
        entry: Option<Entry>,
        auto: Option<&(String, String)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (machine, cwd) = new_target(group, entry, auto);
        let key = group.key.clone();
        let project = group.machine.is_none().then(|| group.key.clone());
        let target = project.as_ref().map(|_| machine.clone());
        let (clicked, pressed) = (project.clone(), project.clone());
        let id = format!("new/{group}");
        dashed_row(gpui::ElementId::Name(id.clone().into()), "New session")
            .group("new-row")
            .on_click(cx.listener(move |root, e: &gpui::ClickEvent, window, cx| {
                // a right click opens the menu on its way down.
                if !e.standard_click() {
                    return;
                }
                if let Some(project) = clicked.clone().filter(|_| e.modifiers().alt) {
                    root.open_placing(project, e.position(), cx);
                    return;
                }
                root.start_project(&key, Some(&machine), cwd.clone(), window, cx);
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
            .children(project.map(|project| Self::place_button(&id, project, target, cx)))
            .into_any_element()
    }

    /// A faint row that shows or hides what was archived under it.
    fn archived_row(
        archive: &Archive,
        label: String,
        shown: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let toggled = archive.clone();
        clickable(gpui::ElementId::Name(format!("archived/{archive}").into()))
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

    fn project_attempt_row(
        &self,
        notice: &str,
        retained: Option<usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .px_2()
            .pb_2()
            .text_xs()
            .text_color(theme::accent())
            .child(notice.to_owned())
            .when(
                retained.is_none() && self.project_attempt.is_some(),
                |row| {
                    row.child(
                        div()
                            .id("project-retry")
                            .cursor_pointer()
                            .child("Retry same ID")
                            .on_click(cx.listener(|root, _, window, cx| {
                                root.retry_project(window, cx);
                            })),
                    )
                },
            )
            .when(
                retained.is_none() && self.project_attempt.as_ref().is_some_and(|a| a.running),
                |row| {
                    row.child(
                        div()
                            .id("project-cancel")
                            .cursor_pointer()
                            .child("Cancel attempt")
                            .on_click(cx.listener(|root, _, _, cx| root.cancel_project(cx))),
                    )
                },
            )
            .when(
                retained.is_none() && self.project_attempt.as_ref().is_some_and(|a| !a.running),
                |row| {
                    row.child(
                        div()
                            .id("project-retain")
                            .cursor_pointer()
                            .child("Retain for later; allow unrelated projects")
                            .on_click(cx.listener(|root, _, _, cx| root.retain_project(cx))),
                    )
                    .child(
                        div()
                            .id("project-discard")
                            .cursor_pointer()
                            .child("Discard")
                            .on_click(cx.listener(|root, _, _, cx| root.discard_project(None, cx))),
                    )
                },
            )
            .when_some(retained, |row, index| {
                row.child(
                    div()
                        .id(("project-resume", index))
                        .cursor_pointer()
                        .child("Retry retained ID")
                        .on_click(cx.listener(move |root, _, window, cx| {
                            root.resume_project(index, window, cx);
                        })),
                )
                .child(
                    div()
                        .id(("project-discard-retained", index))
                        .cursor_pointer()
                        .child("Discard")
                        .on_click(cx.listener(move |root, _, _, cx| {
                            root.discard_project(Some(index), cx);
                        })),
                )
            })
            .into_any_element()
    }

    /// Draws row `ix` of the sidebar's list.
    fn starting_row(&self, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let label = self.starting.get(id).map_or("New session setup", |p| {
            if p.view.read(cx).failed() {
                "Session setup stopped"
            } else {
                "Preparing new session..."
            }
        });
        let id = id.to_owned();
        div()
            .id(gpui::ElementId::Name(format!("starting/{id}").into()))
            .px_2()
            .py_1()
            .text_xs()
            .cursor_pointer()
            .child(label)
            .on_click(cx.listener(move |root, _, _, cx| root.show_starting(&id, cx)))
            .into_any_element()
    }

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
            Side::Starting(id) => self.starting_row(id, cx),
            Side::ProjectAttempt(notice, retained) => {
                self.project_attempt_row(notice, *retained, cx)
            }
            Side::Message(text, danger) => message(text, *danger),
            Side::Projects { open, needing } => {
                Self::section_header("Projects", *open, *needing, cx, |root| {
                    root.projects_folded = !root.projects_folded;
                })
            }
            Side::Cluster { open } => Self::section_header("Cluster", *open, 0, cx, |root| {
                root.cluster_folded = !root.cluster_folded;
            }),
            Side::Project { group, count, open } => self.project_row(group, *count, *open, cx),
            Side::Archived {
                archive,
                label,
                shown,
            } => Self::archived_row(archive, label.clone(), *shown, cx),
            Side::New { group, at, auto } => Self::new_row(group, entry(*at), auto.as_ref(), cx),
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
        let card = self.shows_card(&key).then(|| self.card(&key, cx)).flatten();
        let unread = mark == Mark::Unread;
        let armed = self.is_armed(&key, &card::Act::Archive);
        let (hover, menu_key) = (Hover::Session(key.clone()), key);
        let archive = (!gone).then(|| Self::archive_button(&machine, &s.id, armed, cx));
        let stale = self.stale(&machine);
        let voice = self.voice_mark(&s.id, cx);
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
                root.hovered(hover.clone(), *on, cx);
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
                    .children(voice)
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

    /// The mark of the session the voice is on.
    fn voice_mark(&self, id: &str, cx: &Context<Self>) -> Option<AnyElement> {
        let voice = self.voice.as_ref()?.read(cx);
        let state = voice.on(id).filter(|s| s.attached())?;
        Some(crate::voice::sidebar_mark(
            state.status == ev_client::VOICE_MUTED,
        ))
    }

    /// The row's archive button, which shows while the pointer is on it.
    /// While `armed`, it asks before it stops what runs or takes control.
    fn archive_button(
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

/// The header of a section, such as Projects, before what follows its
/// label.
pub(super) fn section_row(label: &'static str) -> gpui::Stateful<Div> {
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
        .child(label)
}

/// A delicate row that starts something, such as a session, outlined in
/// dashes only under the pointer.
pub(super) fn dashed_row(id: gpui::ElementId, label: &'static str) -> gpui::Stateful<Div> {
    clickable(id)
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
        .child(
            div()
                .w(px(14.))
                .flex_none()
                .child(icons::icon(Icon::Plus, 11., theme::faint())),
        )
        .child(label)
}

fn new_target(
    group: &Group,
    entry: Option<Entry>,
    auto: Option<&(String, String)>,
) -> (String, String) {
    if let Some(machine) = &group.machine {
        return (
            machine.clone(),
            entry.map(|(_, s)| s.cwd.clone()).unwrap_or_default(),
        );
    }
    auto.cloned()
        .or_else(|| entry.map(|(m, s)| (m.to_string(), s.cwd.clone())))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_machine_project_keeps_selected_machine_not_auto() {
        let group = Group {
            key: "host/repo".into(),
            machine: Some("xps".into()),
        };
        let other = ("mac".into(), "/other".into());
        assert_eq!(
            new_target(&group, None, None),
            ("xps".into(), String::new())
        );
        assert_eq!(new_target(&group, None, Some(&other)).0, "xps");
        assert_eq!(
            new_target(&Group::project("host/repo".into()), None, Some(&other)),
            other
        );
    }
}
