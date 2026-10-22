//! Local disk settings; independent of the selected server.
pub(crate) mod store;
use crate::{
    editor::Editor,
    icons::{self, Icon},
    theme,
};
use gpui::{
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
enum SettingsEvent {
    CloseSaved,
    RestoreFocus,
}
impl gpui::EventEmitter<SettingsEvent> for Settings {}
pub struct Closed;
impl gpui::EventEmitter<Closed> for Settings {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    General,
    Shortcuts,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CloseIntent {
    Settings,
    Window,
    Quit,
}

/// The focus index of the notification sounds switch, after the header's.
const SOUNDS: usize = 13;
const EFFORT_LABELS: [&str; 5] = ["Use default", "Minimal", "Low", "Medium", "High"];
const EFFORTS: [&str; 5] = ["", "minimal", "low", "medium", "high"];
// these independent flags describe the form, disk operation, and transient UI.
#[allow(clippy::struct_excessive_bools)]
pub struct Settings {
    embedded: bool,
    tab: Tab,
    shortcuts: Entity<crate::shortcuts::Shortcuts>,
    scroll: gpui::ScrollHandle,
    model_scroll: gpui::ScrollHandle,
    menu_height: gpui::Pixels,
    fields: Vec<Entity<Editor>>,
    controls: Vec<gpui::FocusHandle>,
    off: bool,
    sounds_off: bool,
    snapshot: Option<store::Snapshot>,
    status: String,
    conflict: bool,
    confirming: bool,
    close_after_save: bool,
    effort_open: bool,
    model_open: Option<usize>,
    model_index: usize,
    models: Vec<String>,
    effort_index: usize,
    busy: bool,
    close_intent: CloseIntent,
    visible: bool,
    _subscriptions: Vec<Subscription>,
}
impl Settings {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(false, window, cx)
    }
    pub fn embedded(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(true, window, cx)
    }
    fn build(embedded: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let fields: Vec<_> = (0..4)
            .map(|_| cx.new(|cx| Editor::new("Use default", cx).single_line()))
            .collect();

        let mut subscriptions = Vec::new();
        for (index, field) in fields.iter().enumerate() {
            subscriptions.push(cx.observe(field, move |this, _, cx| {
                if this.model_open == Some(index) {
                    this.model_index = this.models.len() + 1;
                }
                cx.notify();
            }));
        }
        subscriptions.push(cx.subscribe_in(
            &cx.entity(),
            window,
            |this, _, event: &SettingsEvent, window, cx| match event {
                SettingsEvent::CloseSaved => {
                    this.finish_close(window, cx);
                }
                SettingsEvent::RestoreFocus => {
                    if this.visible
                        && this.tab == Tab::General
                        && let Some(handle) = this.handles(cx).first()
                    {
                        window.focus(handle);
                    }
                }
            },
        ));
        if !embedded {
            let weak = cx.weak_entity();
            window.on_window_should_close(cx, move |_, cx| {
                weak.update(cx, Settings::allow_close).unwrap_or(true)
            });
        }
        let mut this = Self {
            embedded,
            tab: Tab::General,
            shortcuts: cx.new(crate::shortcuts::Shortcuts::new),
            scroll: gpui::ScrollHandle::new(),
            model_scroll: gpui::ScrollHandle::new(),
            menu_height: px(260.),
            controls: (0..14).map(|_| cx.focus_handle()).collect(),
            fields,
            off: false,
            sounds_off: false,
            snapshot: None,
            status: String::new(),
            conflict: false,
            confirming: false,
            close_after_save: false,
            effort_open: false,
            model_open: None,
            model_index: 0,
            models: Vec::new(),
            effort_index: 0,
            busy: false,
            close_intent: CloseIntent::Settings,
            visible: !embedded,
            _subscriptions: subscriptions,
        };
        window.focus(&this.controls[4]);
        this.load(cx);
        this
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
    fn allow_close(&mut self, cx: &mut Context<Self>) -> bool {
        self.dismiss_transients(cx);
        if self.shortcuts.read(cx).busy(cx) {
            self.tab = Tab::Shortcuts;
            cx.notify();
            return false;
        }
        if self.blocks_close(cx) {
            self.tab = Tab::General;
            self.confirming = true;
            self.effort_open = false;
            self.model_open = None;
            self.sync_enabled(cx);
            cx.notify();
            false
        } else {
            true
        }
    }
    pub fn blocks_close(&self, cx: &App) -> bool {
        self.busy || self.dirty(cx) || self.shortcuts.read(cx).busy(cx)
    }
    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.visible = true;
        if self.tab == Tab::Shortcuts {
            self.shortcuts
                .update(cx, |panel, cx| panel.focus(window, cx));
        } else if let Some(handle) = self.handles(cx).first() {
            window.focus(handle);
        }
    }
    pub fn deactivate(&mut self, cx: &mut Context<Self>) {
        self.visible = false;
        self.dismiss_transients(cx);
    }
    fn dismiss_transients(&mut self, cx: &mut Context<Self>) {
        self.shortcuts
            .update(cx, crate::shortcuts::Shortcuts::deactivate);
        self.effort_open = false;
        self.model_open = None;
    }
    fn switch_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.deactivate(cx);
        self.tab = tab;
        self.focus(window, cx);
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
    fn discard_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.busy {
            if let Some(snapshot) = self.snapshot.clone() {
                self.finish(Ok(snapshot), cx);
            }
            self.finish_close(window, cx);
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
        if busy {
            self.effort_open = false;
            self.model_open = None;
        }
        self.sync_enabled(cx);
        cx.notify();
    }
    fn handles(&self, cx: &App) -> Vec<gpui::FocusHandle> {
        if self.busy {
            return Vec::new();
        }
        if self.confirming {
            let mut handles = vec![self.controls[7].clone(), self.controls[8].clone()];
            if self.dirty(cx) {
                handles.push(self.controls[9].clone());
            }
            return handles;
        }
        let mut h = Vec::new();
        if self.snapshot.is_some() {
            h.push(self.controls[4].clone());
            h.push(self.controls[5].clone());
            h.push(self.controls[0].clone());
            if !self.off {
                h.push(self.controls[6].clone());
                h.push(self.fields[3].focus_handle(cx));
            }
            h.push(self.controls[SOUNDS].clone());
        }
        if self.conflict || self.snapshot.is_none() {
            h.push(self.controls[2].clone());
        }
        h.push(self.controls[3].clone());
        if self.snapshot.is_some() && self.dirty(cx) {
            h.push(self.controls[1].clone());
        }
        h.extend([self.controls[10].clone(), self.controls[11].clone()]);
        if self.embedded {
            h.push(self.controls[12].clone());
        }
        h
    }
    fn key(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab == Tab::Shortcuts {
            if self
                .shortcuts
                .update(cx, |panel, cx| panel.capture_recorded_key(event, cx))
            {
                cx.stop_propagation();
                return;
            }
            self.header_key(event, window, cx);
            return;
        }
        let key = event.keystroke.key.as_str();
        if event.keystroke.modifiers.platform && key == "s" {
            self.save(cx);
            cx.stop_propagation();
            return;
        }
        if self.model_menu_key(key, window, cx) || self.effort_menu_key(key, window, cx) {
            return;
        }
        self.form_key(event, window, cx);
    }
    fn model_menu_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(field) = self.model_open
            && matches!(key, "up" | "down" | "enter" | "escape" | "tab")
        {
            let count = self.models.len() + 2;
            match key {
                "up" => self.model_index = (self.model_index + count - 1) % count,
                "down" => self.model_index = (self.model_index + 1) % count,
                "enter" => self.select_model(field, window, cx),
                _ => self.dismiss_model(window, cx),
            }
            self.model_scroll.scroll_to_item(self.model_index);
            cx.notify();
            cx.stop_propagation();
            return true;
        }
        false
    }
    fn effort_menu_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.effort_open && matches!(key, "up" | "down" | "enter" | "escape") {
            match key {
                "up" => self.effort_index = (self.effort_index + 4) % 5,
                "down" => self.effort_index = (self.effort_index + 1) % 5,
                "enter" => self.select_effort(self.effort_index, cx),
                _ => self.effort_open = false,
            }
            window.focus(&self.controls[5]);
            cx.notify();
            cx.stop_propagation();
            return true;
        }
        false
    }
    fn form_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let handles = self.handles(cx);
        if handles.is_empty() {
            return;
        }
        if key == "tab" {
            self.focus_next(event.keystroke.modifiers.shift, window, cx);
        } else if matches!(key, "space" | "enter")
            || (key == "down" && self.controls[5].is_focused(window))
        {
            self.activate_focused(window, cx);
        } else if key == "escape" && !self.confirming && self.embedded {
            if self.allow_close(cx) {
                self.finish_close(window, cx);
            }
            cx.stop_propagation();
        } else if key == "escape" {
            self.confirming = false;
            self.close_intent = CloseIntent::Settings;
            self.sync_enabled(cx);
            if let Some(handle) = self.handles(cx).first() {
                window.focus(handle);
            }
            cx.notify();
        }
    }
    fn activate_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.controls.iter().position(|h| h.is_focused(window)) {
            self.activate(i, window, cx);
            cx.stop_propagation();
        }
    }
    fn focus_next(&mut self, reverse: bool, window: &mut Window, cx: &mut Context<Self>) {
        let handles = self.handles(cx);
        let focused = handles.iter().position(|h| h.is_focused(window));
        self.effort_open = false;
        let next = match focused {
            Some(i) if reverse => (i + handles.len() - 1) % handles.len(),
            Some(i) => (i + 1) % handles.len(),
            None if reverse => handles.len() - 1,
            None => 0,
        };
        window.focus(&handles[next]);
        cx.stop_propagation();
    }
    fn activate(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if (10..SOUNDS).contains(&i) {
            self.activate_header(i, window, cx);
            return;
        }
        if !self
            .controls
            .get(i)
            .is_some_and(|handle| self.handles(cx).contains(handle))
        {
            return;
        }
        match i {
            0 => self.toggle_updates(window, cx),
            SOUNDS => self.sounds_off = !self.sounds_off,
            1 => self.save(cx),
            2 => self.load(cx),
            3 => {
                if self.allow_close(cx) {
                    self.finish_close(window, cx);
                }
            }
            4 | 6 => self.open_model(if i == 4 { 0 } else { 2 }, window, cx),
            5 => {
                self.model_open = None;
                self.effort_open = !self.effort_open;
                self.effort_index = EFFORTS
                    .iter()
                    .position(|v| *v == self.fields[1].read(cx).text())
                    .unwrap_or(0);
            }
            7 => {
                self.confirming = false;
                self.close_intent = CloseIntent::Settings;
                self.sync_enabled(cx);
                window.focus(&self.controls[4]);
            }
            8 => self.discard_and_close(window, cx),
            9 => {
                self.close_after_save = true;
                self.save(cx);
            }
            _ => {}
        }
        cx.notify();
    }
    fn toggle_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.off && self.changed_invalid_budget(cx) {
            self.status = "Fix runs per hour before disabling automatic updates.".into();
            window.focus(&self.fields[3].focus_handle(cx));
            cx.notify();
            return;
        }
        self.off = !self.off;
        self.sync_enabled(cx);
    }
    fn open_model(&mut self, field: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.confirming {
            return;
        }
        self.effort_open = false;
        self.model_open = Some(field);
        self.model_index = self
            .models
            .iter()
            .position(|v| v == self.fields[field].read(cx).text())
            .map_or_else(
                || {
                    if self.fields[field].read(cx).text().trim().is_empty() {
                        0
                    } else {
                        self.models.len() + 1
                    }
                },
                |i| i + 1,
            );
        self.model_scroll.scroll_to_item(self.model_index);
        window.focus(&self.fields[field].focus_handle(cx));
    }
    fn dismiss_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(field) = self.model_open.take() {
            window.focus(&self.controls[if field == 0 { 4 } else { 6 }]);
        }
        cx.notify();
    }
    fn select_model(&mut self, field: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.confirming {
            return;
        }
        let value = if self.model_index == 0 {
            String::new()
        } else if let Some(value) = self.models.get(self.model_index - 1) {
            value.clone()
        } else {
            self.fields[field].read(cx).text().to_string()
        };
        self.fields[field].update(cx, |e, cx| e.set_text(&value, cx));
        self.dismiss_model(window, cx);
    }
    fn select_effort(&mut self, i: usize, cx: &mut Context<Self>) {
        if self.busy || self.confirming {
            return;
        }
        self.fields[1].update(cx, |e, cx| e.set_text(EFFORTS[i], cx));
        self.effort_open = false;
    }
    fn changed_invalid_budget(&self, cx: &App) -> bool {
        let value = self.fields[3].read(cx).text().trim();
        let changed = self
            .snapshot
            .as_ref()
            .is_none_or(|s| s.form.budget != value);
        changed && !value.is_empty() && value.parse::<i64>().ok().is_none_or(|n| n <= 0)
    }
    fn sync_enabled(&mut self, cx: &mut Context<Self>) {
        for (i, field) in self.fields.iter().enumerate() {
            let enabled =
                !(self.busy || self.confirming || self.snapshot.is_none() || (self.off && i >= 2));
            field.update(cx, |e, cx| e.set_enabled(enabled, cx));
        }
    }
    fn form(&self, cx: &App) -> store::Form {
        store::Form {
            model: self.fields[0].read(cx).text().trim().into(),
            effort: self.fields[1].read(cx).text().trim().into(),
            routine_model: self.fields[2].read(cx).text().trim().into(),
            budget: self.fields[3].read(cx).text().trim().into(),
            off: self.off,
            sounds_off: self.sounds_off,
        }
    }
    fn load(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.set_busy(true, cx);
        let path = self.snapshot.as_ref().map(|snapshot| snapshot.path.clone());
        let task = cx.background_executor().spawn(async move {
            let snapshot = path.map_or_else(store::path, Ok).and_then(store::load);
            let models = snapshot
                .as_ref()
                .map_or_else(|_| Vec::new(), |s| store::models(&s.path));
            (snapshot, models)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.models = result.1;
                this.finish(result.0, cx);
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
                self.sounds_off = f.sounds_off;
                self.snapshot = Some(snapshot);
                self.status.clear();
                self.conflict = false;
                self.confirming =
                    self.close_intent != CloseIntent::Settings && !self.close_after_save;
            }
            Err(e) => self.status = e,
        }
        self.sync_enabled(cx);
        cx.notify();
    }
    fn save(&mut self, cx: &mut Context<Self>) {
        if self.busy || !self.dirty(cx) {
            return;
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let form = self.form(cx);
        if let Err(e) = store::validate_changes(&snapshot.form, &form) {
            self.status = e;
            self.close_after_save = false;
            self.confirming = false;
            self.close_intent = CloseIntent::Settings;
            self.sync_enabled(cx);
            cx.emit(SettingsEvent::RestoreFocus);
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
                        this.status = "Saved. Restart the local server to apply.".into();
                        if this.close_after_save {
                            this.close_after_save = false;
                            cx.emit(SettingsEvent::CloseSaved);
                        }
                    }
                    Err(error) => {
                        this.conflict = error == "Settings changed on disk. Reload before saving";
                        this.close_after_save = false;
                        this.status = error;
                        this.confirming = false;
                        this.close_intent = CloseIntent::Settings;
                        this.sync_enabled(cx);
                        cx.emit(SettingsEvent::RestoreFocus);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
impl Settings {
    fn activate_header(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        match i {
            10 => self.switch_tab(Tab::General, window, cx),
            11 if !self.confirming => {
                self.switch_tab(Tab::Shortcuts, window, cx);
                window.focus(&self.controls[11]);
            }
            12 if self.allow_close(cx) => self.finish_close(window, cx),
            _ => {}
        }
    }
    fn header_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        if key == "tab"
            && event.keystroke.modifiers.shift
            && self.shortcuts.read(cx).search_focused(window, cx)
        {
            window.focus(&self.controls[if self.embedded { 12 } else { 11 }]);
            cx.stop_propagation();
            return;
        }
        let Some(i) = (10..13).find(|i| self.controls[*i].is_focused(window)) else {
            return;
        };
        match key {
            "enter" | "space" => self.activate_header(i, window, cx),
            "tab" if event.keystroke.modifiers.shift => {
                let previous = if i == 10 {
                    if self.embedded { 12 } else { 11 }
                } else {
                    i - 1
                };
                window.focus(&self.controls[previous]);
            }
            "tab" if i == 10 || (i == 11 && self.embedded) => {
                window.focus(&self.controls[i + 1]);
            }
            "tab" => self.focus(window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }
    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_none()
            .px_8()
            .py_3()
            .when(self.embedded, |s| {
                s.pt(px(crate::layout::Panes::chrome_inset(cx)))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(self.embedded, |s| {
                        s.child(self.button(12, "Back", true, cx))
                    })
                    .child(div().text_size(px(18.)).child("Settings")),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .mt_3()
                    .child(
                        self.button(10, "General", true, cx)
                            .when(self.tab == Tab::General, |s| s.bg(theme::selected())),
                    )
                    .child(
                        self.button(11, "Shortcuts", !self.confirming, cx)
                            .when(self.tab == Tab::Shortcuts, |s| s.bg(theme::selected())),
                    ),
            )
    }
    fn button(
        &self,
        id: usize,
        label: &str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(("settings-action", id))
            .track_focus(&self.controls[id])
            .px_3()
            .py_1p5()
            .rounded_md()
            .border_1()
            .border_color(gpui::transparent_black())
            .focus(|s| s.border_color(theme::accent()))
            .text_color(if enabled {
                theme::text()
            } else {
                theme::faint()
            })
            .when(enabled, |s| {
                s.cursor_pointer().hover(|s| s.bg(theme::hover()))
            })
            .when(enabled && matches!(id, 1 | 9), |s| {
                s.bg(theme::accent()).text_color(gpui::rgb(0x0020_1708))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if enabled {
                    window.focus(&this.controls[id]);
                    this.activate(id, window, cx);
                }
            }))
            .child(label.to_string())
    }
    fn row(&self, i: usize, label: &str, cx: &mut Context<Self>) -> gpui::Div {
        let enabled =
            !(self.busy || self.confirming || self.snapshot.is_none() || (self.off && i >= 2));
        let control = div()
            .id(("settings-field", i))
            .track_focus(&self.fields[i].focus_handle(cx))
            .w(px(238.))
            .min_w_0()
            .flex()
            .items_center()
            .gap_1()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(theme::panel())
            .border_1()
            .border_color(gpui::transparent_black())
            .when(enabled, |s| s.focus(|s| s.border_color(theme::accent())))
            .child(div().flex_1().min_w_0().child(self.fields[i].clone()));
        let mut row = div().flex().flex_col().gap_1().child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_4()
                .text_color(if enabled {
                    theme::text()
                } else {
                    theme::faint()
                })
                .child(label.to_string())
                .child(control),
        );
        let value = self.fields[i].read(cx).text();
        if i == 3
            && !value.trim().is_empty()
            && value.trim().parse::<i64>().ok().is_none_or(|n| n <= 0)
        {
            row = row.child(
                div()
                    .text_size(px(11.))
                    .text_color(theme::danger())
                    .text_right()
                    .child("Enter a positive whole number, or use default."),
            );
        }
        if i != 3 && value.chars().any(char::is_control) {
            row = row.child(
                div()
                    .text_size(px(11.))
                    .text_color(theme::danger())
                    .text_right()
                    .child("Enter a single-line model ID."),
            );
        }
        row
    }
    fn model_picker(&self, field: usize, cx: &mut Context<Self>) -> gpui::Div {
        let enabled =
            !(self.busy || self.confirming || self.snapshot.is_none() || (field == 2 && self.off));
        let value = self.fields[field].read(cx).text().to_string();
        let mut picker = div().relative().w(px(238.)).min_w_0().child(
            self.button(if field == 0 { 4 } else { 6 }, "", enabled, cx)
                .w_full()
                .min_w_0()
                .bg(theme::panel())
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(if value.is_empty() {
                            "Use default".to_string()
                        } else {
                            value.clone()
                        }),
                )
                .child(icons::icon(Icon::ChevronDown, 14., theme::muted())),
        );
        if self.model_open == Some(field) {
            picker = picker.child(gpui::deferred(
                gpui::anchored()
                    .snap_to_window()
                    .child(self.model_menu(field, cx)),
            ));
        }
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .text_color(if enabled {
                theme::text()
            } else {
                theme::faint()
            })
            .child("Model")
            .child(picker)
    }
    fn model_menu(&self, field: usize, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let value = self.fields[field].read(cx).text().to_string();
        let options = std::iter::once("Use default".to_string())
            .chain(self.models.iter().cloned())
            .chain(std::iter::once("Use custom model ID".to_string()));
        div()
            .id("settings-model-menu")
            .debug_selector(|| "settings-model-menu".into())
            .w(px(300.))
            .max_h(self.menu_height)
            .flex()
            .flex_col()
            .p_1()
            .rounded_lg()
            .bg(theme::raised())
            .border_1()
            .border_color(theme::border())
            .shadow_md()
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.dismiss_model(window, cx)))
            .child(
                div()
                    .px_3()
                    .py_2()
                    .text_size(px(11.))
                    .text_color(theme::muted())
                    .child("Choose a local model or enter a custom ID"),
            )
            .child(
                div()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(theme::panel())
                    .child(self.fields[field].clone()),
            )
            .child(
                div()
                    .id(("model-options", field))
                    .min_h_0()
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.model_scroll)
                    .children(options.enumerate().map(|(index, label)| {
                        let selected = if index == 0 {
                            value.is_empty()
                        } else {
                            self.models.get(index - 1).is_some_and(|v| v == &value)
                        };
                        div()
                            .id(("model-option", index))
                            .debug_selector(move || format!("settings-model-option-{index}"))
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .flex()
                            .items_center()
                            .gap_2()
                            .cursor_pointer()
                            .when(index == self.model_index, |s| s.bg(theme::selected()))
                            .hover(|s| s.bg(theme::hover()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.model_index = index;
                                this.select_model(field, window, cx);
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(label),
                            )
                            .when(selected, |s| {
                                s.child(icons::icon(Icon::Check, 14., theme::accent()))
                            })
                    })),
            )
    }
    fn effort(&self, cx: &mut Context<Self>) -> gpui::Div {
        let value = self.fields[1].read(cx).text().to_string();
        let label = EFFORT_LABELS[EFFORTS.iter().position(|v| *v == value).unwrap_or(0)];
        let mut picker = div().relative().w(px(238.)).child(
            self.button(
                5,
                label,
                !self.busy && !self.confirming && self.snapshot.is_some(),
                cx,
            )
            .w_full()
            .bg(theme::panel())
            .flex()
            .justify_between()
            .child(icons::icon(Icon::ChevronDown, 14., theme::muted())),
        );
        if self.effort_open {
            picker = picker.child(gpui::deferred(
                gpui::anchored().snap_to_window().child(
                    div()
                        .id("settings-effort-menu")
                        .debug_selector(|| "settings-effort-menu".into())
                        .w(px(238.))
                        .max_h(self.menu_height)
                        .overflow_y_scroll()
                        .p_1()
                        .rounded_md()
                        .bg(theme::raised())
                        .border_1()
                        .border_color(theme::border())
                        .shadow_md()
                        .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                            this.effort_open = false;
                            window.focus(&this.controls[5]);
                            cx.notify();
                        }))
                        .children(EFFORTS.iter().enumerate().map(|(i, value)| {
                            div()
                                .id(("effort-option", i))
                                .px_3()
                                .py_2()
                                .rounded_md()
                                .cursor_pointer()
                                .when(i == self.effort_index, |s| s.bg(theme::selected()))
                                .hover(|s| s.bg(theme::hover()))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    window.focus(&this.controls[5]);
                                    this.select_effort(i, cx);
                                    cx.notify();
                                }))
                                .flex()
                                .justify_between()
                                .child(EFFORT_LABELS[i])
                                .when(*value == self.fields[1].read(cx).text(), |s| {
                                    s.child(icons::icon(Icon::Check, 14., theme::accent()))
                                })
                                .into_any_element()
                        })),
                ),
            ));
        }
        div()
            .flex()
            .justify_between()
            .items_center()
            .child("Reasoning effort")
            .child(picker)
    }
    fn section_heading(title: &str, description: &str) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(title.to_string()),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme::muted())
                    .child(description.to_string()),
            )
    }
    fn form_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("settings-form")
            .debug_selector(|| "settings-form".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(
                div()
                    .px_8()
                    .py_3()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(Self::section_heading(
                                "Sessions",
                                "Defaults for new sessions.",
                            ))
                            .child(self.model_picker(0, cx))
                            .child(self.effort(cx)),
                    )
                    .child(
                        div()
                            .pt_4()
                            .border_t_1()
                            .border_color(theme::border())
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(Self::section_heading(
                                "Background work",
                                "Session titles, summaries, and memory consolidation.",
                            ))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .id("automatic-updates-label")
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.activate(0, window, cx);
                                            }))
                                            .child("Automatic updates"),
                                    )
                                    .child(self.routines_toggle(cx)),
                            )
                            .child(self.model_picker(2, cx))
                            .child(self.row(3, "Runs per hour", cx)),
                    )
                    .child(
                        div()
                            .pt_4()
                            .border_t_1()
                            .border_color(theme::border())
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(Self::section_heading(
                                "Notifications",
                                "Sounds for other sessions, at the alert volume.",
                            ))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .id("notification-sounds-label")
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.activate(SOUNDS, window, cx);
                                            }))
                                            .child("Sounds"),
                                    )
                                    .child(self.switch(
                                        "notification-sounds",
                                        SOUNDS,
                                        !self.sounds_off,
                                        cx,
                                    )),
                            ),
                    ),
            )
    }
    fn routines_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        self.switch("routines-enabled", 0, !self.off, cx)
    }
    fn switch(
        &self,
        id: &'static str,
        control: usize,
        on: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(id)
            .track_focus(&self.controls[control])
            .w(px(36.))
            .h(px(22.))
            .p(px(3.))
            .rounded_full()
            .border_1()
            .border_color(gpui::transparent_black())
            .focus(|s| s.border_color(theme::text()))
            .bg(if on {
                theme::accent()
            } else {
                theme::selected()
            })
            .flex()
            .items_center()
            .when(on, gpui::Styled::justify_end)
            .when(
                self.busy || self.confirming || self.snapshot.is_none(),
                |s| s.opacity(0.4),
            )
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.controls[control]);
                this.activate(control, window, cx);
            }))
            .child(div().size(px(14.)).rounded_full().bg(theme::raised()))
    }
    fn footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let enabled = !self.busy;
        div()
            .id("settings-footer")
            .debug_selector(|| "settings-footer".into())
            .flex_none()
            .px_8()
            .py_4()
            .border_t_1()
            .border_color(theme::border())
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_size(px(11.))
                    .text_color(theme::muted())
                    .child(if self.status.is_empty() {
                        self.snapshot.as_ref().map_or_else(
                            || "Applies after restarting the local server.".to_string(),
                            |snapshot| {
                                format!(
                                    "{} (restart server to apply)",
                                    crate::inspector::tilde(&snapshot.path.to_string_lossy())
                                )
                            },
                        )
                    } else {
                        self.status.clone()
                    }),
            )
            .child(if self.confirming {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child("Save changes before closing?")
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_1()
                            .child(self.button(7, "Keep editing", enabled, cx))
                            .child(self.button(8, "Discard", enabled, cx))
                            .child(self.button(9, "Save", enabled && self.dirty(cx), cx)),
                    )
            } else {
                div().flex().items_center().justify_end().child(
                    div()
                        .flex()
                        .gap_2()
                        .when(self.conflict || self.snapshot.is_none(), |s| {
                            s.child(self.button(
                                2,
                                if self.conflict { "Reload" } else { "Retry" },
                                enabled,
                                cx,
                            ))
                        })
                        .child(self.button(3, "Cancel", enabled, cx))
                        .child(self.button(
                            1,
                            "Save",
                            enabled && self.snapshot.is_some() && self.dirty(cx),
                            cx,
                        )),
                )
            })
    }
}
impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        theme::set_appearance(window.appearance());
        self.menu_height = (window.viewport_size().height - px(24.))
            .min(px(260.))
            .max(px(100.));
        div()
            .font_family(theme::SANS)
            .text_size(px(13.))
            .size_full()
            .bg(theme::ground())
            .text_color(theme::text())
            .flex()
            .flex_col()
            .capture_key_down(cx.listener(Self::key))
            .capture_action(
                cx.listener(|this, _: &crate::editor::Complete, window, cx| {
                    if this.tab == Tab::General {
                        if !this.model_menu_key("tab", window, cx) {
                            this.focus_next(false, window, cx);
                        }
                    } else {
                        cx.propagate();
                    }
                }),
            )
            .capture_action(cx.listener(|this, _: &crate::editor::Send, window, cx| {
                if this.model_menu_key("enter", window, cx) {
                    return;
                }
                if this.tab == Tab::General
                    && !this.confirming
                    && this
                        .fields
                        .iter()
                        .any(|field| field.focus_handle(cx).is_focused(window))
                {
                    this.save(cx);
                } else {
                    cx.propagate();
                }
            }))
            .capture_action(
                cx.listener(|this, _: &crate::editor::Interrupt, window, cx| {
                    if !this.model_menu_key("escape", window, cx) {
                        cx.propagate();
                    }
                }),
            )
            .capture_action(cx.listener(|this, _: &crate::editor::Up, window, cx| {
                if !this.model_menu_key("up", window, cx) {
                    cx.propagate();
                }
            }))
            .capture_action(cx.listener(|this, _: &crate::editor::Down, window, cx| {
                if !this.model_menu_key("down", window, cx) {
                    cx.propagate();
                }
            }))
            .child(self.header(cx))
            .when(self.tab == Tab::General, |s| {
                s.child(self.form_body(cx)).child(self.footer(cx))
            })
            .when(self.tab == Tab::Shortcuts, |s| {
                s.child(self.shortcuts.clone())
            })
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
        view.update(cx, |this, _| this.model_open = Some(0));
        cx.update(|window, cx| window.focus(&view.read(cx).fields[0].focus_handle(cx)));
        (view, cx, path)
    }
    #[gpui::test]
    fn enter_in_budget_field_saves_settings(cx: &mut TestAppContext) {
        let (view, cx, path) = fixture(cx);
        cx.update(|window, cx| {
            cx.bind_keys(crate::editor::bindings());
            view.update(cx, |this, cx| {
                this.model_open = None;
                this.fields[3].update(cx, |e, cx| e.set_text("123", cx));
                window.focus(&this.fields[3].focus_handle(cx));
            });
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        view.read_with(cx, |this, cx| assert!(!this.dirty(cx)));
        assert_eq!(store::load(path.clone()).unwrap().form.budget, "123");
        std::fs::remove_file(path).unwrap();
    }
    #[gpui::test]
    fn enter_in_model_picker_selects_without_saving(cx: &mut TestAppContext) {
        let (view, cx, path) = fixture(cx);
        cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
        cx.simulate_input("custom-model");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        view.read_with(cx, |this, cx| {
            assert!(this.model_open.is_none());
            assert!(this.dirty(cx));
            assert_eq!(this.form(cx).model, "custom-model");
        });
        assert!(!path.exists());
    }
    #[gpui::test]
    fn embedded_cancel_emits_closed_without_removing_window(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(Settings::embedded);
        cx.run_until_parked();
        let closed = std::rc::Rc::new(std::cell::Cell::new(0));
        let observed = closed.clone();
        let _subscription = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, _: &Closed, _| {
                observed.set(observed.get() + 1);
            })
        });
        cx.update(|window, cx| {
            view.update(cx, |this, cx| this.activate(3, window, cx));
        });
        cx.run_until_parked();
        assert_eq!(closed.get(), 1);
        cx.cx.update(|cx| assert_eq!(cx.windows().len(), 1));
    }
    #[gpui::test]
    fn switching_tabs_preserves_general_and_guards_hidden_dirty_quit(cx: &mut TestAppContext) {
        let (view, cx, _) = fixture(cx);
        cx.simulate_input("retained-model");
        cx.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.switch_tab(Tab::Shortcuts, window, cx);
                this.deactivate(cx);
                assert_eq!(this.form(cx).model, "retained-model");
                assert!(this.blocks_close(cx));
                assert!(!this.request_quit(cx));
                assert!(this.tab == Tab::General);
                assert!(this.confirming);
                this.focus(window, cx);
                assert!(this.controls[7].is_focused(window));
                this.activate(7, window, cx);
                this.switch_tab(Tab::Shortcuts, window, cx);
                this.switch_tab(Tab::General, window, cx);
                assert_eq!(this.form(cx).model, "retained-model");
                assert!(this.controls[4].is_focused(window));
            });
        });
    }
    #[gpui::test]
    fn window_close_discard_preserves_other_window(cx: &mut TestAppContext) {
        window_close_preserves_other_window(cx, false);
    }
    #[gpui::test]
    fn window_close_save_preserves_other_window(cx: &mut TestAppContext) {
        window_close_preserves_other_window(cx, true);
    }
    fn window_close_preserves_other_window(cx: &mut TestAppContext, save: bool) {
        let (other, _) = cx.add_window_view(Settings::new);
        let (view, cx, path) = fixture(cx);
        cx.simulate_input("unsaved");
        cx.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.embedded = true;
                assert!(!this.request_window_close(cx));
                assert!(this.close_intent == CloseIntent::Window);
                this.activate(if save { 9 } else { 8 }, window, cx);
            });
        });
        cx.run_until_parked();
        cx.cx.update(|cx| {
            assert_eq!(cx.windows().len(), 1);
            assert!(!other.read(cx).busy);
        });
        if save {
            assert_eq!(store::load(path.clone()).unwrap().form.model, "unsaved");
            std::fs::remove_file(path).unwrap();
        }
    }

    #[gpui::test]
    fn shortcuts_keyboard_traverses_header_and_returns_from_search(cx: &mut TestAppContext) {
        let (view, cx, _) = fixture(cx);
        cx.update(|window, cx| {
            view.update(cx, |this, cx| this.activate_header(11, window, cx));
        });
        cx.simulate_keystrokes("shift-tab");
        cx.update(|window, cx| assert!(view.read(cx).controls[10].is_focused(window)));
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| assert!(view.read(cx).controls[11].is_focused(window)));
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| {
            assert!(view.read(cx).shortcuts.read(cx).search_focused(window, cx));
        });
        cx.simulate_keystrokes("shift-tab");
        cx.update(|window, cx| assert!(view.read(cx).controls[11].is_focused(window)));
    }

    #[gpui::test]
    fn hidden_save_failure_preserves_focus(cx: &mut TestAppContext) {
        save_failure_preserves_focus(cx, false);
    }
    #[gpui::test]
    fn shortcuts_save_failure_preserves_focus(cx: &mut TestAppContext) {
        save_failure_preserves_focus(cx, true);
    }
    fn save_failure_preserves_focus(cx: &mut TestAppContext, shortcuts: bool) {
        let (view, cx, path) = fixture(cx);
        cx.simulate_input("unsaved");
        std::fs::write(&path, "{}").unwrap();
        cx.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.save(cx);
                if shortcuts {
                    this.activate_header(11, window, cx);
                } else {
                    this.deactivate(cx);
                    window.focus(&this.controls[12]);
                }
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let this = view.read(cx);
            assert!(this.conflict);
            assert!(this.controls[if shortcuts { 11 } else { 12 }].is_focused(window));
        });
        std::fs::remove_file(path).unwrap();
    }

    #[gpui::test]
    fn busy_closes_menus_and_rejects_stale_choices(cx: &mut TestAppContext) {
        let (view, cx, _) = fixture(cx);
        view.update(cx, |this, cx| {
            this.effort_open = true;
            this.set_busy(true, cx);
            assert!(!this.effort_open);
            assert!(this.model_open.is_none());
            this.select_effort(4, cx);
            assert_eq!(this.form(cx).effort, "");
        });
        cx.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.models = vec!["stale".into()];
                this.model_index = 1;
                this.select_model(0, window, cx);
                assert_eq!(this.form(cx).model, "");
            });
        });
    }
    #[gpui::test]
    fn quit_requests_confirmation_before_termination(cx: &mut TestAppContext) {
        let (view, cx, _) = fixture(cx);
        cx.simulate_input("unsaved");
        view.update(cx, |this, cx| {
            assert!(!this.request_quit(cx));
            assert!(this.confirming);
            assert!(this.close_intent == CloseIntent::Quit);
        });
        cx.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.activate(7, window, cx);
                assert!(this.close_intent == CloseIntent::Settings);
                assert!(!this.confirming);
                this.set_busy(true, cx);
                assert!(!this.request_quit(cx));
                this.finish(
                    store::load(this.snapshot.as_ref().unwrap().path.clone()),
                    cx,
                );
                assert!(this.confirming);
                this.activate(7, window, cx);
                assert!(this.request_quit(cx));
            });
        });
    }
    #[gpui::test]
    fn default_window_fits_all_settings_without_scrolling(cx: &mut TestAppContext) {
        let (view, cx, _) = fixture(cx);
        cx.simulate_resize(size(px(580.), px(700.)));
        view.update(cx, |this, cx| {
            this.model_open = None;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        view.update(cx, |this, _| {
            assert_eq!(this.scroll.max_offset().height, px(0.));
        });
    }
    #[gpui::test]
    fn unrelated_save_keeps_disabled_inherited_budget(cx: &mut TestAppContext) {
        let (view, cx, path) = fixture(cx);
        std::fs::write(&path, r#"{"routines":{"off":true,"budget":0}}"#).unwrap();
        view.update(cx, |this, cx| this.finish(store::load(path.clone()), cx));
        cx.simulate_input("new-model");
        cx.simulate_keystrokes("cmd-s");
        cx.run_until_parked();
        let saved = store::load(path.clone()).unwrap();
        assert_eq!(saved.form.model, "new-model");
        assert_eq!(saved.form.budget, "0");
        std::fs::remove_file(path).unwrap();
    }
    #[gpui::test]
    fn escape_confirmation_restores_visible_focus(cx: &mut TestAppContext) {
        let (view, cx, _) = fixture(cx);
        cx.simulate_input("unsaved");
        view.update(cx, |this, cx| {
            assert!(!this.allow_close(cx));
        });
        cx.update(|window, cx| window.focus(&view.read(cx).controls[8]));
        cx.simulate_keystrokes("escape");
        cx.update(|window, cx| assert!(view.read(cx).controls[4].is_focused(window)));
        cx.update(|window, cx| view.update(cx, |this, cx| this.activate(8, window, cx)));
        cx.cx.update(|cx| assert_eq!(cx.windows().len(), 1));
    }
    #[gpui::test]
    fn opening_custom_model_preserves_value(cx: &mut TestAppContext) {
        let (view, cx, _) = fixture(cx);
        cx.simulate_input("custom/not-in-catalog");
        cx.simulate_keystrokes("escape enter enter");
        view.update(cx, |this, cx| {
            assert_eq!(this.form(cx).model, "custom/not-in-catalog");
        });
    }
    #[gpui::test]
    fn invalid_budget_cannot_be_hidden_by_toggle(cx: &mut TestAppContext) {
        let (view, cx, _) = fixture(cx);
        view.update(cx, |this, cx| {
            this.model_open = None;
            this.fields[3].update(cx, |e, cx| e.set_text("invalid", cx));
        });
        cx.update(|window, cx| view.update(cx, |this, cx| this.activate(0, window, cx)));
        view.update(cx, |this, cx| {
            assert!(!this.off);
            assert_eq!(this.form(cx).budget, "invalid");
            assert!(this.status.contains("before disabling"));
        });
    }
    #[gpui::test]
    fn keyboard_model_selection_scrolls_into_view(cx: &mut TestAppContext) {
        let (view, cx, _) = fixture(cx);
        view.update(cx, |this, _| {
            this.models = (0..40).map(|i| format!("model-{i}")).collect();
        });
        cx.simulate_keystrokes("escape enter");
        cx.update(|window, cx| window.draw(cx).clear());
        for _ in 0..30 {
            cx.simulate_keystrokes("down");
            cx.update(|window, cx| window.draw(cx).clear());
        }
        let menu = cx.debug_bounds("settings-model-menu").unwrap();
        let active = cx.debug_bounds("settings-model-option-30").unwrap();
        assert!(active.top() >= menu.top());
        assert!(active.bottom() <= menu.bottom());
        view.update(cx, |this, _| assert!(this.model_scroll.offset().y < px(0.)));
    }
    #[gpui::test]
    fn effort_menu_stays_in_short_window(cx: &mut TestAppContext) {
        let (view, cx, _) = fixture(cx);
        cx.simulate_resize(size(px(420.), px(300.)));
        view.update(cx, |this, cx| {
            this.model_open = None;
            this.effort_open = true;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let menu = cx
            .debug_bounds("settings-effort-menu")
            .expect("effort menu bounds");
        assert!(menu.top() >= px(0.) && menu.bottom() <= px(300.));
        assert!(menu.left() >= px(0.) && menu.right() <= px(420.));
    }
    #[gpui::test]
    fn background_model_menu_stays_in_window(cx: &mut TestAppContext) {
        let (view, cx, _) = fixture(cx);
        for (width, height) in [(580., 520.), (420., 300.)] {
            cx.simulate_resize(size(px(width), px(height)));
            view.update(cx, |this, cx| {
                this.model_open = Some(2);
                cx.notify();
            });
            cx.update(|window, cx| window.draw(cx).clear());
            let menu = cx.debug_bounds("settings-model-menu").expect("menu bounds");
            assert!(menu.top() >= px(0.) && menu.bottom() <= px(height));
            assert!(menu.left() >= px(0.) && menu.right() <= px(width));
        }
    }
    #[gpui::test]
    fn keyboard_can_edit_toggle_save_and_reverse(cx: &mut TestAppContext) {
        let (view, cx, path) = fixture(cx);
        cx.simulate_input("keyboard-model");
        cx.simulate_keystrokes("tab tab tab space");
        view.update(cx, |this, _| assert!(this.off));
        cx.simulate_keystrokes("tab tab tab enter");
        cx.run_until_parked();
        let saved = store::load(path.clone()).unwrap();
        assert_eq!(saved.form.model, "keyboard-model");
        assert!(saved.form.off);
        // saving removes the save control; reverse past both tab headers,
        // close and the sounds switch, and turn updates back on.
        cx.simulate_keystrokes("shift-tab shift-tab shift-tab shift-tab shift-tab enter");
        view.update(cx, |this, _| assert!(!this.off));
        cx.simulate_keystrokes("shift-tab");
        cx.update(|window, cx| {
            assert!(view.read(cx).controls[5].is_focused(window));
        });
        std::fs::remove_file(path).unwrap();
    }
    #[gpui::test]
    fn saving_canonical_budget_leaves_form_clean_and_allows_close(cx: &mut TestAppContext) {
        let (view, cx, path) = fixture(cx);
        for budget in ["01", "+1"] {
            view.update(cx, |this, cx| {
                this.fields[3].update(cx, |editor, cx| editor.set_text(budget, cx));
            });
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
    fn form_scrolls_above_pinned_footer(cx: &mut TestAppContext) {
        let (view, cx, _) = fixture(cx);

        for (width, height) in [(580., 520.), (420., 300.)] {
            cx.simulate_resize(size(px(width), px(height)));
            cx.update(|window, cx| window.draw(cx).clear());
            let form = cx.debug_bounds("settings-form").unwrap();
            let footer = cx.debug_bounds("settings-footer").unwrap();
            assert!(form.size.height > px(0.));
            if height < 520. {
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
            assert!(this.confirming);
        });
        cx.update(|window, cx| window.focus(&view.read(cx).controls[8]));
        cx.simulate_keystrokes("enter");
        cx.cx.update(|cx| assert!(cx.windows().is_empty()));
    }
    #[gpui::test]
    fn effort_picker_keyboard_commits_and_escape_preserves(cx: &mut TestAppContext) {
        let (view, cx, _) = fixture(cx);
        cx.simulate_keystrokes("tab tab enter down down enter");
        view.update(cx, |this, cx| {
            assert_eq!(this.form(cx).effort, "low");
            assert!(!this.effort_open);
        });
        cx.simulate_keystrokes("enter down escape");
        view.update(cx, |this, cx| assert_eq!(this.form(cx).effort, "low"));
        cx.simulate_keystrokes("enter up up enter");
        view.update(cx, |this, cx| assert_eq!(this.form(cx).effort, ""));
    }
    #[gpui::test]
    fn sounds_switch_saves_with_the_form(cx: &mut TestAppContext) {
        let (view, cx, path) = fixture(cx);
        cx.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.activate(SOUNDS, window, cx);
                assert!(this.form(cx).sounds_off);
                assert!(this.dirty(cx));
                this.save(cx);
            });
        });
        cx.run_until_parked();
        assert!(store::load(path).unwrap().form.sounds_off);
    }
    #[gpui::test]
    fn disabled_background_retains_values_and_skips_focus(cx: &mut TestAppContext) {
        let (view, cx, _) = fixture(cx);
        view.update(cx, |this, cx| {
            this.fields[2].update(cx, |e, cx| e.set_text("custom-background", cx));
            this.fields[3].update(cx, |e, cx| e.set_text("123", cx));
        });
        cx.simulate_keystrokes("tab tab tab space tab");
        cx.update(|window, cx| {
            let this = view.read(cx);
            assert!(this.off);
            assert!(this.controls[SOUNDS].is_focused(window));
            assert_eq!(this.form(cx).routine_model, "custom-background");
            assert_eq!(this.form(cx).budget, "123");
        });
    }
    #[gpui::test]
    fn close_save_waits_for_success_and_conflict_keeps_edits(cx: &mut TestAppContext) {
        let (view, cx, path) = fixture(cx);
        cx.simulate_input("custom-model");
        std::fs::write(&path, "{}").unwrap();
        view.update(cx, |this, cx| {
            assert!(!this.allow_close(cx));
        });
        cx.update(|window, cx| window.focus(&view.read(cx).controls[9]));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        view.update(cx, |this, cx| {
            assert!(this.conflict);
            assert!(!this.close_after_save);
            assert_eq!(this.form(cx).model, "custom-model");
            assert!(!this.confirming);
        });
        cx.cx.update(|cx| assert_eq!(cx.windows().len(), 1));
        cx.update(|window, cx| {
            let this = view.read(cx);
            assert!(this.handles(cx).iter().any(|h| h.is_focused(window)));
        });
        std::fs::remove_file(&path).unwrap();
        view.update(cx, |this, cx| {
            this.close_after_save = true;
            this.save(cx);
        });
        cx.run_until_parked();
        cx.cx.update(|cx| assert!(cx.windows().is_empty()));
        assert_eq!(
            store::load(path.clone()).unwrap().form.model,
            "custom-model"
        );
        std::fs::remove_file(path).unwrap();
    }
    #[gpui::test]
    fn command_save_and_default_reset(cx: &mut TestAppContext) {
        let (view, cx, path) = fixture(cx);
        cx.simulate_input("custom/model-id");
        cx.simulate_keystrokes("cmd-s");
        cx.run_until_parked();
        assert_eq!(
            store::load(path.clone()).unwrap().form.model,
            "custom/model-id"
        );
        cx.update(|window, cx| view.update(cx, |this, cx| this.activate(4, window, cx)));
        cx.simulate_keystrokes("down enter");
        view.update(cx, |this, cx| assert_eq!(this.form(cx).model, ""));
        cx.simulate_keystrokes("cmd-s");
        cx.run_until_parked();
        assert_eq!(store::load(path.clone()).unwrap().form.model, "");
        std::fs::remove_file(path).unwrap();
    }
    #[gpui::test]
    fn read_error_exposes_retry_and_disables_edits(cx: &mut TestAppContext) {
        let (view, cx, _) = fixture(cx);
        view.update(cx, |this, cx| {
            this.snapshot = None;
            this.finish(Err("Cannot read settings".into()), cx);
            assert_eq!(
                this.handles(cx),
                vec![
                    this.controls[2].clone(),
                    this.controls[3].clone(),
                    this.controls[10].clone(),
                    this.controls[11].clone(),
                ]
            );
        });
        cx.simulate_input("blocked");
        view.update(cx, |this, cx| assert_eq!(this.form(cx).model, ""));
    }
    #[gpui::test]
    fn conflict_reload_replaces_edits_with_current_disk_snapshot(cx: &mut TestAppContext) {
        let (view, cx, path) = fixture(cx);
        cx.simulate_input("local-edit");
        std::fs::write(&path, r#"{"model":"external-edit"}"#).unwrap();
        view.update(cx, Settings::save);
        cx.run_until_parked();
        view.update(cx, |this, cx| {
            assert!(this.conflict);
            this.load(cx);
        });
        cx.run_until_parked();
        view.update(cx, |this, cx| {
            assert!(!this.conflict);
            assert!(!this.dirty(cx));
            assert_eq!(this.form(cx).model, "external-edit");
        });
        std::fs::remove_file(path).unwrap();
    }
    #[gpui::test]
    fn model_menu_selects_local_default_and_custom_ids(cx: &mut TestAppContext) {
        let (view, cx, _) = fixture(cx);
        view.update(cx, |this, _| {
            this.models = vec!["provider/very-long-model-id".repeat(15)];
        });
        cx.simulate_keystrokes("tab enter down enter");
        view.update(cx, |this, cx| {
            assert_eq!(this.form(cx).model, this.models[0]);
            assert!(this.model_open.is_none());
        });
        cx.simulate_keystrokes("enter up enter");
        view.update(cx, |this, cx| assert_eq!(this.form(cx).model, ""));
        cx.simulate_keystrokes("enter");
        cx.simulate_input("custom/new-id");
        cx.simulate_keystrokes("enter");
        view.update(cx, |this, cx| {
            assert_eq!(this.form(cx).model, "custom/new-id");
        });
        cx.simulate_keystrokes("enter escape");
        cx.update(|window, cx| assert!(view.read(cx).controls[4].is_focused(window)));
    }
    #[gpui::test]
    fn close_save_validation_restores_editing(cx: &mut TestAppContext) {
        let (view, cx, _) = fixture(cx);
        view.update(cx, |this, cx| {
            this.fields[3].update(cx, |e, cx| e.set_text("invalid", cx));
            assert!(!this.allow_close(cx));
        });
        cx.update(|window, cx| window.focus(&view.read(cx).controls[9]));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|window, cx| {
            let this = view.read(cx);
            assert!(!this.confirming);
            assert!(!this.close_after_save);
            assert_ne!(this.status, "");
            assert!(this.handles(cx).iter().any(|h| h.is_focused(window)));
            window.focus(&this.fields[3].focus_handle(cx));
        });
        view.update(cx, |this, cx| {
            this.fields[3].update(cx, |e, cx| e.set_text("", cx));
        });
        cx.simulate_input("2");
        view.update(cx, |this, cx| assert_eq!(this.form(cx).budget, "2"));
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
