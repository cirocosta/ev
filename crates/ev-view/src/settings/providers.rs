//! A machine owns configuration; requests never run on the UI owner.
use super::*;
use ev_client::{
    Server,
    provider_settings::{self as api, AuthSource},
};

const ROLES: [(&str, &str); 5] = [
    ("Work", "session"),
    ("Background", "text"),
    ("Decisions", "completion-audit"),
    ("Realtime", "realtime"),
    ("Dictation", "transcription"),
];

pub struct Providers {
    machines: Vec<Server>,
    selected: usize,
    generation: u64,
    snapshot: Option<api::Snapshot>,
    draft: api::Config,
    fields: Vec<Entity<Editor>>,
    key: Entity<Editor>,
    connection: Option<usize>,
    /// The machine and connection to select once that machine's settings
    /// are loaded.
    pub(super) reveal: Option<(String, String)>,
    busy: bool,
    status: String,
    confirm_reload: bool,
    defaults: bool,
    scroll: ev_gui::ScrollHandle,
    subscriptions: Vec<Subscription>,
    key_subscription: Option<Subscription>,
}
impl Providers {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            machines: Vec::new(),
            selected: 0,
            generation: 0,
            snapshot: None,
            draft: api::Config::default(),
            fields: Vec::new(),
            key: cx.new(|cx| {
                Editor::new("API key (write only)", cx)
                    .single_line()
                    .secret()
            }),
            connection: None,
            reveal: None,
            busy: false,
            status: "Waiting for machine discovery.".into(),
            confirm_reload: false,
            defaults: false,
            scroll: ev_gui::ScrollHandle::new(),
            subscriptions: Vec::new(),
            key_subscription: None,
        };
        this.key.update(cx, |e, _| e.set_tab_stop(true));
        this.key_subscription = Some(cx.observe(&this.key, |_, _, cx| cx.notify()));
        this
    }
    pub fn discovery_failed(&mut self, error: &str, cx: &mut Context<Self>) {
        self.status = format!(
            "Machine discovery failed: {error}. Start the local ev server and reopen Settings."
        );
        cx.notify();
    }
    fn pending_key(&mut self, cx: &mut Context<Self>) -> bool {
        if self.key.read(cx).text().is_empty() {
            return false;
        }
        self.status = "Submit or explicitly discard the key before changing its connection or authentication.".into();
        cx.notify();
        true
    }
    fn pending_identity_changed(&self, cx: &App) -> bool {
        if self.key.read(cx).text().is_empty() {
            return false;
        }
        let form = self.form(cx);
        let current = self.connection.and_then(|i| form.connections.get(i));
        let saved = self
            .connection
            .and_then(|i| self.snapshot.as_ref()?.config.connections.get(i));
        match (current, saved) {
            (Some(a), Some(b)) => {
                a.id != b.id || a.adapter != b.adapter || a.base_url != b.base_url
            }
            _ => true,
        }
    }
    pub fn set_machines(&mut self, machines: Vec<Server>, cx: &mut Context<Self>) {
        if machines.is_empty() {
            return;
        }
        if self.machines.is_empty() {
            self.machines = machines;
            self.load(cx);
        } else {
            // keep the selected identity stable when discovery ordering changes.
            let name = self.machines[self.selected].machine.clone();
            let mut machines = machines;
            let index = machines
                .iter()
                .position(|s| s.machine == name)
                .unwrap_or_else(|| {
                    machines.push(self.machines[self.selected].clone());
                    machines.len() - 1
                });
            self.machines = machines;
            self.selected = index;
        }
        self.apply_reveal(cx);
    }
    /// Selects the connection `id` of `machine`, now or once the settings
    /// of that machine are loaded.
    pub fn reveal(&mut self, machine: &str, id: &str, cx: &mut Context<Self>) {
        self.reveal = Some((machine.into(), id.into()));
        self.apply_reveal(cx);
    }
    /// Takes the next step toward the connection to reveal. A load in
    /// progress, or a discovery still to come, brings it back here; what
    /// stops it for good says why in the status.
    fn apply_reveal(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.machines.is_empty() {
            return;
        }
        let Some((machine, id)) = self.reveal.take() else {
            return;
        };
        let Some(index) = self.machines.iter().position(|s| s.machine == machine) else {
            self.status = format!("Machine {machine} is not available.");
            cx.notify();
            return;
        };
        if index != self.selected {
            // unsaved edits refuse the switch, and keep the page as it is.
            self.select_machine(index, cx);
            if index == self.selected {
                self.reveal = Some((machine, id));
            }
            cx.notify();
            return;
        }
        match self.draft.connections.iter().position(|c| c.id == id) {
            Some(i) if self.connection != Some(i) => self.select_connection(i, cx),
            None if self.snapshot.is_some() => {
                self.status = format!("This machine has no connection {id}.");
            }
            // already selected, or the load failed and the status says so.
            _ => {}
        }
        cx.notify();
    }
    /// Shows the editor of connection `i`, unless a typed key waits.
    fn select_connection(&mut self, i: usize, cx: &mut Context<Self>) {
        if self.pending_key(cx) {
            return;
        }
        self.sync(cx);
        self.connection = Some(i);
        self.key.update(cx, |e, cx| e.set_text("", cx));
        self.build_fields(cx);
    }
    pub fn show_defaults(&mut self, defaults: bool, cx: &mut Context<Self>) -> bool {
        if self.defaults == defaults {
            return true;
        }
        if self.invalid_budget(cx) {
            self.status = "Enter a whole-number budget before leaving Defaults.".into();
            cx.notify();
            return false;
        }
        self.sync(cx);
        self.defaults = defaults;
        self.build_fields(cx);
        cx.notify();
        true
    }
    pub fn is_busy(&self) -> bool {
        self.busy
    }
    fn manage(&self) -> bool {
        self.machines.get(self.selected).is_some_and(|s| s.local)
            && self.snapshot.as_ref().is_some_and(|s| s.can_manage)
    }
    pub fn blocked(&self, cx: &App) -> bool {
        self.busy || self.dirty(cx) || !self.key.read(cx).text().is_empty()
    }
    fn dirty(&self, cx: &App) -> bool {
        if self.invalid_budget(cx) {
            return true;
        }
        self.snapshot
            .as_ref()
            .is_some_and(|s| s.config != self.form(cx))
    }
    pub fn discard(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = &self.snapshot {
            self.draft = s.config.clone();
        }
        self.key.update(cx, |e, cx| e.set_text("", cx));
        self.build_fields(cx);
        cx.notify();
    }
    fn form(&self, cx: &App) -> api::Config {
        let mut draft = self.draft.clone();
        let values: Vec<_> = self
            .fields
            .iter()
            .map(|e| e.read(cx).text().trim().to_string())
            .collect();
        if self.defaults {
            for (i, a) in draft.defaults.roles_mut().into_iter().enumerate() {
                if values.len() < (i + 1) * 4 {
                    break;
                }
                a.model.clone_from(&values[i * 4]);
                a.effort.clone_from(&values[i * 4 + 1]);
                a.budget = values[i * 4 + 2].parse().unwrap_or(0);
                a.voice.clone_from(&values[i * 4 + 3]);
            }
        } else if let Some(c) = self.connection.and_then(|i| draft.connections.get_mut(i))
            && values.len() == 4
        {
            c.name.clone_from(&values[0]);
            c.base_url.clone_from(&values[1]);
            c.models = values[2]
                .split(',')
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
                .collect();
            c.id.clone_from(&values[3]);
        }
        draft
    }
    fn invalid_budget(&self, cx: &App) -> bool {
        self.defaults
            && self
                .fields
                .as_chunks::<4>()
                .0
                .iter()
                .any(|fields| fields[2].read(cx).text().trim().parse::<i64>().is_err())
    }
    fn sync(&mut self, cx: &App) {
        self.draft = self.form(cx);
    }
    fn build_fields(&mut self, cx: &mut Context<Self>) {
        self.subscriptions.clear();
        let values: Vec<String> = if self.defaults {
            self.draft
                .defaults
                .roles()
                .into_iter()
                .flat_map(|a| {
                    [
                        a.model.clone(),
                        a.effort.clone(),
                        a.budget.to_string(),
                        a.voice.clone(),
                    ]
                })
                .collect()
        } else {
            self.connection
                .and_then(|i| self.draft.connections.get(i))
                .map(|c| {
                    vec![
                        c.name.clone(),
                        c.base_url.clone(),
                        c.models.join(", "),
                        c.id.clone(),
                    ]
                })
                .unwrap_or_default()
        };
        self.fields = values
            .into_iter()
            .map(|v| {
                cx.new(|cx| {
                    let mut e = Editor::new("Use default", cx).single_line();
                    e.set_text(&v, cx);
                    e
                })
            })
            .collect();
        let enabled = !self.busy
            && if self.defaults {
                self.snapshot.as_ref().is_some_and(|s| s.can_set_defaults)
            } else {
                self.manage()
            };
        for (index, e) in self.fields.iter().enumerate() {
            let fixed_id = !self.defaults
                && index == 3
                && self
                    .connection
                    .and_then(|i| self.draft.connections.get(i))
                    .is_some_and(|c| {
                        matches!(c.adapter.as_str(), "codex" | "claude")
                            || self.snapshot.as_ref().is_some_and(|s| {
                                s.config.connections.iter().any(|saved| saved.id == c.id)
                            })
                    });
            e.update(cx, |e, cx| {
                e.set_enabled(enabled && !fixed_id, cx);
                e.set_tab_stop(enabled && !fixed_id);
            });
            self.subscriptions
                .push(cx.observe(e, |_, _, cx| cx.notify()));
        }
    }
    fn set_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        self.sync(cx);
        self.busy = busy;
        self.build_fields(cx);
        self.key.update(cx, |e, cx| {
            e.set_enabled(!busy, cx);
            e.set_tab_stop(!busy);
        });
        cx.notify();
    }
    fn select_machine(&mut self, index: usize, cx: &mut Context<Self>) {
        if index == self.selected || index >= self.machines.len() {
            return;
        }
        if self.blocked(cx) {
            self.status = "Save or discard changes before switching machines.".into();
            return;
        }
        self.selected = index;
        self.snapshot = None;
        self.connection = None;
        self.fields.clear();
        self.load(cx);
    }
    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(server) = self.machines.get(self.selected).cloned() else {
            return;
        };
        self.generation += 1;
        let generation = self.generation;
        self.set_busy(true, cx);
        crate::feed::off_main(
            cx,
            move || server.client.provider_settings(),
            move |this, result, cx| this.loaded(generation, result, cx),
        )
        .detach();
    }
    fn loaded(
        &mut self,
        generation: u64,
        result: Result<api::Snapshot, ev_client::Error>,
        cx: &mut Context<Self>,
    ) {
        if self.generation != generation {
            return;
        }
        self.set_busy(false, cx);
        match result {
            Ok(s) => self.accept(s, cx),
            Err(e) => self.status = e.to_string(),
        }
        self.apply_reveal(cx);
        cx.notify();
    }
    fn accept(&mut self, s: api::Snapshot, cx: &mut Context<Self>) {
        self.draft = s.config.clone();
        self.snapshot = Some(s);
        self.status.clear();
        self.confirm_reload = false;
        self.build_fields(cx);
    }
    fn save(&mut self, cx: &mut Context<Self>) {
        if self.pending_identity_changed(cx) {
            self.status = "Discard the pending key before saving changes to its connection identity or endpoint.".into();
            cx.notify();
            return;
        }
        if self.invalid_budget(cx) {
            self.status = "Enter a whole-number budget before saving.".into();
            cx.notify();
            return;
        }
        if self.busy {
            return;
        }
        let Some(s) = &self.snapshot else { return };
        if !s.can_set_defaults || (!self.defaults && !self.manage()) {
            return;
        }
        let revision = s.revision.clone();
        let config = self.form(cx);
        let client = self.machines[self.selected].client.clone();
        // local saves include both tabs so a defaults save cannot erase connection edits.
        let defaults = !self.manage();
        let generation = self.generation;
        self.set_busy(true, cx);
        crate::feed::off_main(
            cx,
            move || {
                if defaults {
                    client.put_provider_defaults(&revision, &config.defaults)
                } else {
                    client.put_provider_settings(&revision, &config)
                }
            },
            move |this, result, cx| this.saved(generation, result, cx),
        )
        .detach();
    }
    fn saved(
        &mut self,
        generation: u64,
        result: Result<api::Snapshot, ev_client::Error>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        self.set_busy(false, cx);
        match result {
            Ok(snapshot) => {
                self.accept(snapshot, cx);
                self.status =
                    "Saved. Applies to new work; running tasks keep their selection.".into();
            }
            Err(error) => {
                self.status = if error.code() == Some("conflict") {
                    "Configuration changed on this machine. Your edits are kept. Reload explicitly to discard them, then try again.".into()
                } else {
                    error.to_string()
                };
            }
        }
        self.apply_reveal(cx);
        cx.notify();
    }

    fn auth(&mut self, source: AuthSource, cx: &mut Context<Self>) {
        if !self.manage() || self.busy {
            return;
        }
        if !matches!(source, AuthSource::Key) && self.pending_key(cx) {
            return;
        }
        let Some(c) = self.connection.and_then(|i| self.draft.connections.get(i)) else {
            return;
        };
        if self.dirty(cx) {
            self.status = "Save connection changes before changing authentication.".into();
            cx.notify();
            return;
        }
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let revision = snapshot.revision.clone();
        let id = c.id.clone();
        let key = self.key.read(cx).text().to_string();
        self.key.update(cx, |e, cx| e.set_text("", cx));
        let client = self.machines[self.selected].client.clone();
        let generation = self.generation;
        self.set_busy(true, cx);
        crate::feed::off_main(
            cx,
            move || client.set_provider_auth(&revision, &id, source, &key),
            move |this, result, cx| this.loaded(generation, result, cx),
        )
        .detach();
    }
    fn button(
        id: impl Into<ev_gui::ElementId>,
        label: impl Into<String>,
        enabled: bool,
        f: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> ev_gui::Stateful<ev_gui::Div> {
        let label = label.into();
        let selector = format!("provider-control-{label}");
        div()
            .debug_selector(move || selector.clone())
            .id(id)
            .px_3()
            .py_2()
            .rounded_md()
            .bg(theme::panel())
            .when(!enabled, |s| s.opacity(0.4))
            .when(enabled, |s| {
                s.cursor_pointer().hover(|s| s.bg(theme::hover()))
            })
            .when(enabled, |s| {
                s.focusable()
                    .tab_index(0)
                    .border_1()
                    .border_color(ev_gui::transparent_black())
                    .focus(|s| s.border_color(theme::accent()))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                if enabled {
                    f(this, cx);
                    cx.notify();
                }
            }))
            .when(!label.is_empty(), |s| s.child(label))
    }
    fn field(&self, index: usize, label: &str) -> ev_gui::Div {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_color(theme::muted()).child(label.to_string()))
            .child(
                div()
                    .p_2()
                    .bg(theme::ground())
                    .border_1()
                    .border_color(theme::border())
                    .rounded_md()
                    .child(self.fields[index].clone()),
            )
    }
    fn machines(&self, cx: &mut Context<Self>) -> ev_gui::Div {
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .children(self.machines.iter().enumerate().map(|(i, s)| {
                Self::button(
                    ("provider-machine", i),
                    format!(
                        "{}{}",
                        s.machine,
                        if s.local && s.machine != "local" {
                            " · local"
                        } else {
                            ""
                        }
                    ),
                    !self.busy,
                    move |this, cx| {
                        this.select_machine(i, cx);
                    },
                    cx,
                )
                .when(i == self.selected, |s| s.bg(theme::selected()))
            }))
    }
    fn connections(&self, cx: &mut Context<Self>) -> ev_gui::Div {
        let mut body = div().flex().flex_col().gap_3();
        let mut connections = div().flex().flex_col().gap_2();
        if !self.manage() {
            body=body.child("Connections and login are read-only remotely. Manage them on this machine; Defaults remain editable.");
        }
        for (i, c) in self.draft.connections.iter().enumerate() {
            let meta = self
                .snapshot
                .as_ref()
                .and_then(|s| s.providers.iter().find(|p| p.id == c.id));
            let detail = meta.map_or_else(
                || c.adapter.clone(),
                |p| format!("{} · {}", p.capabilities.join(", "), p.auth_source),
            );
            connections = connections.child(
                Self::button(
                    ("provider-connection", i),
                    "",
                    !self.busy,
                    move |this, cx| this.select_connection(i, cx),
                    cx,
                )
                .p_4()
                .bg(theme::raised())
                .border_1()
                .border_color(theme::border())
                .when(self.connection == Some(i), |s| {
                    s.border_color(theme::accent())
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_weight(ev_gui::FontWeight::SEMIBOLD)
                                .child(c.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(if meta.is_some_and(|p| p.auth_configured) {
                                    theme::accent()
                                } else {
                                    theme::muted()
                                })
                                .child(if meta.is_some_and(|p| p.auth_configured) {
                                    "Configured"
                                } else {
                                    "Not configured"
                                }),
                        )
                        .child(crate::icons::icon(
                            crate::icons::Icon::ChevronRight,
                            14.,
                            theme::muted(),
                        )),
                )
                .child(
                    div()
                        .mt_1()
                        .text_size(px(12.))
                        .text_color(theme::muted())
                        .child(detail),
                )
                .when_some(meta.filter(|p| !p.problem.is_empty()), |s, p| {
                    s.child(
                        div()
                            .mt_1()
                            .text_size(px(12.))
                            .text_color(theme::muted())
                            .child(p.problem.clone()),
                    )
                }),
            );
        }
        body = body
            .child(div().child(section_title("Connections")).child(connections))
            .child(self.connection_editor(cx));
        body.child(self.add_connections(cx))
    }
    fn add_connections(&self, cx: &mut Context<Self>) -> ev_gui::Div {
        let mut body = div();
        if self.manage()
            && let Some(s) = &self.snapshot
        {
            let mut add = div().flex().flex_wrap().gap_2();
            for (i, a) in s.adapters.iter().enumerate() {
                let adapter = a.clone();
                let enabled = !self.busy
                    && (!matches!(a.id.as_str(), "codex" | "claude")
                        || !self.draft.connections.iter().any(|c| c.adapter == a.id));
                add = add.child(Self::button(
                    ("provider-add", i),
                    format!("Add {}", a.name),
                    enabled,
                    move |this, cx| {
                        if this.pending_key(cx) {
                            return;
                        }
                        this.sync(cx);
                        let mut id = adapter.id.clone();
                        if !matches!(id.as_str(), "codex" | "claude") {
                            let mut n = 1;
                            while this.draft.connections.iter().any(|c| c.id == id) {
                                id = format!("{}-{n}", adapter.id);
                                n += 1;
                            }
                        }
                        this.draft.connections.push(api::Connection {
                            id,
                            name: adapter.name.clone(),
                            adapter: adapter.id.clone(),
                            models: adapter.models.clone(),
                            ..Default::default()
                        });
                        this.connection = Some(this.draft.connections.len() - 1);
                        this.build_fields(cx);
                    },
                    cx,
                ));
            }
            body = body.child(
                div()
                    .mt_4()
                    .child(section_title("Add a connection"))
                    .child(add),
            );
        }
        body
    }
    fn connection_editor(&self, cx: &mut Context<Self>) -> ev_gui::Div {
        let mut body = div().flex().flex_col().gap_3();
        if let Some(c) = self.connection.and_then(|i| self.draft.connections.get(i)) {
            body = body
                .p_4()
                .rounded_lg()
                .border_1()
                .border_color(theme::border())
                .bg(theme::raised())
                .child(section_title("Connection details"))
                .child(self.field(0, "Name"))
                .child(self.field(3, "Connection ID (stable; changing it affects references)"));
            if c.adapter == "chat" {
                body = body.child(self.field(1, "API URL (HTTPS or loopback HTTP)"));
            }
            if !matches!(c.adapter.as_str(), "codex" | "claude") {
                body = body.child(self.field(2, "Model IDs (comma-separated)"));
            }
            if self.manage() {
                if matches!(c.adapter.as_str(), "codex" | "claude") {
                    body=body.child("Use codex login or claude auth login on this machine, then choose Automatic.");
                } else {
                    body = body
                        .child(div().p_2().bg(theme::panel()).child(self.key.clone()))
                        .child(Self::button(
                            "provider-key",
                            "Set key",
                            !self.busy,
                            |this, cx| this.auth(AuthSource::Key, cx),
                            cx,
                        ));
                }
                body = body.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(Self::button(
                            "provider-auto",
                            "Automatic",
                            !self.busy,
                            |this, cx| this.auth(AuthSource::Auto, cx),
                            cx,
                        ))
                        .child(Self::button(
                            "provider-logout",
                            "Log out",
                            !self.busy,
                            |this, cx| this.auth(AuthSource::LoggedOut, cx),
                            cx,
                        ))
                        .child(Self::button(
                            "provider-remove",
                            "Remove connection",
                            !self.busy,
                            |this, cx| {
                                if this.pending_key(cx) {
                                    return;
                                }
                                this.sync(cx);
                                if let Some(i) = this.connection.take() {
                                    this.draft.connections.remove(i);
                                }
                                this.build_fields(cx);
                            },
                            cx,
                        )),
                );
            }
        }
        body
    }
    fn defaults_body(&self, cx: &mut Context<Self>) -> ev_gui::Div {
        let mut body = div().flex().flex_col().gap_4();
        let editable = !self.busy && self.snapshot.as_ref().is_some_and(|s| s.can_set_defaults);
        for (i, (name, capability)) in ROLES.iter().enumerate() {
            body = body.child(self.role(i, name, capability, editable, cx));
        }
        body
    }
    fn choose_connection(&mut self, role: usize, id: &str, cx: &mut Context<Self>) {
        if self.invalid_budget(cx) {
            self.status = "Fix the budget before changing connections.".into();
            return;
        }
        self.sync(cx);
        let model = self
            .snapshot
            .as_ref()
            .and_then(|s| s.providers.iter().find(|p| p.id == id))
            .and_then(|p| p.models.first())
            .cloned()
            .unwrap_or_default();
        let claude = self.snapshot.as_ref().is_some_and(|s| {
            s.providers
                .iter()
                .any(|p| p.id == id && p.adapter == "claude")
        });
        let a = &mut *self.draft.defaults.roles_mut()[role];
        id.clone_into(&mut a.connection);
        a.model = match role {
            3 => "gpt-live-1-codex".into(),
            4 => String::new(),
            _ => model,
        };
        a.effort = if claude && role < 2 {
            "low".into()
        } else {
            String::new()
        };
        a.voice.clear();
        self.build_fields(cx);
    }
    fn options(
        &self,
        index: usize,
        values: &[&str],
        editable: bool,
        cx: &mut Context<Self>,
    ) -> ev_gui::Div {
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .children(values.iter().enumerate().map(|(j, value)| {
                let value = (*value).to_string();
                let label = if value.is_empty() {
                    "Default".to_string()
                } else {
                    value.clone()
                };
                Self::button(
                    ("provider-option", index * 100 + j),
                    label,
                    editable,
                    move |this, cx| this.fields[index].update(cx, |e, cx| e.set_text(&value, cx)),
                    cx,
                )
                .when(
                    self.fields[index].read(cx).text() == *values.get(j).unwrap(),
                    |s| s.bg(theme::selected()),
                )
            }))
    }
    fn role_model(&self, i: usize, editable: bool, cx: &mut Context<Self>) -> ev_gui::Div {
        let a = self.draft.defaults.roles()[i];
        let mut row = div().flex().flex_col().gap_2();
        row = row.child(self.field(i * 4, "Model ID"));
        if let Some(p) = self
            .snapshot
            .as_ref()
            .and_then(|s| s.providers.iter().find(|p| p.id == a.connection))
        {
            let mut models = div().flex().flex_wrap().gap_2();
            for (j, m) in p.models.iter().enumerate() {
                let model = m.clone();
                models = models.child(Self::button(
                    ("role-model", i * 100 + j),
                    m.clone(),
                    editable,
                    move |this, cx| {
                        this.fields[i * 4].update(cx, |e, cx| e.set_text(&model, cx));
                    },
                    cx,
                ));
            }
            row = row.child(models);
            row = row.child(
                div()
                    .debug_selector(move || format!("role-{i}-effort"))
                    .when(
                        matches!(p.adapter.as_str(), "codex" | "claude") && i < 2,
                        |row| {
                            row.flex()
                                .flex_col()
                                .gap_2()
                                .child("Effort")
                                .child(self.options(
                                    i * 4 + 1,
                                    if p.adapter == "claude" {
                                        &["low", "medium", "high"]
                                    } else {
                                        &["", "minimal", "low", "medium", "high"]
                                    },
                                    editable,
                                    cx,
                                ))
                        },
                    ),
            );
        }
        row
    }
    fn role(
        &self,
        i: usize,
        name: &str,
        capability: &str,
        editable: bool,
        cx: &mut Context<Self>,
    ) -> ev_gui::Div {
        let a = self.draft.defaults.roles()[i];
        let mut header = div().flex().items_center().gap_2().child(
            div()
                .debug_selector(move || format!("role-heading-{i}"))
                .text_size(px(16.))
                .child(name.to_string()),
        );
        if i != 0 {
            header = header.child(Self::button(
                ("role-enabled", i),
                if a.enabled { "Enabled" } else { "Disabled" },
                editable,
                move |this, cx| {
                    this.sync(cx);
                    let a = &mut *this.draft.defaults.roles_mut()[i];
                    a.enabled = !a.enabled;
                },
                cx,
            ));
        }
        let mut row = div()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded_lg()
            .bg(theme::raised())
            .border_1()
            .border_color(theme::border())
            .child(header);
        let mut connections = div().flex().flex_wrap().gap_2();
        if let Some(s) = &self.snapshot {
            for (j, p) in s
                .providers
                .iter()
                .filter(|p| p.capabilities.iter().any(|c| c == capability))
                .enumerate()
            {
                let id = p.id.clone();
                let selector = format!("role-{i}-connection-{id}");
                connections = connections.child(
                    Self::button(
                        ("role-provider", i * 100 + j),
                        p.name.clone(),
                        editable,
                        move |this, cx| this.choose_connection(i, &id, cx),
                        cx,
                    )
                    .when(a.connection == p.id, |s| {
                        s.bg(theme::selected()).text_color(theme::accent())
                    })
                    .debug_selector(move || selector.clone()),
                );
            }
        }
        row = row.child(connections);
        if i == 2 {
            row = row.child(format!(
                "Audit model: {}",
                if a.model.is_empty() {
                    "Provider default"
                } else {
                    &a.model
                }
            ));
        }
        if i < 2 {
            row = row.child(self.role_model(i, editable, cx));
        }
        if matches!(i, 1 | 2) {
            row = row.child(
                self.field(i * 4 + 2, "Budget (runs per hour, positive when enabled)")
                    .debug_selector(move || format!("role-{i}-budget")),
            );
        }
        if i == 3 {
            row = row
                .child("Model: gpt-live-1-codex")
                .child("Voice")
                .child(self.options(
                    i * 4 + 3,
                    &[
                        "", "arbor", "breeze", "cove", "ember", "juniper", "maple", "sol",
                        "spruce", "vale",
                    ],
                    editable,
                    cx,
                ));
        }
        row
    }
}
impl Render for Providers {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let notice = "Changes apply to new work. Existing sessions keep their model.";
        let body = content_column().pb_8().flex().flex_col().gap_4()
            .child(div().flex().flex_wrap().items_center().gap_3()
                .child(div().text_size(px(12.)).text_color(theme::muted()).child("Machine"))
                .child(self.machines(cx)))
            .child(div().text_size(px(12.)).text_color(theme::muted()).child(notice))
            .when_some(self.snapshot.as_ref(), |s, snapshot| s.when(!snapshot.overrides.is_empty(), |s| s.child(format!("Environment overrides: {}. Saved defaults below may differ from effective settings.", snapshot.overrides.join(", ")))))
            .when(self.snapshot.is_some(), |s| s.child(if self.defaults { self.defaults_body(cx) } else { self.connections(cx) }));
        let footer = content_column()
            .py_3()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.))
                    .text_color(theme::muted())
                    .child(if self.status.is_empty() && self.dirty(cx) {
                        "Unsaved changes".to_string()
                    } else {
                        self.status.clone()
                    }),
            )
            .child(
                Self::button(
                    "provider-save",
                    if self.busy { "Working..." } else { "Save" },
                    !self.busy && self.dirty(cx),
                    Providers::save,
                    cx,
                )
                .bg(theme::selected()),
            )
            .child(Self::button(
                "provider-discard",
                "Discard edits",
                !self.busy,
                Providers::discard,
                cx,
            ))
            .child(Self::button(
                "provider-reload",
                if self.confirm_reload {
                    "Confirm reload (discard edits)"
                } else {
                    "Reload"
                },
                !self.busy,
                |this, cx| {
                    if this.blocked(cx) && !this.confirm_reload {
                        this.confirm_reload = true;
                        this.status =
                            "Reload will discard your edits. Click Confirm reload to continue."
                                .into();
                    } else {
                        this.key.update(cx, |e, cx| e.set_text("", cx));
                        this.load(cx);
                    }
                },
                cx,
            ));
        div()
            .id("provider-settings")
            .capture_key_down(cx.listener(|_, event: &ev_gui::KeyDownEvent, window, cx| {
                ev_view_ui::controls::tab_navigation(event, window, cx);
            }))
            .debug_selector(|| "provider-settings".into())
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("provider-settings-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(body),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(theme::border())
                    .child(footer),
            )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[path = "regressions.rs"]
    mod regressions;
    #[ev_gui::test]
    fn remote_connections_are_readonly_and_defaults_editable(cx: &mut ev_gui::TestAppContext) {
        let panel = cx.new(Providers::new);
        panel.update(cx, |p, cx| {
            p.machines = vec![Server {
                machine: "remote".into(),
                client: ev_client::Client::new(
                    ev_client::Endpoint::Tcp("localhost:1".into()),
                    "test",
                ),
                local: false,
                host: None,
                build: String::new(),
            }];
            p.accept(
                api::Snapshot {
                    can_manage: true,
                    can_set_defaults: true,
                    ..Default::default()
                },
                cx,
            );
            assert!(!p.manage());
            assert!(p.snapshot.as_ref().unwrap().can_set_defaults);
        });
    }
    #[ev_gui::test]
    fn unsent_keys_and_drafts_guard_close(cx: &mut ev_gui::TestAppContext) {
        let panel = cx.new(Providers::new);
        panel.update(cx, |p, cx| {
            p.accept(api::Snapshot::default(), cx);
            assert!(!p.blocked(cx));
            p.key.update(cx, |e, cx| e.set_text("private", cx));
            assert!(p.blocked(cx));
            p.discard(cx);
            assert_eq!(p.key.read(cx).text(), "");
            assert!(!p.blocked(cx));
            p.draft.defaults.background.enabled = true;
            assert!(p.blocked(cx));
        });
    }
    fn server(name: &str, local: bool) -> Server {
        Server {
            machine: name.into(),
            client: ev_client::Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test"),
            local,
            host: None,
            build: String::new(),
        }
    }
    #[ev_gui::test]
    fn machine_switch_keeps_dirty_draft_and_fences_old_responses(cx: &mut ev_gui::TestAppContext) {
        let panel = cx.new(Providers::new);
        panel.update(cx, |p, cx| {
            p.machines = vec![server("local", true), server("remote", false)];
            p.accept(api::Snapshot::default(), cx);
            p.draft.defaults.background.enabled = true;
            p.select_machine(1, cx);
            assert_eq!(p.selected, 0);
            assert!(p.draft.defaults.background.enabled);
            p.discard(cx);
            p.select_machine(1, cx);
            assert_eq!(p.selected, 1);
            let generation = p.generation;
            p.loaded(
                generation.wrapping_sub(1),
                Ok(api::Snapshot {
                    revision: "wrong machine".into(),
                    ..Default::default()
                }),
                cx,
            );
            assert!(p.snapshot.is_none());
            assert!(p.busy);
            p.loaded(
                generation,
                Err(ev_client::Error::Invalid("offline".into())),
                cx,
            );
            assert!(!p.busy);
            assert!(p.status.contains("offline"), "{}", p.status);
        });
    }
    /// Settings a local server may manage, with chat connections `ids`.
    fn snapshot(ids: &[&str]) -> api::Snapshot {
        let mut snapshot = api::Snapshot {
            can_manage: true,
            can_set_defaults: true,
            ..Default::default()
        };
        snapshot.config.connections = ids
            .iter()
            .map(|id| api::Connection {
                id: (*id).into(),
                name: format!("Connection {id}"),
                adapter: "chat".into(),
                ..Default::default()
            })
            .collect();
        snapshot
    }
    #[ev_gui::test]
    fn reveal_selects_the_connection_once_its_machine_loads(cx: &mut ev_gui::TestAppContext) {
        let panel = cx.new(Providers::new);
        panel.update(cx, |p, cx| {
            // asked before discovery, as when Settings first opens.
            p.reveal("remote", "local", cx);
            assert!(p.reveal.is_some());
            p.set_machines(vec![server("local", true), server("remote", false)], cx);
            // the first machine loads; the switch waits for it.
            assert!(p.busy);
            assert_eq!(p.selected, 0);
            p.loaded(p.generation, Ok(snapshot(&["local"])), cx);
            assert_eq!(p.selected, 1);
            assert!(p.busy && p.connection.is_none());
            p.loaded(p.generation, Ok(snapshot(&["other", "local"])), cx);
            assert_eq!(p.connection, Some(1));
            assert_eq!(p.fields[3].read(cx).text(), "local");
            assert!(p.reveal.is_none());
            assert_eq!(p.status, "");
        });
    }
    #[ev_gui::test]
    fn reveal_keeps_edits_and_says_what_it_cannot_show(cx: &mut ev_gui::TestAppContext) {
        let panel = cx.new(Providers::new);
        panel.update(cx, |p, cx| {
            p.machines = vec![server("local", true), server("remote", false)];
            p.accept(snapshot(&["other", "local"]), cx);
            // unsaved edits refuse the switch to another machine.
            p.draft.defaults.background.enabled = true;
            p.reveal("remote", "local", cx);
            assert_eq!(p.selected, 0);
            assert!(p.draft.defaults.background.enabled);
            assert!(p.status.contains("Save or discard"), "{}", p.status);
            assert!(p.reveal.is_none());
            p.discard(cx);
            // a key typed for another connection is not thrown away.
            p.select_connection(0, cx);
            p.key.update(cx, |e, cx| e.set_text("typed", cx));
            p.reveal("local", "local", cx);
            assert_eq!(p.connection, Some(0));
            assert_eq!(p.key.read(cx).text(), "typed");
            assert!(p.status.contains("discard the key"), "{}", p.status);
            p.key.update(cx, |e, cx| e.set_text("", cx));
            for (machine, id, status) in [
                ("local", "gone", "This machine has no connection gone."),
                ("elsewhere", "local", "Machine elsewhere is not available."),
            ] {
                p.reveal(machine, id, cx);
                assert_eq!(p.status, status);
                assert_eq!(p.connection, Some(0));
                assert!(p.reveal.is_none());
            }
        });
    }
    #[ev_gui::test]
    fn a_failed_load_drops_the_reveal(cx: &mut ev_gui::TestAppContext) {
        let panel = cx.new(Providers::new);
        panel.update(cx, |p, cx| {
            p.reveal("local", "local", cx);
            p.set_machines(vec![server("local", true)], cx);
            p.loaded(
                p.generation,
                Err(ev_client::Error::Invalid("offline".into())),
                cx,
            );
            assert!(p.status.contains("offline"), "{}", p.status);
            // a later reload does not move the reader.
            assert!(p.reveal.is_none());
            p.loaded(p.generation, Ok(snapshot(&["local"])), cx);
            assert!(p.connection.is_none());
        });
    }
    #[ev_gui::test]
    fn settings_show_a_connection_on_the_providers_page(cx: &mut ev_gui::TestAppContext) {
        let (settings, cx) = cx.add_window_view(Settings::test_embedded);
        settings.update_in(cx, |s, window, cx| {
            s.switch_tab(Tab::Defaults, window, cx);
            s.show_connection("local", "local", window, cx);
            assert!(s.tab == Tab::Providers);
            s.providers.update(cx, |p, cx| {
                assert!(!p.defaults);
                p.set_machines(vec![server("local", true)], cx);
                p.loaded(p.generation, Ok(snapshot(&["other", "local"])), cx);
                assert_eq!(p.connection, Some(1));
            });
        });
        // the key field of the connection is on the page.
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("provider-control-Set key").is_some());
    }
    #[ev_gui::test]
    fn auth_submission_clears_key_before_request_finishes(cx: &mut ev_gui::TestAppContext) {
        let panel = cx.new(Providers::new);
        panel.update(cx, |p, cx| {
            p.machines = vec![server("local", true)];
            let mut snapshot = api::Snapshot {
                can_manage: true,
                can_set_defaults: true,
                ..Default::default()
            };
            snapshot.config.connections.push(api::Connection {
                id: "router".into(),
                adapter: "router".into(),
                ..Default::default()
            });
            p.connection = Some(0);
            p.accept(snapshot, cx);
            p.key.update(cx, |e, cx| e.set_text("test-secret", cx));
            p.auth(AuthSource::Key, cx);
            assert_eq!(p.key.read(cx).text(), "");
            assert!(p.busy);
            assert!(!format!("{:?}", p.draft).contains("test-secret"));
        });
    }
    #[ev_gui::test]
    fn invalid_budget_stays_dirty_and_blocks_tab_discard(cx: &mut ev_gui::TestAppContext) {
        let panel = cx.new(Providers::new);
        panel.update(cx, |p, cx| {
            p.accept(api::Snapshot::default(), cx);
            assert!(p.show_defaults(true, cx));
            p.fields[6].update(cx, |e, cx| e.set_text("not-a-number", cx));
            assert!(p.dirty(cx));
            assert!(!p.show_defaults(false, cx));
            assert_eq!(p.fields[6].read(cx).text(), "not-a-number");
            p.save(cx);
            assert!(!p.busy);
            assert!(p.status.contains("whole-number"));
        });
    }
    #[ev_gui::test]
    fn provider_draft_guards_window_close_and_explicit_discard(cx: &mut ev_gui::TestAppContext) {
        let (settings, cx) = cx.add_window_view(Settings::embedded);
        cx.run_until_parked();
        settings.update(cx, |s, cx| {
            s.providers.update(cx, |p, cx| {
                p.accept(api::Snapshot::default(), cx);
                p.draft.defaults.background.enabled = true;
            });
            assert!(!s.request_window_close(cx));
            assert!(s.confirming);
            assert!(s.close_intent == CloseIntent::Window);
            s.providers.update(cx, Providers::discard);
            assert!(!s.providers.read(cx).blocked(cx));
        });
    }
    #[ev_gui::test]
    fn conflict_keeps_draft_and_snapshot_revision(cx: &mut ev_gui::TestAppContext) {
        let panel = cx.new(Providers::new);
        panel.update(cx, |p, cx| {
            p.accept(
                api::Snapshot {
                    revision: "old".into(),
                    ..Default::default()
                },
                cx,
            );
            p.draft.defaults.background.enabled = true;
            p.saved(
                p.generation,
                Err(ev_client::Error::Refused {
                    status: 409,
                    code: "conflict".into(),
                    text: "conflict".into(),
                }),
                cx,
            );
            assert_eq!(p.snapshot.as_ref().unwrap().revision, "old");
            assert!(p.draft.defaults.background.enabled);
            assert!(p.dirty(cx));
            assert!(p.status.contains("Your edits are kept"));
        });
    }
    #[ev_gui::test]
    fn remote_render_hides_key_controls_and_filters_functionality(cx: &mut ev_gui::TestAppContext) {
        let (panel, cx) = cx.add_window_view(|_, cx| Providers::new(cx));
        panel.update(cx, |p, cx| {
            p.machines = vec![server("remote", false)];
            let mut s = api::Snapshot {
                can_set_defaults: true,
                ..Default::default()
            };
            s.config.connections.push(api::Connection {
                id: "chat".into(),
                name: "Chat".into(),
                adapter: "chat".into(),
                ..Default::default()
            });
            s.providers = vec![
                api::ProviderInfo {
                    id: "chat".into(),
                    name: "Chat".into(),
                    capabilities: vec!["session".into(), "text".into()],
                    ..Default::default()
                },
                api::ProviderInfo {
                    id: "audit".into(),
                    name: "Audit".into(),
                    capabilities: vec!["completion-audit".into()],
                    ..Default::default()
                },
            ];
            p.connection = Some(0);
            p.accept(s, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("provider-control-Set key").is_none());
        panel.update(cx, |p, cx| assert!(p.show_defaults(true, cx)));
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("role-0-connection-chat").is_some());
        assert!(cx.debug_bounds("role-0-connection-audit").is_none());
        assert!(cx.debug_bounds("role-2-connection-audit").is_some());
        assert!(cx.debug_bounds("role-3-connection-chat").is_none());
        assert!(cx.debug_bounds("provider-control-Add Chat").is_none());
    }
}
