//! Native visual reference using the production transcript, never a server.

use crate::{cards, icons, session::SessionView, theme};
use ev_gui::{
    App, Application, Bounds, Context, Entity, FontWeight, IntoElement, Menu, MenuItem,
    ParentElement, Render, Styled, TitlebarOptions, Window, WindowBounds, WindowOptions, div,
    prelude::*, px, size,
};

mod scenarios;

pub(crate) fn open() {
    Application::new()
        .with_assets(icons::Assets)
        .run(|cx: &mut App| {
            crate::setup_fonts(cx);
            cx.set_global(crate::layout::Panes::default());
            cx.on_action(|_: &crate::Quit, cx| cx.quit());
            init_menu(cx);
            let bounds = Bounds::centered(None, size(px(1180.), px(860.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("EV feed showcase - synthetic data".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                |window, cx| {
                    theme::set_dark(matches!(
                        window.appearance(),
                        ev_gui::WindowAppearance::Dark | ev_gui::WindowAppearance::VibrantDark
                    ));
                    cx.new(Showcase::new)
                },
            )
            .expect("open feed showcase");
            cx.activate(true);
        });
}

fn init_menu(cx: &mut App) {
    cx.bind_keys([ev_gui::KeyBinding::new("cmd-q", crate::Quit, None)]);
    cx.set_menus(vec![Menu {
        name: "Feed showcase".into(),
        items: vec![MenuItem::action("Quit showcase", crate::Quit)],
    }]);
}

struct Showcase {
    session: Entity<SessionView>,
    scenario: usize,
    semantic: bool,
    dark: bool,
    width: u16,
    expanded: bool,
}

impl Showcase {
    fn new(cx: &mut Context<Self>) -> Self {
        let events = scenarios::events(0);
        Self {
            session: cx.new(|cx| SessionView::showcase(&events, cx)),
            scenario: 0,
            semantic: false,
            dark: theme::is_dark(),
            width: 780,
            expanded: false,
        }
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.scenario = index;
        let events = scenarios::events(index);
        self.session = cx.new(|cx| {
            let mut session = SessionView::showcase(&events, cx);
            session.showcase_style(self.semantic, cx);
            session.showcase_expand(self.expanded, cx);
            session
        });
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        theme::set_dark(self.dark);
        self.session
            .update(cx, |session, cx| session.showcase_style(self.semantic, cx));
        cx.notify();
    }
}

impl Render for Showcase {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        theme::set_dark(self.dark);
        let controls = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                cards::button("showcase-colors", false)
                    .child(if self.semantic {
                        "Colors: Semantic experiment"
                    } else {
                        "Colors: Current"
                    })
                    .debug_selector(|| "showcase-colors".into())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.semantic = !this.semantic;
                        this.refresh(cx);
                    })),
            )
            .child(
                cards::button("showcase-theme", false)
                    .child(if self.dark {
                        "Appearance: Dark"
                    } else {
                        "Appearance: Light"
                    })
                    .debug_selector(|| "showcase-theme".into())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dark = !this.dark;
                        this.refresh(cx);
                    })),
            )
            .child(
                cards::button("showcase-width", false)
                    .child(if self.width == 360 {
                        "Feed: 360 px"
                    } else {
                        "Feed: 780 px"
                    })
                    .debug_selector(|| "showcase-width".into())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.width = if this.width == 360 { 780 } else { 360 };
                        this.refresh(cx);
                    })),
            )
            .child(
                cards::button("showcase-expand", false)
                    .child(if self.expanded {
                        "Collapse tools"
                    } else {
                        "Expand tools"
                    })
                    .debug_selector(|| "showcase-expand".into())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.expanded = !this.expanded;
                        this.session
                            .update(cx, |session, cx| session.showcase_expand(this.expanded, cx));
                        cx.notify();
                    })),
            );
        div().size_full().flex().flex_col().bg(theme::ground()).text_color(theme::text()).font_family(theme::SANS).text_size(px(theme::SMALL))
            .child(div().p_4().flex_none().border_b_1().border_color(theme::border())
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("Feed showcase"))
                .child(div().mt_1().mb_3().text_xs().text_color(theme::muted()).child("Synthetic data · no server · file links, approvals and forks are inert · copy and disclosures work"))
                .child(controls))
            .child(div().flex().flex_1().min_h_0()
                .child(div().w(px(210.)).flex_none().p_3().border_r_1().border_color(theme::border()).bg(theme::panel())
                    .children(scenarios::NAMES.iter().enumerate().map(|(index, name)| {
                        cards::row_button(cards::hashed("scenario", index), 32.).w_full().mb_1()
                            .when(index == self.scenario, |row| row.bg(theme::selected()))
                            .debug_selector(move || format!("showcase-scenario-{index}"))
                            .child(*name).on_click(cx.listener(move |this, _, _, cx| this.select(index, cx)))
                    }))
                    .child(div().mt_4().text_xs().text_color(theme::muted()).child("Experiment: neutral actions, primary targets, uniform path color. Status, links and diffs keep their colors."))
                    .child(div().mt_3().text_xs().text_color(theme::muted()).child("Coverage: curated feed families, not every protocol event. No media, child replay, live streaming or answer composer.")))
                .child(div().flex_1().min_w_0().min_h_0().flex().justify_center().px_2()
                    .child(div().w(px(f32::from(self.width))).max_w_full().min_w_0().h_full().flex().flex_col()
                        .debug_selector(|| "showcase-feed".into())
                        .child(self.session.read(cx).showcase_surface()))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_gui::TestAppContext;

    #[ev_gui::test]
    fn controls_reuse_the_production_feed_in_both_palettes(cx: &mut TestAppContext) {
        cx.set_global(crate::layout::Panes::default());
        let (view, cx) = cx.add_window_view(|_, cx| Showcase::new(cx));
        cx.simulate_resize(size(px(1180.), px(860.)));
        for scenario in 0..scenarios::NAMES.len() {
            view.update(cx, |view, cx| {
                view.select(scenario, cx);
                if scenario == 0 {
                    let transcript = ev_protocol::Transcript::from_events(&scenarios::events(0));
                    let target = transcript
                        .entries
                        .iter()
                        .enumerate()
                        .find_map(|(entry, value)| {
                            let ev_protocol::Entry::Turn(turn) = value else {
                                return None;
                            };
                            turn.items
                                .iter()
                                .position(|item| matches!(item, ev_protocol::Item::Tool(_)))
                                .map(|item| (entry, item))
                        })
                        .unwrap();
                    view.session
                        .update(cx, |session, cx| session.reveal(target, cx));
                }
            });
            for semantic in [false, true, false] {
                cards::colors::take_targets();
                view.update(cx, |view, cx| {
                    view.semantic = semantic;
                    view.dark = semantic;
                    view.width = if semantic { 360 } else { 780 };
                    view.refresh(cx);
                });
                cx.run_until_parked();
                cx.update(|window, cx| window.draw(cx).clear());
                cx.update(|window, cx| window.draw(cx).clear());
                if scenario == 0 {
                    let targets = cards::colors::take_targets();
                    assert!(
                        !targets.is_empty(),
                        "production action rows were rendered: scenario={scenario} semantic={semantic}"
                    );
                    assert_eq!(
                        targets.iter().all(|color| *color == theme::text()),
                        semantic
                    );
                }
                assert!(cx.debug_bounds("activity-title").is_some());
                assert!(cx.debug_bounds("showcase-feed").unwrap().size.width > px(0.));
            }
        }
    }
    #[ev_gui::test]
    fn expand_control_opens_process_output(cx: &mut TestAppContext) {
        cx.set_global(crate::layout::Panes::default());
        for scenario in [1, 6] {
            let (view, cx) = cx.add_window_view(|_, cx| Showcase::new(cx));
            cx.simulate_resize(size(px(1180.), px(860.)));
            let transcript = ev_protocol::Transcript::from_events(&scenarios::events(scenario));
            let target = transcript.entries.iter().enumerate().find_map(|(entry, value)| {
                let ev_protocol::Entry::Turn(turn) = value else { return None; };
                turn.items.iter().position(|item| matches!(item, ev_protocol::Item::Tool(tool) if tool.call.name == "shell")).map(|item| (entry, item))
            }).unwrap();
            view.update(cx, |view, cx| {
                view.select(scenario, cx);
                view.session
                    .update(cx, |session, cx| session.reveal(target, cx));
            });
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
            assert!(cx.debug_bounds("process-terminal").is_some());
            assert!(cx.debug_bounds("terminal-output").is_none());
            let expand = cx.debug_bounds("showcase-expand").unwrap();
            cx.simulate_click(expand.center(), ev_gui::Modifiers::default());
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
            assert!(
                cx.debug_bounds("terminal-output").is_some(),
                "expand tools includes process output"
            );
            view.update(cx, |view, cx| {
                view.select(scenario, cx);
                view.session
                    .update(cx, |session, cx| session.reveal(target, cx));
            });
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
            assert!(
                cx.debug_bounds("terminal-output").is_some(),
                "new terminals respect the host expansion"
            );
        }
    }
    #[ev_gui::test]
    fn expanded_jira_fixture_draws_issue_metadata(cx: &mut TestAppContext) {
        cx.set_global(crate::layout::Panes::default());
        let (view, cx) = cx.add_window_view(|_, cx| Showcase::new(cx));
        cx.simulate_resize(size(px(1180.), px(860.)));
        let transcript = ev_protocol::Transcript::from_events(&scenarios::events(2));
        let target = transcript
            .entries
            .iter()
            .enumerate()
            .find_map(|(entry, value)| {
                let ev_protocol::Entry::Turn(turn) = value else {
                    return None;
                };
                turn.items
                    .iter()
                    .position(|item| {
                        matches!(item,
                ev_protocol::Item::Tool(tool) if tool.call.name == "mcp__atlassian__getJiraIssue")
                    })
                    .map(|item| (entry, item))
            })
            .unwrap();
        view.update(cx, |view, cx| {
            view.select(2, cx);
            view.session.update(cx, |session, cx| {
                session.showcase_expand(true, cx);
                session.reveal(target, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("mcp-issue-title").is_some());
        assert!(cx.debug_bounds("mcp-issue-metadata").is_some());
        let description = cx
            .debug_bounds("mcp-section-0")
            .expect("issue description disclosure");
        cx.simulate_click(description.center(), ev_gui::Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("mcp-section-text-0").is_some());
    }

    #[ev_gui::test]
    fn showcase_quit_shortcut_dispatches_once(cx: &mut TestAppContext) {
        use std::{cell::Cell, rc::Rc};

        cx.set_global(crate::layout::Panes::default());
        let (_, cx) = cx.add_window_view(|_, cx| Showcase::new(cx));
        let quits = Rc::new(Cell::new(0));
        let observed = quits.clone();
        cx.update(|window, cx| {
            init_menu(cx);
            cx.on_action(move |_: &crate::Quit, _| observed.set(observed.get() + 1));
            window.activate_window();
        });
        cx.simulate_keystrokes("cmd-q");
        assert_eq!(quits.get(), 1);
    }
}
