use super::*;
use ev_gui::{Context, Render, TestAppContext, Window};

struct Label(&'static str);
impl Render for Label {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(360.)).child(call_text(
            self.0,
            "Read",
            "src/a-long-directory/main.rs:40".into(),
            theme::muted(),
        ))
    }
}

#[ev_gui::test]
fn read_action_precedes_the_clickable_file_location(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| Label("read_file"));
    cx.update(|window, cx| window.draw(cx).clear());
    let action = cx
        .debug_bounds("activity-action")
        .expect("read has an action");
    let path = cx.debug_bounds("file-path").unwrap();
    assert!(action.size.width > px(0.));
    assert!(action.right() <= path.left());
}
