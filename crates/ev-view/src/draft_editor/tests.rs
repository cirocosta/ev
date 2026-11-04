use super::*;
use crate::editor::{EditDraft, EditorEvent};
use ev_gui::{EntityInputHandler, Focusable, TestAppContext, VisualTestContext};

struct Harness {
    source: Entity<Editor>,
    surface: Option<Surface>,
    refocus: bool,
    _events: Subscription,
}
impl Harness {
    fn new(text: &str, cx: &mut Context<Self>) -> Self {
        let source = cx.new(|cx| {
            let mut source = Editor::new("Message", cx).composer();
            source.set_text(text, cx);
            source
        });
        let events = cx.subscribe(&source, |this: &mut Self, _, event, cx| {
            if *event == EditorEvent::EditDraft && this.surface.is_none() {
                this.surface = Surface::open(&this.source, cx, |this, cx| {
                    this.surface = None;
                    this.refocus = true;
                    cx.notify();
                });
                cx.notify();
            }
        });
        Self {
            source,
            surface: None,
            refocus: true,
            _events: events,
        }
    }
}
impl Render for Harness {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.refocus) {
            self.source.focus_handle(cx).focus(window);
        }
        let feed = div()
            .size_full()
            .child("The conversation stays visible")
            .into_any_element();
        match &self.surface {
            Some(surface) => surface.split(feed, cx),
            None => div()
                .size_full()
                .flex()
                .flex_col()
                .child(div().flex_1().child(feed))
                .child(self.source.clone())
                .into_any_element(),
        }
    }
}
fn setup<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
) -> (Entity<Harness>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        cx.bind_keys(crate::editor::bindings());
        cx.bind_keys(crate::file_editor::bindings());
        cx.bind_keys(bindings());
        cx.bind_keys([KeyBinding::new(
            "ctrl-g",
            EditDraft,
            Some("Editor && Composer"),
        )]);
    });
    let (owner, cx) = cx.add_window_view(|_, cx| Harness::new(text, cx));
    cx.simulate_keystrokes("ctrl-g");
    (owner, cx)
}
fn draft(owner: &Entity<Harness>, cx: &VisualTestContext) -> Entity<DraftEditor> {
    owner.read_with(cx, |owner, _| owner.surface.as_ref().unwrap().view.clone())
}
fn text(owner: &Entity<Harness>, cx: &VisualTestContext) -> String {
    owner.read_with(cx, |owner, cx| owner.source.read(cx).text().to_owned())
}

#[ev_gui::test]
fn exact_roundtrip_never_submits_or_opens_a_window(cx: &mut TestAppContext) {
    for original in ["", " \t\n", " first\r\n\t世界 😀 e\u{301}  \r\n"] {
        let (owner, cx) = setup(cx, original);
        let events = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|_, cx| {
            let events = events.clone();
            let source = owner.read(cx).source.clone();
            cx.subscribe(&source, move |_, event, _| {
                if matches!(event, EditorEvent::Send | EditorEvent::Queue) {
                    events.set(events.get() + 1);
                }
            })
            .detach();
        });
        draft(&owner, cx).read_with(cx, |view, cx| {
            assert_eq!(view.editor.read(cx).text(), original);
        });
        cx.simulate_keystrokes("cmd-enter");
        assert_eq!(text(&owner, cx), original);
        assert_eq!(events.get(), 0);
        owner.read_with(cx, |owner, _| assert!(owner.surface.is_none()));
    }
}

#[ev_gui::test]
fn save_stays_open_and_discard_keeps_last_save(cx: &mut TestAppContext) {
    let (owner, cx) = setup(cx, "original");
    cx.simulate_input("$a saved");
    cx.simulate_keystrokes("cmd-s");
    assert_eq!(text(&owner, cx), "original saved");
    owner.read_with(cx, |owner, cx| {
        assert!(!owner.surface.as_ref().unwrap().dirty(cx));
    });
    cx.simulate_input(" unsaved");
    cx.simulate_keystrokes("cmd-w");
    draft(&owner, cx).read_with(cx, |draft, _| assert!(draft.confirming));
    draft(&owner, cx).update(cx, |_, cx| cx.emit(DraftEvent::Closed));
    assert_eq!(text(&owner, cx), "original saved");
}

#[ev_gui::test]
fn stale_save_preserves_both_drafts(cx: &mut TestAppContext) {
    let (owner, cx) = setup(cx, "original");
    cx.simulate_input("$a edited");
    owner.update(cx, |owner, cx| {
        owner
            .source
            .update(cx, |source, cx| source.set_text("newer", cx));
    });
    cx.simulate_keystrokes("cmd-enter");
    assert_eq!(text(&owner, cx), "newer");
    draft(&owner, cx).read_with(cx, |draft, cx| {
        assert_eq!(draft.editor.read(cx).text(), "original edited");
        assert!(draft.error.as_ref().unwrap().contains("composer changed"));
    });
}

#[ev_gui::test]
fn composing_text_must_commit_before_save_and_close(cx: &mut TestAppContext) {
    let (owner, cx) = setup(cx, "draft");
    let view = draft(&owner, cx);
    cx.update(|window, cx| {
        view.update(cx, |draft, cx| {
            draft.editor.update(cx, |editor, cx| {
                editor.replace_and_mark_text_in_range(Some(0..0), "に", Some(0..1), window, cx);
            });
        });
    });
    cx.simulate_keystrokes("cmd-enter");
    assert_eq!(text(&owner, cx), "draft");
    cx.update(|window, cx| {
        view.update(cx, |draft, cx| {
            draft
                .editor
                .update(cx, |editor, cx| editor.unmark_text(window, cx));
        });
    });
    cx.simulate_keystrokes("cmd-enter");
    assert_eq!(text(&owner, cx), "にdraft");
    owner.read_with(cx, |owner, _| assert!(owner.surface.is_none()));
}

#[ev_gui::test]
fn quick_kj_then_normal_enter_saves_draft_without_sending_or_closing(cx: &mut TestAppContext) {
    let (owner, cx) = setup(cx, "draft");
    cx.simulate_keystrokes("shift-a space");
    cx.simulate_input("edited");
    cx.simulate_keystrokes("k j enter");
    assert_eq!(text(&owner, cx), "draft edited");
    owner.read_with(cx, |owner, _| assert!(owner.surface.is_some()));
    cx.simulate_keystrokes("u enter");
    assert_eq!(text(&owner, cx), "draft");
}

#[ev_gui::test]
fn vim_write_and_undo_keep_history_across_saves(cx: &mut TestAppContext) {
    let (owner, cx) = setup(cx, "draft");
    cx.simulate_input("$a edited");
    cx.simulate_keystrokes("escape");
    cx.simulate_input(":w");
    cx.simulate_keystrokes("enter");
    assert_eq!(text(&owner, cx), "draft edited");
    cx.simulate_keystrokes("u cmd-s");
    assert_eq!(text(&owner, cx), "draft");
}

#[ev_gui::test]
fn resize_keeps_feed_above_editor_and_can_use_full_height(cx: &mut TestAppContext) {
    let (owner, cx) = setup(cx, "draft");
    cx.run_until_parked();
    cx.update(|_, cx| assert_eq!(cx.windows().len(), 1));
    let split = cx.debug_bounds("draft-split").unwrap();
    let feed = cx.debug_bounds("draft-feed").unwrap();
    let region = cx.debug_bounds("draft-region").unwrap();
    assert_eq!(feed.bottom(), region.top());
    assert!(((region.size.height / split.size.height) - 0.5).abs() < 0.01);
    let view = draft(&owner, cx);
    view.update(cx, |view, cx| view.resize(0., 600., cx));
    cx.run_until_parked();
    let region = cx.debug_bounds("draft-region").unwrap();
    assert_eq!(region.size.height, split.size.height);
    assert_eq!(cx.debug_bounds("draft-resize").unwrap().top(), split.top());
    view.update(cx, |view, cx| view.resize(300., 600., cx));
    cx.run_until_parked();
    assert_eq!(
        cx.debug_bounds("draft-region").unwrap().size.height,
        split.size.height / 2.
    );
}

#[ev_gui::test]
fn divider_drag_resizes_the_actual_split(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx, "draft");
    cx.run_until_parked();
    let split = cx.debug_bounds("draft-split").unwrap();
    let grip = cx.debug_bounds("draft-resize").unwrap().center();
    let target = ev_gui::point(grip.x, split.top() + split.size.height * 0.25);
    cx.simulate_mouse_down(grip, MouseButton::Left, ev_gui::Modifiers::default());
    cx.simulate_mouse_move(
        grip - ev_gui::point(px(0.), px(10.)),
        MouseButton::Left,
        ev_gui::Modifiers::default(),
    );
    cx.run_until_parked();
    cx.simulate_mouse_move(target, MouseButton::Left, ev_gui::Modifiers::default());
    cx.simulate_mouse_up(target, MouseButton::Left, ev_gui::Modifiers::default());
    cx.run_until_parked();
    let region = cx.debug_bounds("draft-region").unwrap();
    assert!((region.size.height / split.size.height - 0.75).abs() < 0.01);
}

#[ev_gui::test]
fn closed_origin_keeps_recoverable_text(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx, "draft");
    let source = cx.new(|cx| Editor::new("", cx).composer());
    let view = cx.new(|cx| DraftEditor::new(source.downgrade(), 0, "recover me".into(), cx));
    drop(source);
    view.update(cx, |view, cx| {
        assert!(!view.save(cx));
        assert_eq!(view.editor.read(cx).text(), "recover me");
        assert!(view.error.as_ref().unwrap().contains("composer is closed"));
    });
}

fn ex(cx: &mut VisualTestContext, command: &str) {
    cx.simulate_input(command);
    cx.simulate_keystrokes("enter");
}

#[ev_gui::test]
fn vim_quit_refuses_dirty_then_force_discards(cx: &mut TestAppContext) {
    let (owner, cx) = setup(cx, "original");
    cx.simulate_input("$a edited");
    cx.simulate_keystrokes("escape");
    ex(cx, ":q");
    draft(&owner, cx).read_with(cx, |draft, _| {
        let error = draft
            .error
            .as_ref()
            .expect("dirty quit must explain refusal");
        assert!(error.contains(":w") && error.contains(":q!"));
        assert!(!draft.confirming);
    });
    ex(cx, ":q!");
    assert_eq!(text(&owner, cx), "original");
    owner.read_with(cx, |owner, _| assert!(owner.surface.is_none()));
}

#[ev_gui::test]
fn vim_write_quit_saves_without_sending_and_restores_focus(cx: &mut TestAppContext) {
    let (owner, cx) = setup(cx, "original");
    let sends = std::rc::Rc::new(std::cell::Cell::new(0));
    cx.update(|_, cx| {
        let sends = sends.clone();
        let source = owner.read(cx).source.clone();
        cx.subscribe(&source, move |_, event, _| {
            if matches!(event, EditorEvent::Send | EditorEvent::Queue) {
                sends.set(sends.get() + 1);
            }
        })
        .detach();
    });
    cx.simulate_input("$a saved");
    cx.simulate_keystrokes("escape");
    ex(cx, ":wq");
    assert_eq!(text(&owner, cx), "original saved");
    assert_eq!(sends.get(), 0);
    cx.run_until_parked();
    owner.read_with(cx, |owner, _| assert!(owner.surface.is_none()));
    cx.simulate_input(" focused");
    assert_eq!(text(&owner, cx), "original saved focused");
}

#[ev_gui::test]
fn vim_stale_write_quit_keeps_editor_and_focus(cx: &mut TestAppContext) {
    let (owner, cx) = setup(cx, "original");
    cx.simulate_input("$a edited");
    cx.simulate_keystrokes("escape");
    owner.update(cx, |owner, cx| {
        owner
            .source
            .update(cx, |source, cx| source.set_text("newer", cx));
    });
    ex(cx, ":wq");
    assert_eq!(text(&owner, cx), "newer");
    draft(&owner, cx).read_with(cx, |draft, cx| {
        assert!(draft.error.as_ref().unwrap().contains("composer changed"));
        assert_eq!(draft.editor.read(cx).text(), "original edited");
    });
    cx.simulate_input("$a still here");
    draft(&owner, cx).read_with(cx, |draft, cx| {
        assert_eq!(draft.editor.read(cx).text(), "original edited still here");
    });
}

#[ev_gui::test]
fn vim_discard_after_write_keeps_saved_text(cx: &mut TestAppContext) {
    let (owner, cx) = setup(cx, "original");
    cx.simulate_input("$a saved");
    cx.simulate_keystrokes("escape");
    ex(cx, ":w");
    cx.simulate_input("$a discarded");
    cx.simulate_keystrokes("escape");
    ex(cx, ":q!");
    assert_eq!(text(&owner, cx), "original saved");
    owner.read_with(cx, |owner, _| assert!(owner.surface.is_none()));
}

#[ev_gui::test]
fn vim_escaped_and_inserted_quit_commands_are_not_commands(cx: &mut TestAppContext) {
    let (owner, cx) = setup(cx, "original");
    for command in [":q", ":wq", ":q!"] {
        cx.simulate_input(command);
        cx.simulate_keystrokes("escape enter");
        draft(&owner, cx).read_with(cx, |draft, cx| {
            assert_eq!(draft.editor.read(cx).text(), "original");
        });
    }
    cx.simulate_input("$a :q :wq :q!");
    cx.simulate_keystrokes("enter");
    assert_eq!(text(&owner, cx), "original");
    draft(&owner, cx).read_with(cx, |draft, cx| {
        assert!(draft.editor.read(cx).text().contains(":q :wq :q!"));
    });
}

#[ev_gui::test]
fn vim_clean_quit_restores_composer(cx: &mut TestAppContext) {
    let (owner, cx) = setup(cx, "original");
    ex(cx, ":q");
    cx.run_until_parked();
    owner.read_with(cx, |owner, _| assert!(owner.surface.is_none()));
    cx.simulate_input(" focused");
    assert_eq!(text(&owner, cx), "original focused");
}

#[ev_gui::test]
fn search_prompt_cannot_submit_or_close_the_draft(cx: &mut TestAppContext) {
    let (owner, cx) = setup(cx, "hit hit hit");
    let sends = std::rc::Rc::new(std::cell::Cell::new(0));
    cx.update(|_, cx| {
        let sends = sends.clone();
        let source = owner.read(cx).source.clone();
        cx.subscribe(&source, move |_, event, _| {
            if matches!(event, EditorEvent::Send | EditorEvent::Queue) {
                sends.set(sends.get() + 1);
            }
        })
        .detach();
    });
    for key in ["enter", "cmd-enter", "escape"] {
        cx.simulate_input("/hit");
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        draft(&owner, cx).read_with(cx, |draft, cx| {
            assert_eq!(draft.editor.read(cx).text(), "hit hit hit");
            assert!(!draft.editor.read(cx).dirty());
            assert!(!draft.confirming);
        });
        assert_eq!(text(&owner, cx), "hit hit hit");
    }
    cx.simulate_input("/:q!");
    cx.simulate_keystrokes("enter");
    draft(&owner, cx).read_with(cx, |draft, cx| {
        assert_eq!(draft.editor.read(cx).text(), "hit hit hit");
    });
    assert_eq!(sends.get(), 0);
    cx.simulate_keystrokes("cmd-w");
    owner.read_with(cx, |owner, _| assert!(owner.surface.is_none()));
}

#[ev_gui::test]
fn visual_substitute_and_case_stay_in_draft_until_save(cx: &mut TestAppContext) {
    let (owner, cx) = setup(cx, "ONE\r\ntwo");
    let submissions = std::rc::Rc::new(std::cell::Cell::new(0));
    cx.update(|_, cx| {
        let count = submissions.clone();
        let source = owner.read(cx).source.clone();
        cx.subscribe(&source, move |_, event, _| {
            if matches!(event, EditorEvent::Send | EditorEvent::Queue) {
                count.set(count.get() + 1);
            }
        })
        .detach();
    });
    cx.simulate_keystrokes("shift-v u");
    assert_eq!(text(&owner, cx), "ONE\r\ntwo");
    draft(&owner, cx).read_with(cx, |v, cx| {
        assert_eq!(v.editor.read(cx).text(), "one\r\ntwo");
    });
    cx.simulate_input("VU");
    draft(&owner, cx).read_with(cx, |v, cx| {
        assert_eq!(v.editor.read(cx).text(), "ONE\r\ntwo");
    });
    cx.simulate_keystrokes("shift-v s");
    cx.simulate_input("new");
    cx.simulate_keystrokes("escape");
    assert_eq!(text(&owner, cx), "ONE\r\ntwo");
    cx.simulate_keystrokes("cmd-s");
    assert_eq!(text(&owner, cx), "new\r\ntwo");
    assert_eq!(submissions.get(), 0);
}

#[ev_gui::test]
fn visual_reflow_changes_only_draft_until_save_and_undoes(cx: &mut TestAppContext) {
    let original = format!("{}\r\nb c", "a".repeat(78));
    let expected = format!("{} b\r\nc", "a".repeat(78));
    let (owner, cx) = setup(cx, &original);
    let submissions = std::rc::Rc::new(std::cell::Cell::new(0));
    cx.update(|_, cx| {
        let count = submissions.clone();
        let source = owner.read(cx).source.clone();
        cx.subscribe(&source, move |_, event, _| {
            if matches!(event, EditorEvent::Send | EditorEvent::Queue) {
                count.set(count.get() + 1);
            }
        })
        .detach();
    });
    cx.simulate_keystrokes("ctrl-v j g q");
    draft(&owner, cx).read_with(cx, |v, cx| assert_eq!(v.editor.read(cx).text(), expected));
    assert_eq!(text(&owner, cx), original);
    cx.simulate_keystrokes("u");
    draft(&owner, cx).read_with(cx, |v, cx| assert_eq!(v.editor.read(cx).text(), original));
    cx.simulate_keystrokes("ctrl-r cmd-s");
    assert_eq!(text(&owner, cx), expected);
    assert_eq!(submissions.get(), 0);
}
