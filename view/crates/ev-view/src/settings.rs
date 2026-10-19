//! Local disk settings; independent of the selected server.
mod store;
use crate::{editor::Editor, theme};
use gpui::{
    App, Bounds, Context, Entity, Focusable, Global, Subscription, TitlebarOptions, Window,
    WindowBounds, WindowHandle, WindowOptions, actions, div, prelude::*, px, size,
};
actions!(settings, [OpenSettings]);
#[derive(Default)]
struct SettingsWindow(Option<WindowHandle<Settings>>);
impl Global for SettingsWindow {}
pub fn open(cx: &mut App) {
    if let Some(handle) = cx.default_global::<SettingsWindow>().0
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let result = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(620.), px(700.)),
                cx,
            ))),
            titlebar: Some(TitlebarOptions {
                title: Some("Settings (local)".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| Settings::new(window, cx)),
    );
    match result {
        Ok(handle) => cx.default_global::<SettingsWindow>().0 = Some(handle),
        Err(e) => eprintln!("Settings: {e}"),
    }
}
struct Settings {
    scroll: gpui::ScrollHandle,
    fields: Vec<Entity<Editor>>,
    controls: Vec<gpui::FocusHandle>,
    off: bool,
    snapshot: Option<store::Snapshot>,
    status: String,
    path_label: String,
    busy: bool,
    _subscriptions: Vec<Subscription>,
}
impl Settings {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let fields: Vec<_> = (0..4)
            .map(|_| cx.new(|cx| Editor::new("Inherit (blank)", cx).single_line()))
            .collect();
        window.focus(&fields[0].focus_handle(cx));
        let mut subscriptions = Vec::new();
        for field in &fields {
            subscriptions.push(cx.observe(field, |_, _, cx| cx.notify()));
        }
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            weak.update(cx, Settings::allow_close).unwrap_or(true)
        });
        let mut this = Self {
            scroll: gpui::ScrollHandle::new(),
            controls: (0..4).map(|_| cx.focus_handle()).collect(),
            fields,
            off: false,
            snapshot: None,
            status: String::new(),
            path_label: "Locating local settings...".into(),
            busy: false,
            _subscriptions: subscriptions,
        };
        this.load(cx);
        this
    }
    fn allow_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.busy || self.dirty(cx) {
            self.status = "Save or discard edits before closing.".into();
            cx.notify();
            false
        } else {
            true
        }
    }
    fn discard_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.busy {
            window.remove_window();
            cx.notify();
        }
    }
    fn dirty(&self, cx: &App) -> bool {
        self.snapshot.as_ref().map_or_else(
            || self.form(cx) != store::Form::default(),
            |s| s.form != self.form(cx),
        )
    }
    fn set_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        self.busy = busy;
        for field in &self.fields {
            field.update(cx, |editor, cx| editor.set_enabled(!busy, cx));
        }
        cx.notify();
    }
    fn key(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let handles: Vec<_> = self
            .fields
            .iter()
            .map(|f| f.focus_handle(cx))
            .chain(self.controls.iter().cloned())
            .collect();
        let focused = handles.iter().position(|h| h.is_focused(window));
        let key = event.keystroke.key.as_str();
        if key == "tab" {
            let next = match focused {
                Some(i) if event.keystroke.modifiers.shift => {
                    (i + handles.len() - 1) % handles.len()
                }
                Some(i) => (i + 1) % handles.len(),
                None => 0,
            };
            window.focus(&handles[next]);
            cx.stop_propagation();
        } else if matches!(key, "space" | "enter") && focused.is_some_and(|i| i >= 4) {
            match focused.unwrap() {
                4 if !self.busy => {
                    self.off = !self.off;
                    cx.notify();
                }
                5 => self.save(cx),
                6 => self.load(cx),
                7 => self.discard_and_close(window, cx),
                _ => {}
            }
            cx.stop_propagation();
        }
    }
    fn form(&self, cx: &App) -> store::Form {
        store::Form {
            model: self.fields[0].read(cx).text().trim().into(),
            effort: self.fields[1].read(cx).text().trim().into(),
            routine_model: self.fields[2].read(cx).text().trim().into(),
            budget: self.fields[3].read(cx).text().trim().into(),
            off: self.off,
        }
    }
    fn load(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.set_busy(true, cx);
        let task = cx.background_executor().spawn(async {
            match store::path() {
                Ok(path) => (path.display().to_string(), store::load(path)),
                Err(error) => ("Settings path unavailable".into(), Err(error)),
            }
        });
        cx.spawn(async move |this, cx| {
            let (path, result) = task.await;
            let _ = this.update(cx, |this, cx| {
                this.path_label = path;
                this.finish(result, cx);
            });
        })
        .detach();
    }
    fn finish(&mut self, result: Result<store::Snapshot, String>, cx: &mut Context<Self>) {
        self.set_busy(false, cx);
        match result {
            Ok(snapshot) => {
                let f = &snapshot.form;
                for (editor, text) in
                    self.fields
                        .iter()
                        .zip([&f.model, &f.effort, &f.routine_model, &f.budget])
                {
                    editor.update(cx, |e, cx| e.set_text(text, cx));
                }
                self.off = f.off;
                self.snapshot = Some(snapshot);
                self.status = "Loaded from disk".into();
            }
            Err(e) => self.status = e,
        }
        cx.notify();
    }
    fn save(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let form = self.form(cx);
        if let Err(e) = store::validate(&form) {
            self.status = e;
            cx.notify();
            return;
        }
        self.set_busy(true, cx);
        let task = cx
            .background_executor()
            .spawn(async move { store::save(&snapshot, &form) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.set_busy(false, cx);
                match result {
                    Ok(snapshot) => {
                        this.finish(Ok(snapshot), cx);
                        this.status = "Saved. Restart the local ev server to apply.".into();
                    }
                    Err(error) => this.status = error,
                }
                cx.notify();
            });
        })
        .detach();
    }
}
impl Settings {
    fn form_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let labels = [
            "New-session model",
            "New-session effort",
            "Background routines model",
            "Background hourly budget",
        ];
        let fields = self.fields.iter().zip(labels).map(|(field, label)| {
            let input = div()
                .border_1()
                .border_color(theme::border())
                .p_2()
                .child(field.clone());
            div().flex().flex_col().gap_1().child(label).child(input)
        });
        let scope = "Saves this machine only. Restart the local server to apply. Existing sessions and remote servers are unchanged.";
        let inheritance =
            "Blank fields inherit server defaults. Environment overrides may still win.";
        let content = div()
            .flex()
            .flex_col()
            .gap_3()
            .p_6()
            .child(div().text_xl().child("Local settings"))
            .child(
                div()
                    .min_w_0()
                    .overflow_x_hidden()
                    .child(self.path_label.clone()),
            )
            .child(inheritance)
            .children(fields)
            .child(self.routines_toggle(cx))
            .child("Includes labels, consolidation and Jev; not user-scheduled routines.")
            .child(scope);
        div()
            .id("settings-form")
            .debug_selector(|| "settings-form".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(content)
    }
    fn routines_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let label = if self.off {
            "[ ] Background routines enabled"
        } else {
            "[x] Background routines enabled"
        };
        div()
            .id("routines-enabled")
            .track_focus(&self.controls[0])
            .border_1()
            .border_color(theme::border())
            .focus(|s| s.border_color(theme::accent()))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, window, cx| {
                window.focus(&this.controls[0]);
                if !this.busy {
                    this.off = !this.off;
                    cx.notify();
                }
            }))
            .child(label)
    }
    fn footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("settings-footer")
            .debug_selector(|| "settings-footer".into())
            .flex_none()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(if self.busy {
                "Working..."
            } else if self.dirty(cx) {
                "Unsaved changes"
            } else {
                "No unsaved changes"
            })
            .child(self.status.clone())
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(
                        div()
                            .id("save-settings")
                            .track_focus(&self.controls[1])
                            .border_1()
                            .border_color(theme::border())
                            .focus(|s| s.border_color(theme::accent()))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, window, cx| {
                                window.focus(&this.controls[1]);
                                this.save(cx);
                            }))
                            .child("Save"),
                    )
                    .child(
                        div()
                            .id("reload-settings")
                            .track_focus(&self.controls[2])
                            .border_1()
                            .border_color(theme::border())
                            .focus(|s| s.border_color(theme::accent()))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, window, cx| {
                                window.focus(&this.controls[2]);
                                this.load(cx);
                            }))
                            .child("Reload (discard edits)"),
                    ),
            )
            .child(
                div()
                    .id("discard-close-settings")
                    .track_focus(&self.controls[3])
                    .border_1()
                    .border_color(theme::border())
                    .focus(|s| s.border_color(theme::accent()))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| this.discard_and_close(window, cx)))
                    .child("Discard edits and close"),
            )
    }
}
impl Render for Settings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(theme::ground())
            .text_color(theme::text())
            .flex()
            .flex_col()
            .capture_key_down(cx.listener(Self::key))
            .child(self.form_body(cx))
            .child(self.footer(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    fn fixture(
        cx: &mut TestAppContext,
    ) -> (
        Entity<Settings>,
        &mut gpui::VisualTestContext,
        std::path::PathBuf,
    ) {
        static ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let (view, cx) = cx.add_window_view(Settings::new);
        cx.run_until_parked();
        let path = std::env::temp_dir().join(format!(
            "ev-settings-ui-{}-{}.json",
            std::process::id(),
            ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&path);
        view.update(cx, |this, cx| this.finish(store::load(path.clone()), cx));
        (view, cx, path)
    }
    #[gpui::test]
    fn keyboard_can_edit_toggle_save_and_reverse(cx: &mut TestAppContext) {
        let (view, cx, path) = fixture(cx);
        cx.simulate_input("keyboard-model");
        cx.simulate_keystrokes("tab tab tab tab space");
        view.update(cx, |this, _| assert!(this.off));
        cx.simulate_keystrokes("tab enter");
        cx.run_until_parked();
        let saved = store::load(path.clone()).unwrap();
        assert_eq!(saved.form.model, "keyboard-model");
        assert!(saved.form.off);
        cx.simulate_keystrokes("shift-tab enter");
        view.update(cx, |this, _| assert!(!this.off));
        cx.simulate_keystrokes("shift-tab");
        cx.update(|window, cx| {
            assert!(view.read(cx).fields[3].focus_handle(cx).is_focused(window));
        });
        std::fs::remove_file(path).unwrap();
    }
    #[gpui::test]
    fn saving_canonical_budget_leaves_form_clean_and_allows_close(cx: &mut TestAppContext) {
        let (view, cx, path) = fixture(cx);
        for budget in ["01", "+1"] {
            cx.simulate_keystrokes("tab tab tab");
            view.update(cx, |this, cx| {
                this.fields[3].update(cx, |editor, cx| editor.set_text("", cx));
            });
            cx.simulate_input(budget);
            view.update(cx, |this, cx| {
                assert!(this.dirty(cx));
                assert!(!this.allow_close(cx));
                this.save(cx);
            });
            cx.run_until_parked();
            assert_eq!(store::load(path.clone()).unwrap().form.budget, "1");
            view.update(cx, |this, cx| {
                assert_eq!(this.fields[3].read(cx).text(), "1");
                assert!(!this.dirty(cx));
                assert!(this.allow_close(cx));
            });
            cx.simulate_keystrokes("shift-tab shift-tab shift-tab");
        }
        std::fs::remove_file(path).unwrap();
    }
    #[gpui::test]
    fn busy_fields_reject_typing_and_composition(cx: &mut TestAppContext) {
        use gpui::EntityInputHandler;
        let (view, cx, _) = fixture(cx);
        for existing in ["", "previously loaded"] {
            view.update(cx, |this, cx| {
                this.fields[0].update(cx, |editor, cx| editor.set_text(existing, cx));
                this.set_busy(true, cx);
            });
            cx.simulate_input("must not survive load");
            cx.update(|window, cx| {
                let field = view.read(cx).fields[0].clone();
                field.update(cx, |editor, cx| {
                    editor.replace_and_mark_text_in_range(None, "composed", None, window, cx);
                    assert_eq!(editor.text(), existing);
                });
            });
            view.update(cx, |this, cx| this.set_busy(false, cx));
        }
    }
    #[gpui::test]
    fn form_scrolls_above_pinned_footer_with_long_paths(cx: &mut TestAppContext) {
        let (view, cx, _) = fixture(cx);
        view.update(cx, |this, cx| {
            this.path_label = format!("/{}settings.json", "long-directory/".repeat(100));
            cx.notify();
        });
        for (width, height) in [(620., 700.), (420., 400.)] {
            cx.simulate_resize(size(px(width), px(height)));
            cx.update(|window, cx| window.draw(cx).clear());
            let form = cx.debug_bounds("settings-form").unwrap();
            let footer = cx.debug_bounds("settings-footer").unwrap();
            assert!(form.size.height > px(0.));
            if height < 700. {
                view.update(cx, |this, _| {
                    assert!(this.scroll.max_offset().height > px(0.));
                });
            }
            assert!(form.bottom() <= footer.top());
            assert!(footer.bottom() <= px(height));
            assert!(footer.right() <= px(width));
        }
    }
    #[gpui::test]
    fn dirty_close_requires_explicit_discard(cx: &mut TestAppContext) {
        let (view, cx, _) = fixture(cx);
        cx.simulate_input("unsaved");
        view.update(cx, |this, cx| {
            assert!(!this.allow_close(cx));
            assert!(this.status.contains("discard"));
        });
        cx.simulate_keystrokes("shift-tab enter");
        cx.cx.update(|cx| assert!(cx.windows().is_empty()));
    }
    #[gpui::test]
    fn opening_settings_reuses_the_window(cx: &mut TestAppContext) {
        cx.update(|cx| {
            open(cx);
            let first = cx.default_global::<SettingsWindow>().0.unwrap();
            open(cx);
            assert_eq!(first, cx.default_global::<SettingsWindow>().0.unwrap());
        });
    }
}
