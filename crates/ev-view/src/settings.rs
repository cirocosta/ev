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
                size(px(1040.), px(760.)),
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
pub struct Closed;
impl ev_gui::EventEmitter<Closed> for Settings {}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    General,
    Providers,
    Defaults,
    Shortcuts,
}
impl Tab {
    fn control(self) -> usize {
        match self {
            Self::General => 0,
            Self::Providers => 1,
            Self::Defaults => 2,
            Self::Shortcuts => 3,
        }
    }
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
            window.focus(&self.controls[self.tab.control()]);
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
        window.focus(&self.controls[self.tab.control()]);
        cx.notify();
    }
    /// Shows the Providers page with `connection` of `machine` selected.
    pub fn show_connection(
        &mut self,
        machine: &str,
        connection: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_tab(Tab::Providers, window, cx);
        // the Defaults page can refuse to be left; its status says why.
        if self.tab == Tab::Providers {
            self.providers
                .update(cx, |p, cx| p.reveal(machine, connection, cx));
        }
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
        let tab_stop = enabled && self.tab == Tab::General && self.workers_open;
        for field in self.workers.iter().flat_map(|row| &row.fields) {
            field.update(cx, |e, cx| {
                e.set_enabled(enabled, cx);
                e.set_tab_stop(tab_stop);
            });
        }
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

    /// The machine and connection the providers page still has to select.
    #[cfg(test)]
    pub(crate) fn test_revealing(&self, cx: &App) -> Option<(String, String)> {
        self.providers.read(cx).reveal.clone()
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
            let mut handles: Vec<_> = self.controls[..6].to_vec();
            handles.push(self.controls[10].clone());
            if !self.busy && self.snapshot.is_some() {
                handles.push(self.workers_toggle.clone());
                if self.workers_open {
                    for row in &self.workers {
                        handles.extend(row.fields.iter().map(|field| field.focus_handle(cx)));
                        handles.push(row.remove.clone());
                    }
                    handles.push(self.worker_add.clone());
                }
            }
            handles.extend([self.controls[7].clone(), self.controls[6].clone()]);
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
            vec![0, 1, 2, 3, 4, 5, 10, 7, 6]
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
            .when(!label.is_empty(), |s| s.child(label.to_string()))
    }
}
// one width and gutter keep every section aligned, including its fixed footer.
pub(crate) fn content_column() -> ev_gui::Div {
    div().w_full().max_w(px(928.)).mx_auto().px_6()
}

pub(crate) fn section_title(title: &str) -> ev_gui::Div {
    div()
        .text_size(px(14.))
        .font_weight(ev_gui::FontWeight::SEMIBOLD)
        .mb_3()
        .child(title.to_string())
}

impl Settings {
    fn preference(
        &self,
        id: usize,
        title: &str,
        description: &str,
        on: bool,
        cx: &mut Context<Self>,
    ) -> ev_gui::Div {
        div()
            .flex()
            .items_center()
            .gap_6()
            .p(px(20.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(title.to_string())
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::muted())
                            .child(description.to_string()),
                    ),
            )
            .child(
                self.button(id, "", self.editable(), cx)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_1()
                    .py_1()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::muted())
                            .child(if on { "On" } else { "Off" }),
                    )
                    .child(
                        div()
                            .w(px(34.))
                            .h(px(20.))
                            .px(px(3.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .bg(if on {
                                theme::accent()
                            } else {
                                theme::selected()
                            })
                            .when(on, ev_gui::Styled::justify_end)
                            .child(div().size(px(14.)).rounded_full().bg(theme::ground())),
                    ),
            )
    }

    fn general(&self, cx: &mut Context<Self>) -> ev_gui::Div {
        div().flex_1().min_h_0().flex().flex_col()
            .child(div().id("settings-form").debug_selector(|| "settings-form".into())
                .flex_1().min_h_0().overflow_y_scroll()
                .child(content_column().pb_8()
                    .child(section_title("Preferences"))
                    .child(div().rounded_lg().border_1().border_color(theme::border()).bg(theme::raised())
                        .child(self.preference(5, "Notification sounds", "Play sounds for other sessions at the alert volume.", !self.sounds_off, cx))
                        .child(div().border_t_1().border_color(theme::border())
                            .child(self.preference(10, "System-wide dictation", "Hold left Option-Space in any app to type into the focused field.", self.dictation_on, cx)))
                        .child(div().px_5().pb(px(20.)).text_size(px(12.)).text_color(theme::muted())
                            .child("Dictation asks for Accessibility and Microphone access. It sees every keystroke’s keycode and modifiers, never the text. Off by default.")))
                    .child(div().mt(px(32.)).child(section_title("Connections"))
                        .child(self.workers_section(cx)))))
            .child(div().flex_shrink_0().border_t_1().border_color(theme::border())
                .child(content_column().py_3().flex().flex_wrap().items_center().gap_2()
                    .child(div().flex_1().text_size(px(12.)).text_color(theme::muted())
                        .child(if self.status.is_empty() { if self.dirty(cx) { "Unsaved changes" } else { "Preferences for this viewer" }.to_string() } else { self.status.clone() }))
                    .child(self.button(7, if self.conflict { "Reload (conflict)" } else { "Reload" }, !self.busy, cx))
                    .child(self.button(6, if self.busy { "Working..." } else { "Save changes" }, !self.busy && self.dirty(cx), cx).bg(theme::selected()))))
    }
}

impl Settings {
    fn navigation(&self, cx: &mut Context<Self>) -> ev_gui::Div {
        use crate::icons::{Icon, icon};
        div()
            .w(px(200.))
            .h_full()
            .flex_shrink_0()
            .bg(theme::panel())
            .border_r_1()
            .border_color(theme::border())
            .px_3()
            .pt_4()
            .flex()
            .flex_col()
            .gap_1()
            .when(self.embedded, |s| s.pt(px(theme::BAR + 16.)))
            .child(
                div()
                    .px_3()
                    .mb_3()
                    .text_size(px(12.))
                    .text_color(theme::muted())
                    .child("Settings"),
            )
            .children(
                [
                    (0, "General", Tab::General, Icon::ListChecks),
                    (1, "Providers", Tab::Providers, Icon::Plug),
                    (2, "Defaults", Tab::Defaults, Icon::CircleDot),
                    (3, "Shortcuts", Tab::Shortcuts, Icon::Keyboard),
                ]
                .into_iter()
                .map(|(id, label, tab, glyph)| {
                    self.button(id, "", !self.confirming, cx)
                        .flex()
                        .items_center()
                        .gap_3()
                        .text_color(if self.tab == tab {
                            theme::text()
                        } else {
                            theme::muted()
                        })
                        .when(self.tab == tab, |s| s.bg(theme::selected()))
                        .child(icon(
                            glyph,
                            16.,
                            if self.tab == tab {
                                theme::accent()
                            } else {
                                theme::muted()
                            },
                        ))
                        .child(label)
                }),
            )
            .child(div().flex_1())
            .child(
                self.button(
                    4,
                    if self.embedded {
                        "Back to app"
                    } else {
                        "Close settings"
                    },
                    true,
                    cx,
                )
                .text_color(theme::muted())
                .mb_3(),
            )
            .pb_4()
    }
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        theme::set_appearance(window.appearance());
        let (title, description) = match self.tab {
            Tab::General => (
                "General",
                "Notifications, dictation, and remote workers for this viewer.",
            ),
            Tab::Providers => (
                "Providers",
                "Manage model connections and authentication on each machine.",
            ),
            Tab::Defaults => (
                "Defaults",
                "Choose the models and behavior used for new work.",
            ),
            Tab::Shortcuts => (
                "Keyboard shortcuts",
                "Customize the keys for common actions in this viewer.",
            ),
        };
        div().size_full().flex().font_family(theme::SANS).text_size(px(13.))
            .bg(theme::ground()).text_color(theme::text()).capture_key_down(cx.listener(Self::key))
            .child(self.navigation(cx))
            .child(div().flex_1().min_w_0().h_full().flex().flex_col()
                .child(content_column().pt_8().pb_8().flex_shrink_0()
                    .child(div().text_size(px(24.)).font_weight(ev_gui::FontWeight::SEMIBOLD).child(title))
                    .child(div().mt_2().text_color(theme::muted()).child(description)))
                .when(self.confirming, |s| s.child(content_column().pb_4()
                    .child(div().p_4().rounded_lg().bg(theme::raised()).border_1().border_color(theme::accent())
                        .child("Unsaved settings. Keep editing to save in each tab, or discard all edits.")
                        .child(div().mt_3().flex().flex_wrap().gap_2()
                            .child(self.button(8, "Keep editing", true, cx))
                            .child(self.button(9, "Discard and close", !self.busy && !self.providers.read(cx).is_busy(), cx))))))
                .when(self.tab == Tab::General, |s| s.child(self.general(cx)))
                .when(matches!(self.tab, Tab::Providers | Tab::Defaults), |s| s.child(self.providers.clone()))
                .when(self.tab == Tab::Shortcuts, |s| s.child(self.shortcuts.clone())))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[ev_gui::test]
    fn general_tab_order_follows_preferences_workers_and_footer(cx: &mut ev_gui::TestAppContext) {
        let (view, cx) = cx.add_window_view(Settings::embedded);
        cx.run_until_parked();
        cx.update(|window, cx| window.focus(&view.read(cx).controls[5]));
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| assert!(view.read(cx).controls[10].is_focused(window)));
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| assert!(view.read(cx).workers_toggle.is_focused(window)));
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| assert!(view.read(cx).controls[7].is_focused(window)));
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| assert!(view.read(cx).controls[6].is_focused(window)));
        cx.simulate_keystrokes("shift-tab");
        cx.update(|window, cx| assert!(view.read(cx).controls[7].is_focused(window)));
    }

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
