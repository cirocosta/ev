//! Local disk settings; independent of the selected server.
mod providers;
pub(crate) mod store;
mod workers;
use crate::{editor::Editor, theme};
use ev_gui::{
    App, Bounds, Context, Entity, Focusable, Global, Subscription, TitlebarOptions, Window,
    WindowBounds, WindowHandle, WindowOptions, actions, div, prelude::*, px, size,
};
actions!(settings, [OpenSettings]);
#[derive(Default)]
struct SettingsWindow(Option<WindowHandle<Settings>>);
impl Global for SettingsWindow {}
pub fn quit(cx: &mut App) {
    if crate::root::keep_drafts(cx) {
        return;
    }
    let handle = cx.default_global::<SettingsWindow>().0;
    if let Some(handle) = handle
        && handle
            .update(cx, |this, window, cx| {
                let allowed = this.request_quit(cx);
                if !allowed {
                    window.activate_window();
                }
                allowed
            })
            .is_ok_and(|allowed| !allowed)
    {
        return;
    }
    cx.quit();
}
pub fn open(cx: &mut App) {
    if crate::root::open_settings(cx) {
        return;
    }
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
                size(px(580.), px(700.)),
                cx,
            ))),
            titlebar: Some(TitlebarOptions {
                title: Some("Settings".into()),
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
/// Goes by `EV_USER`, else the saved name, else the login at this
/// machine, as the CLI does; a name the server would refuse is no name.
pub fn go_by(saved: &str) {
    let name = [std::env::var("EV_USER").unwrap_or_default(), saved.into()]
        .into_iter()
        .find(|name| !name.trim().is_empty())
        .unwrap_or_else(ev_client::default_user);
    match ev_protocol::Author::named(&name) {
        Ok(_) => ev_client::set_user(&name),
        Err(problem) => {
            eprintln!("ev-view: {problem}");
            ev_client::set_user("");
        }
    }
}
/// Goes by the name in the settings file, read once at launch.
pub fn go_by_saved() {
    let saved = store::path().and_then(store::load);
    go_by(saved.as_ref().map_or("", |s| &s.form.user));
}
pub struct Closed;
impl ev_gui::EventEmitter<Closed> for Settings {}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    General,
    Providers,
    Defaults,
    Shortcuts,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum CloseIntent {
    Settings,
    Window,
    Quit,
}
// these flags describe independent window, disk, and confirmation states.
#[allow(clippy::struct_excessive_bools)]
pub struct Settings {
    embedded: bool,
    workers: Vec<workers::WorkerRow>,
    worker_add: ev_gui::FocusHandle,
    workers_toggle: ev_gui::FocusHandle,
    workers_open: bool,
    ssh_invalid: Option<String>,
    /// The name the person goes by, as they write it.
    user: Entity<Editor>,
    visible: bool,
    tab: Tab,
    providers: Entity<providers::Providers>,
    shortcuts: Entity<crate::shortcuts::Shortcuts>,
    controls: Vec<ev_gui::FocusHandle>,
    snapshot: Option<store::Snapshot>,
    sounds_off: bool,
    dictation_on: bool,
    busy: bool,
    confirming: bool,
    conflict: bool,
    reload_confirm: bool,
    close_intent: CloseIntent,
    status: String,
    subscriptions: Vec<Subscription>,
}
impl Settings {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::standalone(window, cx, || {
            ev_client::Client::new(
                ev_client::Endpoint::Socket(ev_client::default_socket()),
                ev_client::new_client_id("ev-view"),
            )
        })
    }
    fn standalone(
        window: &mut Window,
        cx: &mut Context<Self>,
        local: impl FnOnce() -> ev_client::Client + Send + 'static,
    ) -> Self {
        let this = Self::build(false, window, cx);
        crate::feed::off_main(
            cx,
            move || ev_client::discover(&local()),
            |this, result, cx| {
                match result {
                    Ok(machines) => this.set_machines(machines, cx),
                    Err(error) => this.providers.update(cx, |p, cx| {
                        p.discovery_failed(&error.to_string(), cx);
                    }),
                }
                cx.notify();
            },
        )
        .detach();
        this
    }
    pub fn embedded(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(true, window, cx)
    }
    fn build(embedded: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self::unloaded(embedded, window, cx);
        this.load(cx);
        this
    }
    fn unloaded(embedded: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            embedded,
            workers: Vec::new(),
            worker_add: cx.focus_handle(),
            workers_toggle: cx.focus_handle(),
            workers_open: false,
            ssh_invalid: None,
            user: cx.new(|cx| Editor::new("", cx).single_line()),
            visible: !embedded,
            tab: Tab::General,
            providers: cx.new(providers::Providers::new),
            shortcuts: cx.new(crate::shortcuts::Shortcuts::new),
            controls: (0..11).map(|_| cx.focus_handle().tab_stop(true)).collect(),
            snapshot: None,
            sounds_off: false,
            dictation_on: false,
            busy: false,
            confirming: false,
            conflict: false,
            reload_confirm: false,
            close_intent: CloseIntent::Settings,
            status: String::new(),
            subscriptions: Vec::new(),
        };
        this.subscriptions
            .push(cx.observe(&this.providers, |_, _, cx| cx.notify()));
        this.subscriptions
            .push(cx.observe(&this.user, |_, _, cx| cx.notify()));
        if !embedded {
            let weak = cx.weak_entity();
            window.on_window_should_close(cx, move |_, cx| {
                weak.update(cx, Settings::allow_close).unwrap_or(true)
            });
        }
        this
    }
    pub fn set_machines(&mut self, machines: Vec<ev_client::Server>, cx: &mut Context<Self>) {
        self.providers
            .update(cx, |p, cx| p.set_machines(machines, cx));
    }
    fn dirty(&self, cx: &App) -> bool {
        self.snapshot.as_ref().is_some_and(|s| {
            s.form.sounds_off != self.sounds_off
                || s.form.dictation_on != self.dictation_on
                || s.form.user != self.user.read(cx).text()
                || s.form.ssh_workers != self.worker_form(cx)
                || s.form.ssh_invalid != self.ssh_invalid
        })
    }
    pub fn blocks_close(&self, cx: &App) -> bool {
        self.busy
            || self.dirty(cx)
            || self.shortcuts.read(cx).busy(cx)
            || self.providers.read(cx).blocked(cx)
    }
    fn allow_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.shortcuts.read(cx).busy(cx) {
            self.tab = Tab::Shortcuts;
            cx.notify();
            return false;
        }
        if self.blocks_close(cx) {
            self.confirming = true;
            self.sync_workers(cx);
            cx.notify();
            false
        } else {
            true
        }
    }
    pub fn request_quit(&mut self, cx: &mut Context<Self>) -> bool {
        let allowed = self.allow_close(cx);
        self.close_intent = if allowed {
            CloseIntent::Settings
        } else {
            CloseIntent::Quit
        };
        allowed
    }
    pub fn request_window_close(&mut self, cx: &mut Context<Self>) -> bool {
        let allowed = self.allow_close(cx);
        self.close_intent = if allowed {
            CloseIntent::Settings
        } else {
            CloseIntent::Window
        };
        allowed
    }
    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.visible = true;
        if self.tab == Tab::Shortcuts {
            self.shortcuts.update(cx, |p, cx| p.focus(window, cx));
        } else {
            window.focus(&self.controls[0]);
        }
    }
    pub fn deactivate(&mut self, cx: &mut Context<Self>) {
        self.visible = false;
        self.shortcuts
            .update(cx, crate::shortcuts::Shortcuts::deactivate);
    }
    fn switch_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.shortcuts
            .update(cx, crate::shortcuts::Shortcuts::deactivate);
        if matches!(tab, Tab::Providers | Tab::Defaults)
            && !self
                .providers
                .update(cx, |p, cx| p.show_defaults(tab == Tab::Defaults, cx))
        {
            return;
        }
        self.tab = tab;
        self.sync_workers(cx);
        window.focus(&self.controls[0]);
        cx.notify();
    }
    fn finish_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.deactivate(cx);
        let intent = std::mem::replace(&mut self.close_intent, CloseIntent::Settings);
        if intent == CloseIntent::Quit {
            cx.defer(quit);
        } else if intent == CloseIntent::Window {
            let handle = window.window_handle();
            cx.defer(move |cx| {
                if !crate::root::keep_drafts(cx) {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                }
            });
        } else if self.embedded {
            cx.emit(Closed);
        } else {
            window.remove_window();
        }
    }
    fn discard_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.providers.read(cx).is_busy() {
            return;
        }
        self.providers.update(cx, providers::Providers::discard);
        if let Some(s) = self.snapshot.clone() {
            self.sounds_off = s.form.sounds_off;
            self.dictation_on = s.form.dictation_on;
            self.user.update(cx, |e, cx| e.set_text(&s.form.user, cx));
            self.reset_workers(&s.form, cx);
        }
        self.confirming = false;
        self.finish_close(window, cx);
    }
    fn editable(&self) -> bool {
        !self.busy && !self.confirming && self.snapshot.is_some()
    }
    fn set_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        self.busy = busy;
        self.sync_workers(cx);
    }
    fn sync_workers(&mut self, cx: &mut Context<Self>) {
        let enabled = self.editable();
        let general = enabled && self.tab == Tab::General;
        let tab_stop = general && self.workers_open;
        for field in self.workers.iter().flat_map(|row| &row.fields) {
            field.update(cx, |e, cx| {
                e.set_enabled(enabled, cx);
                e.set_tab_stop(tab_stop);
            });
        }
        self.user.update(cx, |e, cx| {
            e.set_enabled(enabled, cx);
            e.set_tab_stop(general);
        });
    }
    fn load(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.dirty(cx) && !self.reload_confirm {
            self.reload_confirm = true;
            self.status =
                "Reload discards local settings edits. Click Reload again to confirm.".into();
            cx.notify();
            return;
        }
        self.set_busy(true, cx);
        let path = self.snapshot.as_ref().map(|s| s.path.clone());
        crate::feed::off_main(
            cx,
            move || path.map_or_else(store::path, Ok).and_then(store::load),
            Self::finish,
        )
        .detach();
    }
    fn finish(&mut self, result: Result<store::Snapshot, String>, cx: &mut Context<Self>) {
        self.set_busy(false, cx);
        match result {
            Ok(s) => {
                self.sounds_off = s.form.sounds_off;
                self.dictation_on = s.form.dictation_on;
                #[cfg(target_os = "macos")]
                crate::dictate::apply(s.form.dictation_on);
                go_by(&s.form.user);
                self.user.update(cx, |e, cx| e.set_text(&s.form.user, cx));
                self.reset_workers(&s.form, cx);
                self.snapshot = Some(s);
                self.status.clear();
                self.conflict = false;
                self.reload_confirm = false;
            }
            Err(e) => self.status = e,
        }
        self.sync_workers(cx);
        cx.notify();
    }
    fn save(&mut self, cx: &mut Context<Self>) {
        if self.busy || !self.dirty(cx) {
            return;
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let mut form = snapshot.form.clone();
        form.sounds_off = self.sounds_off;
        form.dictation_on = self.dictation_on;
        form.user = self.user.read(cx).text().to_string();
        form.ssh_workers = self.worker_form(cx);
        form.ssh_invalid.clone_from(&self.ssh_invalid);
        self.set_busy(true, cx);
        crate::feed::off_main(
            cx,
            move || store::save(&snapshot, &form),
            |this, result, cx| {
                this.conflict = result
                    .as_ref()
                    .err()
                    .is_some_and(|e| e.contains("changed on disk"));
                this.finish(result, cx);
            },
        )
        .detach();
    }
    fn activate(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        match id {
            0 => self.switch_tab(Tab::General, window, cx),
            1 => self.switch_tab(Tab::Providers, window, cx),
            2 => self.switch_tab(Tab::Defaults, window, cx),
            3 => self.switch_tab(Tab::Shortcuts, window, cx),
            4 => {
                if self.allow_close(cx) {
                    self.finish_close(window, cx);
                }
            }
            5 if !self.busy && self.snapshot.is_some() => self.sounds_off = !self.sounds_off,
            6 => self.save(cx),
            7 => self.load(cx),
            8 => {
                self.confirming = false;
                self.close_intent = CloseIntent::Settings;
                self.sync_workers(cx);
            }
            9 => self.discard_close(window, cx),
            10 if !self.busy && self.snapshot.is_some() => {
                self.dictation_on = !self.dictation_on;
            }
            _ => {}
        }
        cx.notify();
    }
    #[cfg(test)]
    pub(crate) fn test_embedded(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::unloaded(true, window, cx)
    }

    #[cfg(test)]
    pub(crate) fn test_shortcuts(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::shortcuts::Shortcuts> {
        self.switch_tab(Tab::Shortcuts, window, cx);
        self.shortcuts.clone()
    }

    pub(crate) fn capture_recorded_key(
        &mut self,
        event: &ev_gui::KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        self.tab == Tab::Shortcuts
            && self
                .shortcuts
                .update(cx, |p, cx| p.capture_recorded_key(event, cx))
    }

    fn key(&mut self, event: &ev_gui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.capture_recorded_key(event, cx) {
            return;
        }
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            if self.confirming {
                self.confirming = false;
                self.close_intent = CloseIntent::Settings;
                self.sync_workers(cx);
            } else if self.allow_close(cx) {
                self.finish_close(window, cx);
            }
            cx.stop_propagation();
            cx.notify();
        } else if key == "s" && event.keystroke.modifiers.platform && self.tab == Tab::General {
            self.save(cx);
            cx.stop_propagation();
        } else if matches!(key, "enter" | "space") {
            if self.tab == Tab::General && !self.confirming && self.activate_worker(window, cx) {
                cx.stop_propagation();
                return;
            }
            if let Some(i) = self.controls.iter().position(|h| h.is_focused(window)) {
                self.activate(i, window, cx);
                cx.stop_propagation();
            }
        } else if key == "tab" {
            self.traverse(event.keystroke.modifiers.shift, window, cx);
        }
    }
    fn traverse(&mut self, reverse: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab == Tab::General && !self.confirming {
            let mut handles: Vec<_> = self.controls[..8].to_vec();
            handles.insert(6, self.controls[10].clone());
            if !self.busy && self.snapshot.is_some() {
                handles.insert(5, self.user.focus_handle(cx));
                handles.push(self.workers_toggle.clone());
                if self.workers_open {
                    for row in &self.workers {
                        handles.extend(row.fields.iter().map(|field| field.focus_handle(cx)));
                        handles.push(row.remove.clone());
                    }
                    handles.push(self.worker_add.clone());
                }
            }
            let at = handles
                .iter()
                .position(|h| h.is_focused(window))
                .unwrap_or(0);
            let next = if reverse {
                (at + handles.len() - 1) % handles.len()
            } else {
                (at + 1) % handles.len()
            };
            window.focus(&handles[next]);
            cx.stop_propagation();
            return;
        }
        let focused = self.controls.iter().position(|h| h.is_focused(window));
        if self.tab == Tab::Shortcuts
            && self.shortcuts.read(cx).search_focused(window, cx)
            && reverse
        {
            window.focus(&self.controls[3]);
            cx.stop_propagation();
            return;
        }
        if !self.confirming
            && matches!(self.tab, Tab::Providers | Tab::Defaults)
            && focused.is_some()
        {
            if reverse {
                window.focus_prev();
            } else {
                window.focus_next();
            }
            cx.stop_propagation();
            return;
        }
        let Some(i) = focused else { return };
        let ids: Vec<usize> = if self.confirming {
            vec![8, 9]
        } else if self.tab == Tab::General {
            vec![0, 1, 2, 3, 4, 5, 10, 6, 7]
        } else {
            vec![0, 1, 2, 3, 4]
        };
        if self.tab == Tab::Shortcuts && !reverse && i == 4 {
            self.shortcuts.update(cx, |p, cx| p.focus(window, cx));
        } else {
            let at = ids.iter().position(|v| *v == i).unwrap_or(0);
            let next = if reverse {
                (at + ids.len() - 1) % ids.len()
            } else {
                (at + 1) % ids.len()
            };
            window.focus(&self.controls[ids[next]]);
        }
        cx.stop_propagation();
    }
    fn button(
        &self,
        id: usize,
        label: &str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> ev_gui::Stateful<ev_gui::Div> {
        div()
            .id(("settings-action", id))
            .track_focus(&self.controls[id])
            .tab_index(0)
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(ev_gui::transparent_black())
            .focus(|s| s.border_color(theme::accent()))
            .when(!enabled, |s| s.opacity(0.4))
            .when(enabled, |s| {
                s.cursor_pointer().hover(|s| s.bg(theme::hover()))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if enabled {
                    this.activate(id, window, cx);
                }
            }))
            .child(label.to_string())
    }
}
impl Settings {
    /// The name field, with who reads the name.
    fn user_section(&self) -> ev_gui::Div {
        let hint = if std::env::var_os("EV_USER").is_some() {
            "The name other people in a session, and the model, see you by. EV_USER is set and is used instead while this app runs."
        } else {
            "The name other people in a session, and the model, see you by. Blank for your login and machine, as ciro@studio."
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_size(px(16.)).child("Name"))
            .child(hint)
            .child(
                div()
                    .debug_selector(|| "settings-user".into())
                    .p_2()
                    .rounded_md()
                    .bg(theme::panel())
                    .child(self.user.clone()),
            )
    }
}
impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        theme::set_appearance(window.appearance());
        div().size_full().flex().flex_col().font_family(theme::SANS).text_size(px(13.)).bg(theme::ground()).text_color(theme::text()).capture_key_down(cx.listener(Self::key))
            .child(div().px_8().py_3().when(self.embedded,|s|s.pt(px(crate::layout::Panes::chrome_inset(cx)))).child(div().text_size(px(18.)).child("Settings")).child(div().flex().flex_wrap().gap_2().mt_3().children([(0,"General",Tab::General),(1,"Providers",Tab::Providers),(2,"Defaults",Tab::Defaults),(3,"Shortcuts",Tab::Shortcuts)].into_iter().map(|(i,label,tab)|self.button(i,label,!self.confirming,cx).when(self.tab==tab,|s|s.bg(theme::selected())))).child(self.button(4,if self.embedded{"Back"}else{"Close"},true,cx))))
            .when(self.confirming,|s|s.child(div().p_4().bg(theme::raised()).child("Unsaved settings. Keep editing to save in each tab, or discard all edits.").child(div().flex().gap_2().child(self.button(8,"Keep editing",true,cx)).child(self.button(9,"Discard and close",!self.busy&&!self.providers.read(cx).is_busy(),cx)))))
            .when(self.tab==Tab::General,|s|s.child(div().id("settings-form").debug_selector(||"settings-form".into()).overflow_y_scroll().flex_1().p_8().flex().flex_col().gap_4().child(self.user_section()).child(div().text_size(px(16.)).child("Notifications")).child("Sounds for other sessions, at the alert volume. These preferences belong to this viewer.").child(self.button(5,if self.sounds_off{"Sounds: Off"}else{"Sounds: On"},!self.busy&&self.snapshot.is_some(),cx)).child(div().text_size(px(16.)).child("Dictation")).child("Hold left Option-Space in any app and the words are typed into the focused field. Off by default: it asks for Accessibility and Microphone access, and sees every keystroke's keycode and modifiers, never the text.").child(self.button(10,if self.dictation_on{"Dictation: On"}else{"Dictation: Off"},!self.busy&&self.snapshot.is_some(),cx)).child(self.workers_section(cx)).child(self.status.clone()).child(div().flex().gap_2().child(self.button(6,"Save",!self.busy&&self.dirty(cx),cx)).child(self.button(7,if self.conflict{"Reload (conflict)"}else{"Reload"},!self.busy,cx)))))
            .when(matches!(self.tab,Tab::Providers|Tab::Defaults),|s|s.child(self.providers.clone()))
            .when(self.tab==Tab::Shortcuts,|s|s.child(self.shortcuts.clone()))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[ev_gui::test]
    fn notification_edits_survive_tabs_and_guard_quit(cx: &mut ev_gui::TestAppContext) {
        let (view, cx) = cx.add_window_view(Settings::embedded);
        cx.run_until_parked();
        cx.update(|window, cx| {
            view.update(cx, |s, cx| {
                s.sounds_off = !s.snapshot.as_ref().unwrap().form.sounds_off;
                s.switch_tab(Tab::Shortcuts, window, cx);
                assert!(s.blocks_close(cx));
                assert!(!s.request_quit(cx));
                assert!(s.confirming);
                assert!(s.close_intent == CloseIntent::Quit);
            });
        });
    }
    #[ev_gui::test]
    fn notification_save_preserves_legacy_fields(cx: &mut ev_gui::TestAppContext) {
        let (view, cx) = cx.add_window_view(Settings::embedded);
        cx.run_until_parked();
        let path = std::env::temp_dir().join(format!(
            "ev-notification-settings-{}.json",
            std::process::id()
        ));
        std::fs::write(
            &path,
            r#"{"model":"legacy","routines":{"budget":0,"off":true}}"#,
        )
        .unwrap();
        view.update(cx, |s, cx| {
            s.finish(store::load(path.clone()), cx);
            s.sounds_off = true;
            s.save(cx);
        });
        cx.run_until_parked();
        let saved = store::load(path.clone()).unwrap();
        assert_eq!(saved.form.model, "legacy");
        assert_eq!(saved.form.budget, "0");
        assert!(saved.form.sounds_off);
        std::fs::remove_file(path).unwrap();
    }
    #[ev_gui::test]
    fn name_saves_reloads_and_refuses_a_bad_one(cx: &mut ev_gui::TestAppContext) {
        let (view, cx) = cx.add_window_view(Settings::embedded);
        cx.run_until_parked();
        let path =
            std::env::temp_dir().join(format!("ev-user-settings-{}.json", std::process::id()));
        std::fs::write(&path, r#"{"model":"legacy","user":"Ada"}"#).unwrap();
        let user = |path: &std::path::Path| {
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(path).unwrap()).unwrap()
                ["user"]
                .clone()
        };
        let write = |name: &'static str, cx: &mut ev_gui::VisualTestContext| {
            view.update(cx, |s, cx| {
                s.user.update(cx, |e, cx| e.set_text(name, cx));
                assert!(s.blocks_close(cx));
                s.save(cx);
            });
            cx.run_until_parked();
        };
        view.update(cx, |s, cx| {
            s.finish(store::load(path.clone()), cx);
            assert_eq!(s.user.read(cx).text(), "Ada");
            assert!(!s.dirty(cx));
        });
        write("[Grace]", cx);
        view.update(cx, |s, cx| {
            assert!(s.status.contains("user name"), "{}", s.status);
            assert_eq!(s.user.read(cx).text(), "[Grace]", "a refused name stays");
        });
        assert_eq!(user(&path), "Ada");
        write(" Grace ", cx);
        view.update(cx, |s, cx| {
            assert_eq!(s.status, "");
            assert_eq!(s.user.read(cx).text(), "Grace");
            assert!(!s.dirty(cx));
        });
        assert_eq!(user(&path), "Grace");
        write("", cx);
        assert!(user(&path).is_null());
        assert_eq!(store::load(path.clone()).unwrap().form.model, "legacy");
        std::fs::remove_file(path).unwrap();
    }
    #[ev_gui::test]
    fn workers_save_preserves_other_settings_and_drafts(cx: &mut ev_gui::TestAppContext) {
        let (view, cx) = cx.add_window_view(Settings::embedded);
        cx.run_until_parked();
        let path =
            std::env::temp_dir().join(format!("ev-worker-settings-{}.json", std::process::id()));
        std::fs::write(&path,r#"{"provider":"openrouter","model":"legacy","routines":{"provider":"openrouter","budget":9},"notification_sounds":false}"#).unwrap();
        cx.update(|window, cx| {
            view.update(cx, |s, cx| {
                s.finish(store::load(path.clone()), cx);
                window.focus(&s.workers_toggle);
                assert!(s.activate_worker(window, cx));
                window.focus(&s.worker_add);
                s.activate_worker(window, cx);
                for (field, value) in
                    s.workers[0]
                        .fields
                        .iter()
                        .zip(["mini", "mini", "", "/remote/ev.sock"])
                {
                    field.update(cx, |e, cx| e.set_text(value, cx));
                }
                assert!(s.blocks_close(cx));
                s.save(cx);
                assert!(s.busy);
                window.focus(&s.workers[0].remove);
                s.activate_worker(window, cx);
                assert_eq!(s.workers.len(), 1, "pending writes freeze worker removal");
            });
        });
        cx.run_until_parked();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["provider"], "openrouter");
        assert_eq!(saved["model"], "legacy");
        assert_eq!(saved["routines"]["provider"], "openrouter");
        assert_eq!(saved["notification_sounds"], false);
        assert_eq!(saved["ssh_workers"][0]["name"], "mini");
        cx.update(|window, cx| {
            view.update(cx, |s, cx| {
                assert!(!s.dirty(cx));
                s.workers[0].fields[0].update(cx, |e, cx| e.set_text("unsaved", cx));
                assert!(!s.allow_close(cx));
                s.discard_close(window, cx);
                assert_eq!(s.worker_form(cx)[0].name, "mini");
            });
        });
        std::fs::remove_file(path).unwrap();
    }

    #[ev_gui::test]
    fn embedded_close_emits_event(cx: &mut ev_gui::TestAppContext) {
        let (view, cx) = cx.add_window_view(Settings::embedded);
        cx.run_until_parked();
        let closed = std::rc::Rc::new(std::cell::Cell::new(false));
        let flag = closed.clone();
        let _sub = cx.update(|_, cx| cx.subscribe(&view, move |_, _: &Closed, _| flag.set(true)));
        cx.update(|window, cx| view.update(cx, |s, cx| s.activate(4, window, cx)));
        assert!(closed.get());
    }
}
