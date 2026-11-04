use super::*;
use ev_gui::{Entity, Modifiers, TestAppContext, VisualTestContext};

fn setup(cx: &mut TestAppContext) -> (Entity<SessionView>, &mut VisualTestContext) {
    super::super::exploring::tests::session(cx)
}

fn menu(view: &Entity<SessionView>, cx: &mut VisualTestContext, skill: bool, directory: bool) {
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let mut origin = Target::for_explorer_test(view);
            if !skill {
                origin.skill = None;
            }
            view.exploring.files = true;
            view.exploring.origin = Some(origin);
            view.show_entry_menu(
                "folder/note.txt".into(),
                directory,
                false,
                ev_gui::point(px(100.), px(100.)),
                cx,
            );
            view.exploring.focus.focus(window);
        });
    });
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    cx.run_until_parked();
    let bounds = cx.debug_bounds(selector).expect(selector);
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

#[ev_gui::test]
fn copy_uses_captured_remote_workspace_and_skill_root(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx);
    for (skill, expected) in [
        (false, "/remote/workspace/folder/note.txt"),
        (true, "/skills/test/folder/note.txt"),
    ] {
        menu(&view, cx, skill, false);
        click(cx, "entry-copy");
        cx.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some(expected)
            );
        });
        assert!(cx.debug_bounds("entry-menu").is_none());
    }
}
