//! The main pane with no session open: a quiet place to start or resume.

use gpui::{AnyElement, Context, Div, ParentElement, Styled, div, prelude::*, px};

use super::Root;
use super::listing::{Entry, Keys, archived, entries, project_name};
use crate::cards::{button, clickable};
use crate::icons::{self, Icon};
use crate::theme;

impl Root {
    /// The newest live project whose Auto choice can start a session, as
    /// its key, machine and directory.
    pub(super) fn start_of(&self, all: &[Entry], keys: &Keys) -> Option<(String, String, String)> {
        all.iter()
            .filter(|e| !archived(e.1))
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

    pub(super) fn empty_state(&mut self, cx: &mut Context<Self>) -> AnyElement {
        // the sidebar already collected the facts when it drew first.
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
                "Start your first session",
                "Choose a directory or project to work in.",
            ),
            Ok(_) => (
                "Ready when you are",
                "Open a session from the sidebar, or start something new.",
            ),
        };
        let Facts { waiting, start } = match self.facts.borrow_mut().take() {
            Some(facts) => facts,
            None => Facts {
                waiting: self.needing(&all),
                start: self.start_of(&all, &Keys::new(&all)),
            },
        };
        let actions = Self::empty_actions(start, waiting, cx);
        empty_card(title, body, actions)
    }

    fn empty_actions(
        start: Option<(String, String, String)>,
        waiting: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let has_project = start.is_some();
        let mut actions = div().w_full().flex().flex_col().items_start();
        if let Some((key, machine, cwd)) = start {
            let destination = format!("{} on {machine}", project_name(&key));
            actions = actions
                .child(
                    button("empty-new", true)
                        .debug_selector(|| "empty-new".into())
                        .on_click(cx.listener(move |root, _, _, cx| {
                            root.start_project(&key, Some(&machine), cwd.clone(), cx);
                        }))
                        .child(icons::icon(Icon::Plus, 13., theme::ground()))
                        .child("New session"),
                )
                .child(
                    div()
                        .mt_2()
                        .w_full()
                        .text_size(px(12.))
                        .line_height(gpui::relative(1.5))
                        .text_color(theme::muted())
                        .debug_selector(|| "empty-destination".into())
                        .child(destination),
                );
        }
        let directory = if has_project {
            clickable("empty-directory")
                .mt_3()
                .h(px(30.))
                .flex()
                .items_center()
                .text_size(px(13.))
                .text_color(theme::muted())
                .hover(|b| b.text_color(theme::text()))
        } else {
            button("empty-directory", true)
        };
        actions = actions.child(
            directory
                .debug_selector(|| "empty-directory".into())
                .child("New directory session")
                .on_click(cx.listener(|root, _, _, cx| root.show_directory(cx))),
        );
        if waiting > 0 {
            actions = actions.child(
                div()
                    .mt_5()
                    .pt_3()
                    .w_full()
                    .border_t_1()
                    .border_color(theme::border())
                    .child(
                        clickable("empty-next")
                            .w_full()
                            .py_2()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .rounded_md()
                            .text_size(px(12.))
                            .text_color(theme::text())
                            .hover(|b| b.bg(theme::hover()))
                            .debug_selector(|| "empty-next".into())
                            .on_click(cx.listener(|root, _, _, cx| root.next_needing_you(cx)))
                            .child(format!("{waiting} waiting on you"))
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(theme::muted())
                                    .child("\u{2318}J"),
                            ),
                    ),
            );
        }
        actions
    }
}

/// What the empty pane says of the listed sessions.
pub(super) struct Facts {
    pub(super) waiting: usize,
    pub(super) start: Option<(String, String, String)>,
}

fn empty_card(title: &str, body: &str, actions: Div) -> AnyElement {
    // the cached view is a block, so it needs an explicit full size.
    div()
        .size_full()
        .p_6()
        .flex()
        .items_center()
        .justify_center()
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
                .w_full()
                .max_w(px(320.))
                .min_w_0()
                .flex()
                .flex_col()
                .items_start()
                .child(icons::icon(Icon::MessageSquarePlus, 24., theme::muted()))
                .child(
                    div()
                        .mt_4()
                        .text_size(px(20.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme::text())
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .mt_2()
                        .text_size(px(13.))
                        .line_height(gpui::relative(1.5))
                        .text_color(theme::muted())
                        .child(body.to_string()),
                )
                .child(div().mt_5().w_full().child(actions)),
        )
        .into_any_element()
}
