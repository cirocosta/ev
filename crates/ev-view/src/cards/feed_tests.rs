//! alignment checks use real elements at the narrow reading width.
use super::*;
use gpui::{Context, Render, TestAppContext, Window};

struct PlanPreview(Entity<SessionView>);

impl Render for PlanPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let plan: Plan = serde_json::from_value(serde_json::json!({
            "title":"Refine the session feed", "goal":"A quiet, readable activity column.",
            "steps":[{"text":"Keep wrapped step text aligned with its title, even at a narrow width.","status":"in_progress"}]
        })).unwrap();
        div().w(px(360.)).child(super::plan(
            0,
            Key {
                entry: 0,
                item: 0,
                call: None,
            },
            &plan,
            true,
            &|_, step| step.into_any_element(),
            &self.0,
        ))
    }
}

#[gpui::test]
fn plan_steps_use_one_nested_level_below_the_title(cx: &mut TestAppContext) {
    let view = cx.new(|cx| {
        let (_, rx) = async_channel::unbounded();
        SessionView::with_feed(
            "test".into(),
            "test".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    let (_, cx) = cx.add_window_view(|_, _| PlanPreview(view));
    cx.update(|window, cx| window.draw(cx).clear());
    let title = cx.debug_bounds("activity-title").unwrap();
    let step = cx.debug_bounds("plan-step-text").unwrap();
    assert_eq!(step.left() - title.left(), px(MARK_WIDTH));
    assert!(
        step.size.height > px(20.),
        "the step must wrap at this width"
    );
    assert!(step.right() <= px(360.));
}

#[test]
fn mark_capture_does_not_retain_unobserved_renders() {
    take_rendered_marks();
    mark(&Status::Done, Icon::CircleDot);
    assert_eq!(take_rendered_marks(), []);
    capture_rendered_marks();
    mark(&Status::Done, Icon::CircleDot);
    assert_eq!(
        take_rendered_marks(),
        vec![(Icon::CircleDot, Icon::CircleDot, theme::faint().into())]
    );
    mark(&Status::Done, Icon::ChartGantt);
    assert_eq!(take_rendered_marks(), []);
    take_jira_label_colors();
    record_jira_label_color(theme::muted());
    assert_eq!(take_jira_label_colors(), []);
    capture_jira_label_colors();
    record_jira_label_color(theme::danger());
    assert_eq!(take_jira_label_colors(), vec![theme::danger().into()]);
    record_jira_label_color(theme::muted());
    assert_eq!(take_jira_label_colors(), []);
}

#[test]
fn shared_tool_marks_keep_semantic_status_colors() {
    for appearance in [gpui::WindowAppearance::Light, gpui::WindowAppearance::Dark] {
        theme::set_appearance(appearance);
        for name in ["read_file", "edit_file", "write_file", "shell", "subagent"] {
            for (status, color) in [
                (Status::Done, theme::faint()),
                (Status::Running, theme::accent()),
                (Status::Failed("synthetic failure".into()), theme::danger()),
            ] {
                let mut icon = mark(&status, tool_icon(name));
                assert_eq!(
                    icon.style().text.as_ref().unwrap().color,
                    Some(color.into())
                );
            }
        }
        for icon in [Icon::ChartGantt, Icon::CircleDot] {
            for (status, color) in [
                (Status::Done, theme::faint()),
                (Status::Running, theme::accent()),
                (Status::Failed("synthetic failure".into()), theme::danger()),
            ] {
                assert_eq!(
                    mark(&status, icon).style().text.as_ref().unwrap().color,
                    Some(color.into())
                );
            }
        }
        assert_ne!(theme::muted(), theme::danger());
        assert_ne!(theme::muted(), theme::added());
        assert_ne!(theme::muted(), theme::removed());
    }
    theme::set_appearance(gpui::WindowAppearance::Light);
}
