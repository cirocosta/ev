//! The main pane with no session open: what to do next, in a calm
//! centered card.

use gpui::{AnyElement, Context, Div, ParentElement, Styled, div, prelude::*, px};

use super::Root;
use super::listing::{Entry, Keys, archived, entries, project_name};
use crate::cards::button;
use crate::icons::{self, Icon};
use crate::theme;

impl Root {
    /// The newest live project whose Auto choice can start a session, as
    /// its key, machine and directory.
    pub(super) fn start_of(&self, all: &[Entry], keys: &Keys) -> Option<(String, String, String)> {
        all.iter()
            .filter(|e| !archived(e.1) && !e.1.general)
            .find_map(|e| {
                let key = keys.of(e.1);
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
                "Start a session in a directory or project on any machine of the cluster.",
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
        let mut actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                button("empty-general", true)
                    .child("Start without a project")
                    .on_click(cx.listener(|root, _, _, cx| root.start_general(None, cx))),
            )
            .child(
                button("empty-directory", false)
                    .child("New directory session")
                    .on_click(cx.listener(|root, _, _, cx| root.show_directory(cx))),
            );
        let mut caption = None;
        if let Some((key, machine, cwd)) = start {
            caption = Some(format!("in {} on {machine}", project_name(&key)));
            actions = actions.child(
                button("empty-new", false)
                    .on_click(cx.listener(move |root, _, _, cx| {
                        root.start_project(&key, Some(&machine), cwd.clone(), cx);
                    }))
                    .child("New session"),
            );
        }
        if waiting > 0 {
            actions = actions.child(
                button("empty-next", false)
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

/// The empty state's centered card: an icon tile, a title, a line of
/// guidance, the actions, and where a new session would start.
fn empty_card(
    title: &'static str,
    body: &'static str,
    actions: Div,
    caption: Option<String>,
) -> AnyElement {
    // the cached view lays this out as a block, where flex_1 means
    // nothing: without a full size the card hugs the pane's left edge.
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        // no bar shows here, but the window still moves from its row.
        .child(
            crate::cards::drag_region("empty-bar")
                .absolute()
                .top_0()
                .left_0()
                .w_full()
                .h(px(theme::BAR))
                .debug_selector(|| "empty-bar".into()),
        )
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
                        .child(title),
                )
                .child(
                    div()
                        .mt_1p5()
                        .text_size(px(13.))
                        .line_height(gpui::relative(1.5))
                        .text_color(theme::muted())
                        .child(body),
                )
                .child(actions.mt_5())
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
