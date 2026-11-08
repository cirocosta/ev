//! Compact execution controls. Full scope and verdicts live in a bounded reader.

use ev_gui::{Div, Entity, FontWeight, Rgba, Stateful, div, prelude::*, px};
use ev_protocol::{GOAL_AUDITING, GOAL_PAUSED, GOAL_VERIFIED, GOAL_WORKING, Goal};

use crate::cards::clickable;
use crate::icons::{self, Icon};
use crate::session::SessionView;
use crate::{markdown, theme};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stand {
    Working,
    Auditing,
    Verified,
    Paused,
    Cleared,
}

impl Stand {
    pub fn of(goal: &Goal, running: bool) -> Self {
        match goal.status.as_str() {
            GOAL_WORKING | GOAL_AUDITING if !running => Stand::Auditing,
            GOAL_WORKING | GOAL_AUDITING => Stand::Working,
            GOAL_VERIFIED => Stand::Verified,
            GOAL_PAUSED => Stand::Paused,
            _ => Stand::Cleared,
        }
    }

    pub fn active(self) -> bool {
        matches!(self, Stand::Working | Stand::Auditing)
    }

    fn look(self) -> (&'static str, Rgba) {
        match self {
            Stand::Auditing => ("Jev is checking", theme::faint()),
            Stand::Working => ("Working", theme::accent()),
            Stand::Verified => ("Verified", theme::added()),
            Stand::Paused => ("Paused", theme::attention()),
            Stand::Cleared => ("Cleared", theme::faint()),
        }
    }
}

pub fn title(objective: &str) -> String {
    let blocks = markdown::parse(objective);
    let heading = blocks.iter().find_map(|block| match block {
        markdown::Block::Heading(_, inline) if !inline.text.trim().is_empty() => {
            Some(inline.text.trim().to_string())
        }
        _ => None,
    });
    heading.unwrap_or_else(|| {
        let line = objective
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or_default();
        let inline = markdown::inline(line.trim());
        if inline.text.trim().is_empty() {
            "Session goal".into()
        } else {
            inline.text.trim().into()
        }
    })
}

pub fn line(
    goal: &Goal,
    running: bool,
    compact: bool,
    accepted: Option<&ev_protocol::PlanImplementation>,
    menu: bool,
    view: &Entity<SessionView>,
) -> Div {
    let (word, color) = Stand::of(goal, running).look();
    let stand = Stand::of(goal, running);
    let head = div()
        .flex()
        .items_center()
        .gap_2()
        .min_w_0()
        .h(px(22.))
        .text_size(px(12.))
        .child(icons::icon(Icon::Target, 13., color))
        .child(
            div()
                .flex_none()
                .text_color(color)
                .font_weight(FontWeight::MEDIUM)
                .child(word),
        )
        .when(!compact, |head| {
            head.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(theme::faint())
                    .child(format!("Turn {} of {}", goal.used, goal.budget)),
            )
        })
        .child(div().flex_1())
        .when(stand.active() || stand == Stand::Paused, |head| {
            let (action, label) = if stand == Stand::Paused {
                ("resume", "Resume")
            } else {
                ("pause", "Pause")
            };
            head.child(action_button(action, label, view))
        })
        .child(
            div()
                .relative()
                .child(action_button("menu", "...", view))
                .when(menu, |button| {
                    button.child(ev_gui::deferred(menu_panel(
                        view,
                        stand.active() || stand == Stand::Paused,
                        accepted.is_some(),
                    )))
                }),
        );
    let body = div()
        .debug_selector(|| "session-goal-column".into())
        .w_full()
        .min_w_0()
        .max_w(px(theme::READING_MEASURE))
        .px_3()
        .py_2()
        .flex()
        .flex_col()
        .gap_1()
        .rounded(px(9.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::raised())
        .child(head)
        .child(objective_title(&goal.objective, compact))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .h(px(20.))
                .child(action_button(
                    "view",
                    if accepted.is_some() {
                        "View accepted plan"
                    } else {
                        "View goal"
                    },
                    view,
                ))
                .when(
                    accepted.is_some_and(|plan| plan.content != goal.objective),
                    |row| {
                        row.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(theme::attention())
                                .child("Scope changed"),
                        )
                    },
                ),
        );
    div()
        .px(px(theme::READING_INSET))
        .pt_2()
        .pb_1()
        .flex()
        .flex_none()
        .justify_center()
        .child(body)
}

fn objective_title(objective: &str, compact: bool) -> Div {
    div()
        .text_size(px(13.))
        .line_height(px(18.))
        .max_h(px(if compact { 18. } else { 36. }))
        .overflow_hidden()
        .line_clamp(if compact { 1 } else { 2 })
        .child(title(objective))
}

fn menu_panel(view: &Entity<SessionView>, can_edit: bool, accepted: bool) -> Div {
    let close = view.clone();
    div()
        .absolute()
        .top(px(26.))
        .right_0()
        .w(px(202.))
        .py_1()
        .flex()
        .flex_col()
        .rounded(px(8.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::raised())
        .shadow_md()
        .on_mouse_down_out(move |_, window, cx| {
            close.update(cx, |view, cx| view.goal_action("dismiss-menu", window, cx));
        })
        .child(action_button("history", "Verification history", view))
        .child(action_button("current", "View current goal", view))
        .when(accepted, |menu| {
            menu.child(action_button("draft", "Open plan draft", view))
        })
        .when(can_edit, |menu| {
            menu.child(action_button("edit", "Edit goal", view))
        })
        .child(action_button("clear", "Clear goal", view))
}

pub fn action_button(
    action: &'static str,
    label: &'static str,
    view: &Entity<SessionView>,
) -> Stateful<Div> {
    let view = view.clone();
    clickable(ev_gui::ElementId::Name(format!("goal/{action}").into()))
        .debug_selector(move || format!("goal-{action}"))
        .h(px(22.))
        .px_2()
        .flex_none()
        .flex()
        .items_center()
        .rounded(px(5.))
        .text_size(px(12.))
        .text_color(theme::muted())
        .hover(|b| b.bg(theme::hover()).text_color(theme::text()))
        .on_click(move |_, window, cx| {
            view.update(cx, |view, cx| view.goal_action(action, window, cx));
        })
        .child(label)
}

#[cfg(test)]
mod tests {
    #[test]
    fn display_title_does_not_include_markdown_or_the_document_body() {
        assert_eq!(
            super::title("\n# Fix **the cursor**\n\n## Scope\nMany details"),
            "Fix the cursor"
        );
        assert_eq!(
            super::title("Use `existing` paths\nMore details"),
            "Use existing paths"
        );
        assert_eq!(super::title("\n\n"), "Session goal");
    }
}
