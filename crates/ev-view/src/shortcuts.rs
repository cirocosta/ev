//! viewer-local single-stroke shortcuts, owned once for all windows.
pub mod hints;
mod model;
mod store;
#[cfg(test)]
pub(crate) mod tests;

use crate::editor::Editor;
use ev_gui::{
    App, Context, Entity, FocusHandle, Focusable, Global, Subscription, Window, div, prelude::*,
};
#[cfg(test)]
pub(crate) use model::bindings;
use model::{CATALOG, Overrides};

struct Shared(Entity<Owner>);
impl Global for Shared {}

struct Owner {
    active: Overrides,
    snapshot: Option<store::Snapshot>,
    busy: bool,
    error: Option<String>,
}

/// The application actions with the keys that run them now, for the
/// palette; composer bindings stay in the box.
pub fn actions(cx: &App) -> Vec<(&'static str, String, Box<dyn ev_gui::Action>)> {
    model::CATALOG
        .iter()
        .filter(|entry| !entry.composer && entry.id != "app.palette")
        .map(|entry| {
            let key = hints::key(entry.id, cx).unwrap_or_default();
            // only the action is used here, including for unbound entries.
            let action = (entry.binding)(entry.default.unwrap_or("cmd-e"))
                .action()
                .boxed_clone();
            (entry.name, key, action)
        })
        .collect()
}

pub fn init(cx: &mut App) {
    if cx.has_global::<Shared>() {
        return;
    }
    cx.bind_keys(model::bindings(&Overrides::new()));
    let owner = cx.new(|_| Owner {
        active: Overrides::new(),
        snapshot: None,
        busy: false,
        error: None,
    });
    cx.set_global(Shared(owner.clone()));
    owner.update(cx, Owner::load);
}

impl Owner {
    fn load(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        cx.notify();
        let task = cx.background_executor().spawn(async {
            let path =
                crate::record::path("view-shortcuts.json").ok_or("Cannot locate shortcuts file")?;
            store::load(&path)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| this.finish(result, cx));
        })
        .detach();
    }

    fn save(&mut self, values: Overrides, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(snapshot) = &self.snapshot else {
            self.error = Some("Reload a valid shortcuts file before saving.".into());
            cx.notify();
            return;
        };
        if let Err(error) = model::validate(&values) {
            self.error = Some(error);
            cx.notify();
            return;
        }
        let path = snapshot.path.clone();
        let previous = snapshot.bytes.clone();
        self.busy = true;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { store::save(&path, previous.as_deref(), values) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| this.finish(result, cx));
        })
        .detach();
    }

    fn finish(&mut self, result: Result<store::Snapshot, String>, cx: &mut Context<Self>) {
        self.busy = false;
        match result {
            Ok(snapshot) => {
                self.active = snapshot.values.clone();
                self.snapshot = Some(snapshot);
                self.error = None;
                // ev-gui also refreshes all windows here, invalidating cached hint views.
                cx.clear_key_bindings();
                cx.bind_keys(model::bindings(&self.active));
                // native menu accelerators snapshot the keymap when menus are installed.
                cx.set_menus(crate::menus());
            }
            Err(error) => self.error = Some(error),
        }
        cx.notify();
    }
}

enum Edit {
    Bind(String),
    Unbind,
    Reset,
}

struct Recording {
    id: &'static str,
    candidate: Option<String>,
}

pub struct Shortcuts {
    owner: Entity<Owner>,
    search: Entity<Editor>,
    focus: FocusHandle,
    controls: Vec<FocusHandle>,
    recording: Option<Recording>,
    interceptor: Option<Subscription>,
    activation: Option<Subscription>,
    focus_loss: Option<Subscription>,
    intercepted: bool,
    _subscriptions: Vec<Subscription>,
}

impl Shortcuts {
    pub fn new(cx: &mut Context<Self>) -> Self {
        init(cx);
        let owner = cx.global::<Shared>().0.clone();
        let search = cx.new(|cx| Editor::new("Search shortcuts", cx).single_line());
        let subscriptions = vec![
            cx.observe(&owner, |this, _, cx| {
                let owner = this.owner.read(cx);
                let saved = this.recording.as_ref().is_some_and(|r| {
                    r.candidate
                        .as_ref()
                        .is_some_and(|key| owner.active.get(r.id) == Some(&Some(key.clone())))
                });
                if saved && !owner.busy && owner.error.is_none() {
                    this.deactivate(cx);
                }
                cx.notify();
            }),
            cx.observe(&search, |_, _, cx| cx.notify()),
        ];
        Self {
            owner,
            search,
            focus: cx.focus_handle(),
            controls: (0..3 + CATALOG.len() * 3)
                .map(|_| cx.focus_handle())
                .collect(),
            recording: None,
            interceptor: None,
            activation: None,
            focus_loss: None,
            intercepted: false,
            _subscriptions: subscriptions,
        }
    }

    pub fn busy(&self, cx: &App) -> bool {
        self.owner.read(cx).busy
    }

    pub fn focus(&self, window: &mut Window, cx: &App) {
        window.focus(&self.search.focus_handle(cx));
    }

    pub fn search_focused(&self, window: &Window, cx: &App) -> bool {
        self.search.focus_handle(cx).is_focused(window)
    }

    fn mutable(&self, cx: &App) -> bool {
        let owner = self.owner.read(cx);
        !owner.busy && owner.snapshot.is_some()
    }

    fn enabled(&self, id: usize, cx: &App) -> bool {
        match id {
            0 => !self.owner.read(cx).busy,
            1 => {
                self.mutable(cx)
                    && self
                        .recording
                        .as_ref()
                        .is_some_and(|r| r.candidate.is_some())
            }
            2 => true,
            _ => self.mutable(cx) && self.recording.is_none(),
        }
    }

    fn visible_controls(&self, cx: &App) -> Vec<usize> {
        if self.recording.is_some() {
            return (1..=2).filter(|id| self.enabled(*id, cx)).collect();
        }
        let query = self.search.read(cx).text().to_lowercase();
        let mut ids = vec![0];
        for (i, entry) in CATALOG.iter().enumerate() {
            let key = model::effective(entry, &self.owner.read(cx).active).unwrap_or("");
            if format!("{} {} {}", entry.name, entry.id, key)
                .to_lowercase()
                .contains(&query)
            {
                ids.extend(3 + i * 3..6 + i * 3);
            }
        }
        ids.retain(|id| self.enabled(*id, cx));
        ids
    }

    fn activate(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.enabled(id, cx) {
            return;
        }
        match id {
            0 => self.owner.update(cx, Owner::load),
            1 => self.save_recording(cx),
            2 => {
                self.deactivate(cx);
                self.focus(window, cx);
            }
            _ => {
                let entry = &CATALOG[(id - 3) / 3];
                match (id - 3) % 3 {
                    0 => self.record(entry.id, window, cx),
                    1 => self.change(entry.id, Edit::Unbind, cx),
                    _ => self.change(entry.id, Edit::Reset, cx),
                }
            }
        }
    }

    /// interception blocks actions; raw capture supplies the repeat bit ev-gui omits there.
    pub fn capture_recorded_key(
        &mut self,
        event: &ev_gui::KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        if !std::mem::take(&mut self.intercepted) {
            return false;
        }
        if !event.is_held
            && let Some(recording) = &mut self.recording
            && recording.candidate.is_none()
        {
            recording.candidate = model::canonical(&event.keystroke.unparse()).ok();
            cx.notify();
        }
        cx.stop_propagation();
        true
    }

    fn key(&mut self, event: &ev_gui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.capture_recorded_key(event, cx) || event.is_held {
            cx.stop_propagation();
            return;
        }
        let stroke = event.keystroke.unparse();
        let ids = self.visible_controls(cx);
        let current = ids
            .iter()
            .position(|id| self.controls[*id].is_focused(window));
        match stroke.as_str() {
            "tab" | "shift-tab" => {
                let reverse = stroke == "shift-tab";
                if reverse && self.search_focused(window, cx) {
                    return;
                }
                let next = if reverse {
                    current.and_then(|i| i.checked_sub(1)).map(|i| ids[i])
                } else {
                    ids.get(current.map_or(0, |i| i + 1)).copied()
                };
                if let Some(id) = next {
                    window.focus(&self.controls[id]);
                } else {
                    self.focus(window, cx);
                }
            }
            "enter" | "space" if current.is_some() => {
                if !event.is_held {
                    self.activate(ids[current.unwrap()], window, cx);
                }
            }
            "enter" | "space" if self.recording.is_some() => {}
            _ => return,
        }
        cx.stop_propagation();
    }

    fn button(
        &self,
        id: usize,
        name: String,
        label: &str,
        cx: &mut Context<Self>,
    ) -> ev_gui::Stateful<ev_gui::Div> {
        let enabled = self.enabled(id, cx);
        div()
            .id(ev_gui::SharedString::from(name))
            .track_focus(&self.controls[id])
            .px_2()
            .py_1()
            .rounded_md()
            .text_size(ev_gui::px(12.))
            .border_1()
            .border_color(ev_gui::transparent_black())
            .focus(|s| s.border_color(crate::theme::accent()))
            .text_color(if enabled {
                crate::theme::text()
            } else {
                crate::theme::faint()
            })
            .when(enabled, |s| {
                s.cursor_pointer().hover(|s| s.bg(crate::theme::hover()))
            })
            .child(label.to_string())
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.enabled(id, cx) {
                    window.focus(&this.controls[id]);
                    this.activate(id, window, cx);
                }
            }))
    }

    pub fn deactivate(&mut self, cx: &mut Context<Self>) {
        self.intercepted = false;
        self.recording = None;
        self.interceptor = None;
        self.activation = None;
        self.focus_loss = None;
        cx.notify();
    }

    fn record(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.mutable(cx) {
            return;
        }
        self.deactivate(cx);
        self.recording = Some(Recording {
            id,
            candidate: None,
        });
        window.focus(&self.focus);
        let handle = window.window_handle();
        let weak = cx.weak_entity();
        self.interceptor = Some(cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() != handle {
                return;
            }
            let _ = weak.update(cx, |this, cx| {
                if !window.is_window_active() {
                    this.deactivate(cx);
                    return;
                }
                let Some(recording) = &mut this.recording else {
                    return;
                };
                if recording.candidate.is_some() {
                    // only panel control keys may reach capture; never global actions.
                    if matches!(
                        event.keystroke.unparse().as_str(),
                        "tab" | "shift-tab" | "enter" | "space"
                    ) {
                        return;
                    }
                }
                this.intercepted = true;
                cx.stop_propagation();
            });
        }));
        self.activation = Some(cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.deactivate(cx);
            }
        }));
        let weak = cx.weak_entity();
        self.focus_loss = Some(window.on_focus_out(&self.focus, cx, move |_, cx| {
            let _ = weak.update(cx, Shortcuts::deactivate);
        }));
    }

    fn change(&mut self, id: &'static str, edit: Edit, cx: &mut Context<Self>) {
        if !self.mutable(cx) {
            return;
        }
        let mut values = self.owner.read(cx).active.clone();
        match edit {
            Edit::Bind(key) => {
                values.insert(id.into(), Some(key));
            }
            Edit::Unbind => {
                values.insert(id.into(), None);
            }
            Edit::Reset => {
                values.remove(id);
            }
        }
        self.owner.update(cx, |owner, cx| owner.save(values, cx));
    }

    fn save_recording(&mut self, cx: &mut Context<Self>) {
        let Some(recording) = &self.recording else {
            return;
        };
        let Some(key) = recording.candidate.clone() else {
            return;
        };
        self.change(recording.id, Edit::Bind(key), cx);
    }

    fn row(&self, entry: &'static model::Entry, cx: &mut Context<Self>) -> impl IntoElement {
        let owner = self.owner.read(cx);
        let key = model::effective(entry, &owner.active)
            .unwrap_or("Unbound")
            .to_string();
        let modified = owner.active.contains_key(entry.id);
        let id = entry.id;
        let first = 3 + CATALOG.iter().position(|e| e.id == id).unwrap() * 3;
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_4()
            .py_3()
            .border_b_1()
            .border_color(crate::theme::border())
            .child(div().flex_1().min_w(ev_gui::px(160.)).child(entry.name))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .text_size(ev_gui::px(12.))
                            .bg(crate::theme::ground())
                            .border_1()
                            .border_color(crate::theme::border())
                            .child(hints::key(entry.id, cx).unwrap_or(key)),
                    )
                    .child(
                        div()
                            .w(ev_gui::px(52.))
                            .text_size(ev_gui::px(11.))
                            .text_color(crate::theme::muted())
                            .child(if modified { "Modified" } else { "Default" }),
                    )
                    .child(self.button(first, format!("record-{id}"), "Record", cx))
                    .child(self.button(first + 1, format!("clear-{id}"), "Clear", cx))
                    .child(self.button(first + 2, format!("reset-{id}"), "Reset", cx)),
            )
    }

    fn recording_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let recording = self.recording.as_ref().expect("recording controls");
        let label = recording
            .candidate
            .clone()
            .unwrap_or_else(|| "Press one shortcut".into());
        div()
            .flex()
            .gap_3()
            .p_3()
            .child(label)
            .child(self.button(1, "save-shortcut".into(), "Save", cx))
            .child(self.button(2, "cancel-shortcut".into(), "Cancel", cx))
    }
}

impl Render for Shortcuts {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let owner = self.owner.read(cx);
        let status = if owner.busy {
            "Loading or saving shortcuts...".to_string()
        } else {
            owner.error.clone().unwrap_or_default()
        };
        let query = self.search.read(cx).text().to_lowercase();
        let mut content = super::settings::content_column().id("shortcuts").flex().flex_col().gap_3().pb_8()
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::key))
            // the search editor binds Tab before raw key handlers run.
            .capture_action(cx.listener(|this, _: &crate::editor::Complete, window, cx| {
                if this.search_focused(window, cx) {
                    if let Some(id) = this.visible_controls(cx).first() {
                        window.focus(&this.controls[*id]);
                    }
                    cx.stop_propagation();
                } else {
                    cx.propagate();
                }
            }))
            .child(div().text_size(ev_gui::px(12.)).text_color(crate::theme::muted())
                .child("Record a single shortcut, then Save or Cancel. Escape can also be recorded."))
            .child(div().flex().flex_wrap().items_center().gap_3()
                .child(div().flex_1().min_w(ev_gui::px(160.)).p_3().rounded_md().bg(crate::theme::panel())
                    .border_1().border_color(crate::theme::border()).flex().items_center().gap_2()
                    .child(crate::icons::icon(crate::icons::Icon::Search, 14., crate::theme::muted()))
                    .child(div().flex_1().min_w_0().debug_selector(|| "shortcuts-search".into()).child(self.search.clone())))
                .child(self.button(0, "reload-shortcuts".into(), "Retry / Reload", cx)))
            .when(!status.is_empty(), |s| s.child(div().text_color(crate::theme::muted()).child(status)));

        if self.recording.is_some() {
            content = content.child(self.recording_controls(cx));
        }
        let mut matched = false;
        for composer in [false, true] {
            let mut group = div()
                .rounded_lg()
                .bg(crate::theme::raised())
                .border_1()
                .border_color(crate::theme::border());
            let mut heading_shown = false;
            for entry in CATALOG.iter().filter(|entry| entry.composer == composer) {
                let key = model::effective(entry, &self.owner.read(cx).active).unwrap_or("");
                let text = format!("{} {} {}", entry.name, entry.id, key).to_lowercase();
                if text.contains(&query) {
                    heading_shown = true;
                    matched = true;
                    group = group.child(self.row(entry, cx));
                }
            }
            if heading_shown {
                content = content.child(
                    div()
                        .mt_4()
                        .child(super::settings::section_title(if composer {
                            "Composer"
                        } else {
                            "Application"
                        }))
                        .child(group),
                );
            }
        }
        if !matched {
            content = content.child(
                div()
                    .debug_selector(|| "shortcuts-no-results".into())
                    .text_color(crate::theme::faint())
                    .child("No shortcuts match your search."),
            );
        }
        div()
            .id("shortcuts-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(content)
    }
}
