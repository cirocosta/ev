//! Deterministic synthetic memory sidebar; no server or stored memories are read.

use ev_client::{Client, Endpoint, MemoryList};
use ev_protocol::{Fact, LEVEL_MACHINE, LEVEL_PROJECT, LEVEL_SESSION, MemoryUse};
use gpui::{
    Application, Bounds, Context, Entity, IntoElement, ParentElement, Render, Styled,
    TitlebarOptions, Window, WindowBounds, WindowOptions, div, point, prelude::*, px, size,
};

use super::{MemoryPanel, Scope};
use crate::theme;

const PROJECT: &str = "github.com/cirocosta/ev";

pub(crate) fn open() {
    Application::new()
        .with_assets(crate::icons::Assets)
        .run(|cx| {
            crate::setup(cx);
            crate::layout::init(cx);
            crate::shortcuts::init(cx);
            cx.on_action(|_: &crate::Quit, cx| cx.quit());
            cx.set_menus(vec![gpui::Menu {
                name: "Synthetic memory sidebar".into(),
                items: vec![gpui::MenuItem::action("Quit", crate::Quit)],
            }]);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                        None,
                        size(px(900.), px(700.)),
                        cx,
                    ))),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Synthetic memory sidebar study".into()),
                        appears_transparent: true,
                        traffic_light_position: Some(point(px(16.), px(16.))),
                    }),
                    window_min_size: Some(size(px(760.), px(620.))),
                    ..Default::default()
                },
                |window, cx| {
                    theme::set_appearance(window.appearance());
                    window
                        .observe_window_appearance(|window, _| {
                            theme::set_appearance(window.appearance());
                            window.refresh();
                        })
                        .detach();
                    cx.new(Host::new)
                },
            )
            .expect("open synthetic memory sidebar");
            cx.activate(true);
        });
}

struct Host {
    panel: Entity<MemoryPanel>,
}

impl Host {
    fn new(cx: &mut Context<Self>) -> Self {
        let panel = cx.new(|cx| {
            // /dev/null cannot contain a socket, even if a control is activated.
            let client = Client::new(
                Endpoint::Socket("/dev/null/ev-synthetic-memory.sock".into()),
                "synthetic-memory-demo",
            );
            let mut panel = MemoryPanel::detached(client, Scope::Session("synthetic".into()));
            let (list, uses) = fixture();
            // Install the current versions first so set_uses never asks for a refresh.
            panel.set_list(list, Vec::new());
            panel.set_uses(&uses, cx);
            panel
        });
        Self { panel }
    }
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::ground())
            .font_family(theme::SANS)
            .text_color(theme::text())
            .text_sm()
            .child(
                div()
                    .h(px(48.))
                    .flex_none()
                    .pl(px(100.))
                    .flex()
                    .items_center()
                    .text_color(theme::muted())
                    .child("Synthetic memory sidebar study"),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .flex_1()
                            .p_8()
                            .child("Synthetic memory sidebar study")
                            .child(div().mt_3().text_color(theme::muted()).child(
                                "Example facts only. No server or real memories are loaded.",
                            )),
                    )
                    .child(
                        div()
                            .w(px(360.))
                            .h_full()
                            .flex_none()
                            .id("synthetic-memory-sidebar")
                            .overflow_y_scroll()
                            .bg(theme::panel())
                            .border_l_1()
                            .border_color(theme::border())
                            .px_5()
                            .py_4()
                            .child(
                                div()
                                    .h(px(24.))
                                    .flex()
                                    .items_center()
                                    .text_xs()
                                    .text_color(theme::muted())
                                    .child("Memory")
                                    .child(div().ml_1p5().text_color(theme::faint()).child("21")),
                            )
                            .child(self.panel.clone()),
                    ),
            )
    }
}

fn fixture() -> (MemoryList, Vec<MemoryUse>) {
    let groups: &[(&str, &str, &[&str])] = &[
        (
            LEVEL_PROJECT,
            PROJECT,
            &[
                "Synthetic example: keep sidebar facts short and readable.",
                "Synthetic example: use the theme's shared foreground and fonts.",
                "Synthetic example: group project notes before machine notes.",
                "Synthetic example: show extra facts only when requested.",
                "Synthetic example: keep panel controls aligned with headings.",
                "Synthetic example: render memory details as ordinary prose.",
                "Synthetic example: use stable fixtures for screenshot reviews.",
                "Synthetic example: run formatting before reviewing a build.",
                "Synthetic example: check native layout at narrow widths.",
                "Synthetic example: keep network work outside rendering.",
                "Synthetic example: prefer focused tests for UI state changes.",
                "Synthetic example: label demonstration data clearly.",
            ],
        ),
        (
            LEVEL_MACHINE,
            "synthetic-machine",
            &[
                "Synthetic example: use a private build directory.",
                "Synthetic example: keep screenshot windows at a fixed size.",
                "Synthetic example: use the native system appearance.",
                "Synthetic example: close unused demo windows.",
                "Synthetic example: avoid changing shared server state.",
                "Synthetic example: run visual checks on a quiet desktop.",
                "Synthetic example: keep test sockets in scratch space.",
            ],
        ),
        (
            LEVEL_SESSION,
            "synthetic",
            &[
                "Synthetic example: review the collapsed group controls.",
                "Synthetic example: this session is a local sidebar study.",
            ],
        ),
    ];
    let facts: Vec<Fact> = groups
        .iter()
        .flat_map(|(level, scope, texts)| {
            texts.iter().enumerate().map(move |(index, text)| Fact {
                id: format!("synthetic-{level}-{index:02}"),
                level: (*level).into(),
                scope: (*scope).into(),
                text: (*text).into(),
                ..Fact::default()
            })
        })
        .collect();
    let uses = facts
        .iter()
        .map(|fact| MemoryUse {
            fact: fact.clone(),
            recalled: Some((0, 0)),
            written: None,
            action: String::new(),
        })
        .collect();
    (
        MemoryList {
            facts,
            project: PROJECT.into(),
            machine: "synthetic-machine".into(),
            ..MemoryList::default()
        },
        uses,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_has_matching_current_versions_and_expected_groups() {
        let (list, uses) = fixture();
        assert_eq!(list.facts.len(), 21);
        for (level, count) in [(LEVEL_PROJECT, 12), (LEVEL_MACHINE, 7), (LEVEL_SESSION, 2)] {
            assert_eq!(
                list.facts.iter().filter(|fact| fact.level == level).count(),
                count
            );
        }
        assert_eq!(uses.len(), list.facts.len());
        for (fact, used) in list.facts.iter().zip(&uses) {
            assert_eq!(fact, &used.fact);
            assert!(fact.text.starts_with("Synthetic example:"));
        }
        assert_eq!(fixture(), fixture());
    }
}
