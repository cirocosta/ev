//! The main pane with no session open: a quiet place to start or resume.

use ev_gui::{AnyElement, Context, Div, ParentElement, Styled, div, prelude::*, px};

use super::Root;
use super::listing::{Entry, archived, entries, project_name};
use crate::cards::{button, clickable};
use crate::icons::{self, Icon};
use crate::theme;

impl Root {
    /// The newest live project whose Auto choice can start a session, as
    /// its key, machine and directory.
    pub(super) fn start_of(&self, all: &[Entry]) -> Option<(String, String, String)> {
        // this runs on every frame of the empty pane: look each project up
        // once, in one key buffer, rather than formatting a key per session.
        let mut seen = rustc_hash::FxHashSet::default();
        let mut key = String::new();
        all.iter()
            // a subagent's workspace is not where the reader works (#323).
            // nor is a general chat's private folder.
            .filter(|e| !archived(e.1) && e.1.parent.is_none())
            .filter_map(|e| e.1.project_id.as_deref().filter(|id| !id.is_empty()))
            .filter(|id| seen.insert(*id))
            .find_map(|id| {
                key.clear();
                key.push_str(super::listing::PROJECT_PREFIX);
                key.push_str(id);
                let choice = self.placements.projects.get(key.as_str())?.auto()?;
                Some((key.clone(), choice.machine.clone(), String::new()))
            })
            .or_else(|| {
                let mut keys: Vec<_> = self
                    .placements
                    .projects
                    .keys()
                    .filter(|key| key.starts_with(super::listing::PROJECT_PREFIX))
                    .collect();
                keys.sort();
                keys.into_iter().find_map(|key| {
                    let choice = self.placements.projects.get(key)?.auto()?;
                    Some((key.clone(), choice.machine.clone(), String::new()))
                })
            })
    }

    pub(super) fn empty_state(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let facts = self
            .facts
            .borrow()
            .as_ref()
            .filter(|(inputs, _)| *inputs == self.side_inputs())
            .map(|(_, facts)| facts.clone());
        if let Some((title, body, detail)) = self.server_recovery() {
            let recovery = div()
                .debug_selector(|| "empty-recovery".into())
                .w_full()
                .text_xs()
                .text_color(theme::muted())
                .child(detail);
            return empty_card(title, body, recovery);
        }
        // the sidebar already collected the facts when it drew first.
        let all = if facts.is_some() {
            Vec::new()
        } else {
            self.machines
                .as_ref()
                .map(|m| entries(m))
                .unwrap_or_default()
        };
        let any = self.machines.as_ref().is_ok_and(|machines| {
            machines
                .iter()
                .any(|m| m.sessions.as_deref().is_ok_and(|s| !s.is_empty()))
        });
        let (title, body) = if any {
            (
                "Ready when you are",
                "Open a session from the sidebar, or start something new.",
            )
        } else {
            (
                "Start your first session",
                "Choose a directory or project to work in.",
            )
        };
        let Facts { waiting, start } = match facts {
            Some(facts) => facts,
            None => Facts {
                waiting: self.needing(&all),
                start: self.start_of(&all),
            },
        };
        let actions = Self::empty_actions(start, waiting, cx);
        empty_card(title, body, actions)
    }

    fn server_recovery(&self) -> Option<(&'static str, &'static str, String)> {
        match &self.machines {
            Err(why) => Some((
                "Cannot reach ev",
                "Start ev serve on this machine, or check the server below. This window retries automatically.",
                why.clone(),
            )),
            Ok(machines) if machines.is_empty() => Some((
                "Looking for ev servers",
                "This window discovers servers automatically. To start one on this machine, run ev serve in a terminal.",
                "Session creation appears when a server is reachable.".into(),
            )),
            Ok(machines)
                if !machines
                    .iter()
                    .any(|m| m.stale.is_none() && m.sessions.is_ok()) =>
            {
                let details = machines
                    .iter()
                    .filter_map(|m| {
                        let why = m.stale.as_ref().or_else(|| m.sessions.as_deref().err())?;
                        Some(format!("{}: {why}", m.server.machine))
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                Some((
                    "Servers are unavailable",
                    "Check ev serve on the executing machine and its connection. This window retries automatically; previously listed sessions remain in the sidebar.",
                    details,
                ))
            }
            Ok(_) => None,
        }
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
                        .line_height(ev_gui::relative(1.5))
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
                .gap_1p5()
                .text_size(px(13.))
                .text_color(theme::muted())
                .hover(|b| b.text_color(theme::text()))
                // the sidebar's creation rows carry the same mark.
                .child(icons::icon(Icon::Plus, 12., theme::faint()))
        } else {
            button("empty-directory", true)
        };
        actions = actions.child(
            directory
                .debug_selector(|| "empty-directory".into())
                .child("New directory session")
                .on_click(cx.listener(|root, _, _, cx| root.show_new_session(cx))),
        );
        actions = actions.child(
            clickable("empty-general")
                .h(px(30.))
                .flex()
                .items_center()
                .gap_1p5()
                .text_size(px(13.))
                .text_color(theme::muted())
                .hover(|b| b.text_color(theme::text()))
                .child(icons::icon(Icon::Plus, 12., theme::faint()))
                .child("Start without a project")
                .on_click(cx.listener(|root, _, _, cx| root.start_general(None, cx))),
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
#[derive(Clone)]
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
                        .font_weight(ev_gui::FontWeight::MEDIUM)
                        .text_color(theme::text())
                        .debug_selector({
                            let title = title.to_string();
                            move || format!("empty-title/{title}")
                        })
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .mt_2()
                        .text_size(px(13.))
                        .line_height(ev_gui::relative(1.5))
                        .text_color(theme::muted())
                        .child(body.to_string()),
                )
                .child(div().mt_5().w_full().child(actions)),
        )
        .into_any_element()
}
