//! The main pane with no session open: what to do next, in a calm
//! centered card.

use gpui::{AnyElement, Context, Div, ParentElement, Styled, div, prelude::*, px};

use super::Root;
use super::listing::{Entry, Keys, archived, entries, project_name};
use crate::cards::clickable;
use crate::icons::{self, Icon};
use crate::theme;

impl Root {
    /// The newest live project whose Auto choice can start a session, as
    /// its key, machine and directory.
    pub(super) fn start_of(&self, all: &[Entry], keys: &Keys) -> Option<(String, String, String)> {
        all.iter()
            .filter(|e| !archived(e.1))
            .find_map(|e| {
                let key = keys.of(*e);
                let choice = self.placements.projects.get(&key)?.auto()?;
                Some((
                    key,
                    choice.machine.clone(),
                    choice.cwd.clone().unwrap_or_default(),
                ))
            })
            .or_else(|| {
                // a configured project can start before its first session.
                let mut keys: Vec<_> = self
                    .placements
                    .projects
                    .iter()
                    .filter(|(_, p)| p.choices.iter().any(|c| c.project.is_some()))
                    .map(|(k, _)| k)
                    .collect();
                keys.sort();
                keys.into_iter().find_map(|key| {
                    let c = self.placements.projects.get(key)?.auto()?;
                    Some((
                        key.clone(),
                        c.machine.clone(),
                        c.cwd.clone().unwrap_or_default(),
                    ))
                })
            })
    }

    /// The main pane with no session open: what to do next, in a calm
    /// centered card, with the actions that help most right now.
    pub(super) fn empty_state(&mut self, cx: &mut Context<Self>) -> AnyElement {
        // when the sidebar listed what the pane needs, only whether any
        // session exists is left to know.
        let all = if self.facts.borrow().is_some() {
            Vec::new()
        } else {
            self.machines
                .as_ref()
                .map(|m| entries(m))
                .unwrap_or_default()
        };
        let any = self.facts.borrow().is_some() || !all.is_empty();
        let (title, body) = match &self.machines {
            Err(_) => (
                "No ev server",
                "Start one with ev serve on this machine; the window finds it on its own.",
            ),
            Ok(_) if !any => (
                "No sessions yet",
                "Connect a project, or start fresh in an empty workspace on any machine.",
            ),
            Ok(_) => (
                "No session open",
                "Pick a session from the sidebar, or start a new one.",
            ),
        };
        let Facts { waiting, start } = match self.facts.borrow_mut().take() {
            Some(facts) => facts,
            None => Facts {
                waiting: self.needing(&all),
                start: self.start_of(&all, &Keys::new(&all)),
            },
        };
        let mut actions = div().flex().items_center().gap_2();
        let mut caption = None;
        let has_start = start.is_some();
        if let Some((key, machine, cwd)) = start {
            caption = Some(format!("in {} on {machine}", project_name(&key)));
            actions = actions.child(
                empty_button("empty-new", true)
                    .on_click(cx.listener(move |root, _, window, cx| {
                        root.start_project(&key, Some(&machine), cwd.clone(), window, cx);
                    }))
                    .child(icons::icon(Icon::Plus, 13., theme::ground()))
                    .child("New session"),
            );
        }
        if !has_start && self.machines.as_ref().is_ok_and(|m| !m.is_empty()) {
            actions = actions
                .child(
                    empty_button("empty-start", true)
                        .on_click(cx.listener(|root, _, window, cx| {
                            root.open_empty_session(None, window, cx);
                        }))
                        .child(icons::icon(Icon::Plus, 13., theme::ground()))
                        .child("New session"),
                )
                .child(
                    empty_button("empty-projects", false)
                        .on_click(cx.listener(|root, _, _, cx| root.show_projects(cx)))
                        .child("Manage projects"),
                );
        }
        if waiting > 0 {
            actions = actions.child(
                empty_button("empty-next", false)
                    .on_click(cx.listener(|root, _, _, cx| root.next_needing_you(cx)))
                    .child(format!("{waiting} waiting on you"))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::faint())
                            .child("\u{2318}J"),
                    ),
            );
        }
        empty_card(title, body, actions, caption)
    }
}

/// What the empty pane says of the listed sessions.
pub(super) struct Facts {
    pub(super) waiting: usize,
    pub(super) start: Option<(String, String, String)>,
}

/// A button of the empty state: dark when primary, outlined otherwise.
fn empty_button(id: &'static str, primary: bool) -> gpui::Stateful<Div> {
    clickable(id)
        .h(px(30.))
        .px_3p5()
        .flex()
        .items_center()
        .gap_1p5()
        .rounded(px(8.))
        .text_size(px(13.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .when(primary, |b| {
            b.bg(theme::text())
                .text_color(theme::ground())
                .hover(|b| b.opacity(0.9))
        })
        .when(!primary, |b| {
            b.border_1()
                .border_color(theme::border())
                .bg(theme::raised())
                .text_color(theme::text())
                .hover(|b| b.bg(theme::hover()))
        })
}

/// The empty state's centered card: an icon tile, a title, a line of
/// guidance, the actions, and where a new session would start.
fn empty_card(title: &str, body: &str, actions: Div, caption: Option<String>) -> AnyElement {
    // the cached view lays this out as a block, where flex_1 means
    // nothing: without a full size the card hugs the pane's left edge.
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .max_w(px(360.))
                .flex()
                .flex_col()
                .items_center()
                .text_center()
                .child(
                    div()
                        .size(px(40.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(10.))
                        .bg(theme::hover())
                        .child(icons::icon(Icon::MessageSquarePlus, 18., theme::muted())),
                )
                .child(
                    div()
                        .mt_4()
                        .text_size(px(14.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme::text())
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .mt_1p5()
                        .text_size(px(13.))
                        .line_height(gpui::relative(1.5))
                        .text_color(theme::muted())
                        .child(body.to_string()),
                )
                .child(div().mt_5().child(actions))
                .children(caption.map(|c| {
                    div()
                        .mt_2()
                        .text_size(px(12.))
                        .text_color(theme::faint())
                        .child(c)
                })),
        )
        .into_any_element()
}
