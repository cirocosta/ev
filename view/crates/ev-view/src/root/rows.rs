//! What draws each row of the sidebar: section and project headers,
//! machines, related conversations, and the rows that start a
//! session or show what was archived.

use gpui::{
    AnyElement, Context, Div, MouseButton, MouseDownEvent, ParentElement, Styled, div, prelude::*,
    px,
};

use super::ancestry::{self, Gutter, Kind};
use super::card::{self, Hover};
use super::listing::{Entry, activity, archived, project_name};
use super::sidebar::{Archive, At, Group, MINOR_ROW_HEIGHT, ROW_HEIGHT, SIDE_PAD, Side, toggle};
use super::starting::State;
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
            .h(px(ROW_HEIGHT))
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
            .when(label == "Cluster", |row| {
                row.child(super::connect::controls(cx, Self::open_connection))
            })
            .child(chevron(open))
            .into_any_element()
    }

    /// A project's header, which folds its group's sessions.
    pub(super) fn project_row(
        &self,
        group: &Group,
        (count, needing): (usize, usize),
        running: bool,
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
                .top(px((ROW_HEIGHT - 18.) / 2.))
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
            .h(px(ROW_HEIGHT))
            .px_2()
            .rounded_md()
            .text_sm()
            .hover(|h| h.bg(theme::hover()))
            .on_click(cx.listener(move |root, _, _, cx| {
                toggle(&mut root.opened, toggled.clone());
                cx.notify();
            }))
            .child(div().min_w_0().truncate().child(project_name(key)))
            .children(hovered.then(|| {
                div()
                    .ml_1p5()
                    .flex_none()
                    .text_xs()
                    .text_color(theme::faint())
                    .child(count.to_string())
            }))
            .child(div().flex_1())
            .children(
                (needing > 0 && !open)
                    .then(|| div().ml_2().mr_1().child(attention::badge(needing))),
            )
            // a folded project still says that work runs in it.
            .children((running && needing == 0).then(|| attention::dot(Mark::Running, None)))
            .when(has_memory, |h| h.child(div().w(px(20.)).flex_none()))
            .child(chevron(open).ml_2());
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
        let project = (group.machine.is_none() && group.key != super::listing::GENERAL_KEY)
            .then(|| group.key.clone());
        let target = project.as_ref().map(|_| machine.clone());
        let (clicked, pressed) = (project.clone(), project.clone());
        let id = format!("new/{group}");
        dashed_row(gpui::ElementId::Name(id.clone().into()), "New session")
            .group("new-row")
            .on_click(cx.listener(move |root, e: &gpui::ClickEvent, _, cx| {
                // a right click opens the menu on its way down.
                if !e.standard_click() {
                    return;
                }
                if let Some(project) = clicked.clone().filter(|_| e.modifiers().alt) {
                    root.open_placing(project, e.position(), cx);
                    return;
                }
                root.start_project(&key, Some(&machine), cwd.clone(), cx);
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

    /// A faint row that shows or hides what was archived under it. While
    /// open, it offers to delete what it shows, under the pointer.
    fn archived_row(
        archive: &Archive,
        label: String,
        shown: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let toggled = archive.clone();
        let group = format!("archived/{archive}");
        clickable(gpui::ElementId::Name(group.clone().into()))
            .group(group.clone())
            .flex()
            .items_center()
            .h(px(MINOR_ROW_HEIGHT))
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
            .child(chevron(shown).ml_1())
            .when(shown, |row| {
                let deleting = archive.clone();
                row.child(
                    clickable(gpui::ElementId::Name(format!("delete/{archive}").into()))
                        .ml_auto()
                        .px_1()
                        .rounded_sm()
                        .opacity(0.)
                        .group_hover(group, |b| b.opacity(1.))
                        .hover(|b| b.text_color(theme::danger()))
                        .on_click(cx.listener(move |root, _, _, cx| {
                            cx.stop_propagation();
                            root.delete_group(&deleting, cx);
                        }))
                        .child("Delete all..."),
                )
            })
            .into_any_element()
    }

    /// A new session the server still prepares: its dot says whether
    /// setup runs or failed, and a click opens its page.
    fn setup_row(&self, id: &str, title: &str, state: State, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.shows_setup(id);
        let (mark, label) = match state {
            State::Running => (Mark::Running, "Setting up"),
            State::Sending => (Mark::Running, "Sending"),
            State::Ready => (Mark::Unread, "Ready"),
            State::Failed => (Mark::Failed, "Failed"),
            State::Stopped => (Mark::Quiet, "Stopped"),
        };
        let id = id.to_owned();
        clickable(gpui::ElementId::Name(format!("setup/{id}").into()))
            .flex()
            .items_center()
            .px_2()
            .py_1()
            .min_h(px(ROW_HEIGHT))
            .rounded_md()
            .when(selected, |row| row.bg(theme::selected()))
            .when(!selected, |row| row.hover(|row| row.bg(theme::hover())))
            .on_click(cx.listener(move |root, _, _, cx| root.show_setup(&id, cx)))
            .child(attention::dot(mark, None))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .child(title.to_owned()),
            )
            .child(
                div()
                    .ml_2()
                    .flex_none()
                    .text_xs()
                    .text_color(theme::faint())
                    .child(label),
            )
            .into_any_element()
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
            Side::Setup { id, title, state } => self.setup_row(id, title, *state, cx),
            Side::Message(text, danger) => message(text, *danger),
            Side::Projects { open, needing } => {
                Self::section_header("Projects", *open, *needing, cx, |root| {
                    root.projects_folded = !root.projects_folded;
                })
            }
            Side::Cluster { open } => Self::section_header("Cluster", *open, 0, cx, |root| {
                root.cluster_folded = !root.cluster_folded;
            }),
            Side::Project {
                group,
                count,
                running,
                open,
            } => self.project_row(group, *count, *running, *open, cx),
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
                Some(entry) => self.session_row_with_gutter(
                    entry,
                    (*kids, *unfolded),
                    *parent_gone,
                    row.gutter.as_ref(),
                    chrono::Utc::now().fixed_offset(),
                    cx,
                ),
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
            Side::ArchiveLibrary => section_row("Archive")
                .debug_selector(|| "archive-library".into())
                .when(matches!(self.page, Some(Page::Archive(_))), |row| {
                    row.bg(theme::selected())
                })
                .on_click(cx.listener(|root, _, _, cx| root.show_archive(None, cx)))
                .into_any_element(),
            Side::NewGeneral => dashed_row("new-general".into(), "Start without a project")
                .on_click(cx.listener(|root, _, _, cx| root.start_general(None, cx)))
                .into_any_element(),
            Side::NewDirectory => dashed_row("new-directory".into(), "New directory session")
                .on_click(cx.listener(|root, _, _, cx| root.show_directory(cx)))
                .into_any_element(),
            Side::ManageProjects => dashed_row("manage-projects".into(), "Manage projects")
                .on_click(cx.listener(|root, _, _, cx| root.show_projects(cx)))
                .into_any_element(),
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

    /// only the current disclosure slot folds; ancestor guides still open the row.
    fn session_leading(
        &self,
        entry: Entry,
        gutter: Option<&Gutter>,
        fold: (usize, bool),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(gutter) = gutter else {
            let mark = ancestry::visible_mark(attention::mark(entry.0, entry.1, Some(&self.seen)));
            return attention::dot(mark, Some(&self.spots)).into_any_element();
        };
        let guides = ancestry::gutter(gutter, fold, &self.spots);
        if fold.0 == 0 {
            return guides.into_any_element();
        }
        let (machine, s) = entry;
        let key = (machine.to_string(), s.id.clone());
        div()
            .relative()
            .flex_none()
            .w(px(gutter.width()))
            .h(px(ROW_HEIGHT))
            .child(guides)
            .child(
                clickable(gpui::ElementId::Name(
                    format!("kids/{machine}/{}", s.id).into(),
                ))
                .debug_selector(|| format!("kids/{machine}/{}", s.id))
                .absolute()
                .left(px(4.5
                    + f32::from(u8::try_from(gutter.lane()).unwrap_or(0))
                        * ancestry::STEP
                    - 8.))
                .top(px((ROW_HEIGHT - 20.) / 2.))
                .w(px(16.))
                .h(px(20.))
                .on_click(cx.listener(move |root, _, _, cx| {
                    cx.stop_propagation();
                    toggle(&mut root.unfolded, key.clone());
                    cx.notify();
                })),
            )
            .into_any_element()
    }

    #[cfg(test)]
    pub(super) fn session_row(
        &self,
        entry: Entry,
        fold: (usize, bool),
        parent_gone: bool,
        now: ev_protocol::Time,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.session_row_with_gutter(entry, fold, parent_gone, None, now, cx)
    }

    fn session_row_with_gutter(
        &self,
        entry: Entry,
        fold: (usize, bool),
        parent_gone: bool,
        gutter: Option<&Gutter>,
        now: ev_protocol::Time,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (machine, s) = entry;
        // a subagent of an archived session is archived with it.
        let gone = archived(s) || parent_gone;
        let archived_record = archived(s) || s.review.is_some();
        let selected = gutter.map_or_else(
            || {
                self.selected
                    .as_ref()
                    .is_some_and(|(m, id)| m == machine && *id == s.id)
            },
            |g| g.selected,
        );
        let client = self.client(machine);
        let machine = machine.to_string();
        let id = s.id.clone();
        let leading = self.session_leading(entry, gutter, fold, cx);
        let key: Key = (machine.clone(), s.id.clone());
        let card = self.shows_card(&key).then(|| self.card(&key, cx)).flatten();
        let armed = self.is_armed(&key, &card::Act::Archive);
        let hover = Hover::Session(key.clone());
        // hover actions are built only for the row under the pointer. a
        // subagent shown archived under its parent but still open gets
        // neither: deleting it alone would only be refused.
        let pointed = armed || self.hover.as_ref() == Some(&hover);
        let action = if !pointed {
            None
        } else if archived(s) {
            Some(Self::delete_button(&key, cx))
        } else {
            (!gone).then(|| Self::archive_button(&machine, &s.id, armed, cx))
        };
        let menu_key = key;
        let stale = self.stale(&machine);
        let voice = self.voice_mark(&s.id, cx);
        let metadata = pointed.then(|| {
            session_metadata(
                entry,
                fold.0,
                now,
                armed,
                action,
                crate::layout::Panes::sidebar_width(cx),
            )
        });
        clickable(gpui::ElementId::Name(format!("{machine}/{}", s.id).into()))
            .debug_selector(|| format!("{machine}/{}", s.id))
            .group("session-row")
            .when(stale, |row| row.opacity(0.55))
            .relative()
            .flex()
            .px_2()
            .items_center()
            .h(px(ROW_HEIGHT))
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
                if archived_record {
                    root.show_archive(Some((machine.clone(), id.clone())), cx);
                } else if let Some(client) = client.clone() {
                    root.navigate_session(machine.clone(), id.clone(), &client, cx);
                    // the reader opened it to work in it: the box takes the keys.
                    root.focus_composer(cx);
                }
            }))
            .child(leading)
            .child(session_title(entry, gone))
            .children(voice)
            .child(div().flex_1())
            .children(metadata)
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

    /// The archived row's delete button opens the existing confirmation.
    fn delete_button(key: &Key, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let key = key.clone();
        clickable(gpui::ElementId::Name(
            format!("delete/{}/{}", key.0, key.1).into(),
        ))
        .debug_selector(|| format!("delete/{}/{}", key.0, key.1))
        .flex_none()
        .h(px(20.))
        .px_1()
        .flex()
        .items_center()
        .rounded_sm()
        .bg(theme::hover())
        .on_click(cx.listener(move |root, _, _, cx| {
            cx.stop_propagation();
            root.hide_card(cx);
            root.prepare_delete(vec![key.clone()], cx);
        }))
        .child(icons::icon(Icon::Trash, 12., theme::danger()))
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
        .debug_selector(|| format!("archive/{machine}/{id}"))
        .flex_none()
        .h(px(20.))
        .px_1()
        .flex()
        .items_center()
        .rounded_sm()
        .bg(theme::hover())
        .on_click(cx.listener(move |root, _, _, cx| {
            cx.stop_propagation();
            root.act(key.clone(), card::Act::Archive, cx);
        }))
        .when(armed, |b| {
            b.text_xs()
                .text_color(theme::danger())
                .child("Stop & archive?")
        })
        .when(!armed, |b| {
            b.child(icons::icon(Icon::Archive, 12., theme::muted()))
        })
    }
}

/// hover metadata owns real space only while the row is pointed at.
fn session_metadata(
    entry: Entry,
    descendants: usize,
    now: ev_protocol::Time,
    armed: bool,
    action: Option<gpui::Stateful<Div>>,
    width: f32,
) -> Div {
    let details = !armed && width >= crate::layout::SIDEBAR;
    let relation = match Kind::of(entry) {
        Kind::Fork => Some("fork"),
        Kind::Aside => Some("aside"),
        Kind::Agent => None,
    };
    div()
        .debug_selector(|| format!("session-meta/{}/{}", entry.0, entry.1.id))
        .ml_2()
        .flex_none()
        .flex()
        .items_center()
        .gap_1()
        .text_xs()
        .text_color(theme::faint())
        // a confirmation overlays the title rather than overflowing a deep, narrow row.
        .when(armed, |meta| {
            meta.absolute()
                .right_0()
                .top_0()
                .bottom_0()
                .bg(theme::hover())
                .px_1()
                .rounded_sm()
        })
        .children((descendants > 0 && details).then(|| div().child(descendants.to_string())))
        .children(relation.filter(|_| details).map(|label| div().child(label)))
        .children((!armed).then(|| {
            div()
                .debug_selector(|| format!("session-age/{}/{}", entry.0, entry.1.id))
                .when(width <= crate::layout::SIDEBAR, |age| {
                    age.max_w(px(24.)).truncate()
                })
                .child(theme::ago(entry.1.updated, now))
        }))
        .children(action)
}

/// naming and truncation are independent of attention and the guides.
fn session_title((machine, session): Entry, gone: bool) -> Div {
    let title = session.display_title();
    div()
        .flex_shrink()
        .min_w_0()
        .truncate()
        .text_size(px(13.))
        .when(gone || title.is_empty(), |t| t.text_color(theme::faint()))
        .debug_selector(|| format!("session-title/{machine}/{}", session.id))
        .child(
            if title.is_empty() {
                "No input yet"
            } else {
                title
            }
            .to_string(),
        )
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
        .mt_4()
        .flex()
        .items_center()
        .h(px(MINOR_ROW_HEIGHT))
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
        .h(px(MINOR_ROW_HEIGHT))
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
            icons::icon(Icon::Plus, 11., theme::faint())
                .mr(px(3.))
                .flex_none(),
        )
        .child(label)
}

fn new_target(
    group: &Group,
    entry: Option<Entry>,
    auto: Option<&(String, String)>,
) -> (String, String) {
    if group.key == super::listing::GENERAL_KEY {
        return (group.machine.clone().unwrap_or_default(), String::new());
    }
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
    fn general_group_never_uses_member_or_auto_cwd_or_machine() {
        let member = super::super::fixture::session(1);
        let auto = ("auto".into(), "/auto".into());
        let mut group = Group::project(super::super::listing::GENERAL_KEY.into());
        assert_eq!(
            new_target(&group, Some(("newest", &member)), Some(&auto)),
            (String::new(), String::new())
        );
        group.machine = Some("chosen".into());
        assert_eq!(
            new_target(&group, Some(("newest", &member)), Some(&auto)),
            ("chosen".into(), String::new())
        );
    }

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
