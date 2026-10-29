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
