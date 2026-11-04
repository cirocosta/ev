//! Explicit SSH discovery, verification and separately confirmed setup.
use crate::{
    cards::button,
    editor::{Editor, EditorEvent},
    forms,
    icons::{self, Icon},
    theme,
};
use ev_client::{Client, Endpoint, SSHAlias, SSHOperation, SSHRequest};
use ev_gui::{App, Context, Entity, EventEmitter, Focusable, Render, Window, div, prelude::*, px};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Clone, Debug)]
pub enum ConnectMachineEvent {
    Closed,
    Ready {
        host: String,
        config: String,
        socket: String,
        name: String,
    },
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Activity {
    Editing,
    Working,
    Saving,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EntryMode {
    Suggestions,
    Manual,
}

pub struct ConnectMachine {
    fields: [Entity<Editor>; 4],
    aliases: Vec<SSHAlias>,
    selected: usize,
    advanced: bool,
    mode: EntryMode,
    scanning: bool,
    activity: Activity,
    focus: bool,
    message: String,
    error: Option<String>,
    operation: Option<SSHOperation>,
    request: Option<SSHRequest>,
    generation: u64,
    cancelled: Arc<AtomicBool>,
    subscriptions: Vec<ev_gui::Subscription>,
    controls: [ev_gui::FocusHandle; 7],
}
impl EventEmitter<ConnectMachineEvent> for ConnectMachine {}
fn local() -> Client {
    Client::new(Endpoint::Socket(ev_client::default_socket()), "ev-view-ssh")
}
fn worker_name(host: &str) -> String {
    let host = host.rsplit('@').next().unwrap_or(host);
    let name: String = host
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(54)
        .collect();
    let name = name.trim_start_matches(['-', '_']).to_string();
    if name.is_empty() || name == "local" {
        "ssh-machine".into()
    } else {
        name
    }
}
fn poll_operation(
    request: &SSHRequest,
    cancelled: &AtomicBool,
    tx: &std::sync::mpsc::Sender<Result<SSHOperation, String>>,
) {
    let client = local();
    let deadline = Instant::now() + Duration::from_secs(240);
    let mut result = client.ssh_begin(request);
    // a lost POST answer is not permission to repeat a mutation.
    if matches!(&result, Err(ev_client::Error::Io(_))) {
        result = client.ssh_operation(&request.id);
    }
    while Instant::now() < deadline {
        if cancelled.load(Ordering::Acquire) {
            let _ = client.ssh_cancel(&request.id);
            return;
        }
        let running = result.as_ref().is_ok_and(|o| o.state == "running");
        if tx.send(result.map_err(|e| e.to_string())).is_err() {
            let _ = client.ssh_cancel(&request.id);
            return;
        }
        if !running {
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
        result = client.ssh_operation(&request.id);
    }
    let _ = client.ssh_cancel(&request.id);
    let _ = tx.send(Err(
        "Connection timed out. Check the host before retrying; setup may have completed.".into(),
    ));
}
impl ConnectMachine {
    pub fn new(scan: bool, cx: &mut Context<Self>) -> Self {
        let fields = [
            "SSH alias or user@host",
            "Connection name (automatic)",
            "SSH config path (optional)",
            "Remote socket path (automatic)",
        ]
        .map(|hint| cx.new(|cx| Editor::new(hint, cx).single_line()));
        for field in &fields {
            field.read(cx).focus_handle(cx).tab_stop(true);
        }
        let mut this = Self {
            fields,
            aliases: Vec::new(),
            selected: 0,
            advanced: false,
            mode: if scan {
                EntryMode::Suggestions
            } else {
                EntryMode::Manual
            },
            scanning: false,
            activity: Activity::Editing,
            focus: true,
            message: String::new(),
            error: None,
            operation: None,
            request: None,
            generation: 0,
            cancelled: Arc::new(AtomicBool::new(false)),
            subscriptions: Vec::new(),
            controls: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
        };
        for index in 0..4 {
            let mut previous = String::new();
            this.subscriptions
                .push(cx.observe(&this.fields[index], move |this, field, cx| {
                    let text = field.read(cx).text().to_string();
                    if text == previous {
                        return;
                    }
                    previous = text;
                    this.selected = 0;
                    this.error = None;
                    if index != 1 && this.activity == Activity::Editing {
                        this.operation = None;
                        this.message.clear();
                    }
                    cx.notify();
                }));
            this.subscriptions.push(cx.subscribe(
                &this.fields[index],
                move |this, _, event, cx| match event {
                    EditorEvent::Send | EditorEvent::Queue => this.connect(cx),
                    EditorEvent::Interrupt => this.close(cx),
                    EditorEvent::Move(delta) if index == 0 => {
                        let count = this.matches(cx).len().min(6);
                        if count > 0 {
                            this.selected = (this.selected.cast_signed() + delta)
                                .rem_euclid(count.cast_signed())
                                as usize;
                            cx.notify();
                        }
                    }
                    _ => {}
                },
            ));
        }
        if scan {
            this.scan(cx);
        }
        this
    }
    /// The parent persists Ready, then acknowledges the result here.
    pub fn saved(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        if self.activity != Activity::Saving {
            return;
        }
        self.activity = Activity::Editing;
        match result {
            Ok(()) => self.close(cx),
            Err(error) => {
                self.error = Some(error);
                self.message.clear();
                for field in &self.fields {
                    field.update(cx, |e, cx| e.set_enabled(true, cx));
                }
                cx.notify();
            }
        }
    }
    fn key(&mut self, event: &ev_gui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => self.close(cx),
            "tab" => self.focus_next(event.keystroke.modifiers.shift, window, cx),
            "enter" => {
                if self.controls[4].is_focused(window) {
                    self.setup(cx);
                } else if self.controls[2].is_focused(window) {
                    self.close(cx);
                } else if self.controls[0].is_focused(window) {
                    self.scan(cx);
                } else if self.controls[1].is_focused(window) {
                    self.advanced = !self.advanced;
                    cx.notify();
                } else if self.controls[6].is_focused(window) {
                    self.enter_manual(window, cx);
                } else if self.controls[5].is_focused(window) {
                    self.edit_connection(window, cx);
                } else {
                    self.connect(cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }
    fn focus_next(&self, reverse: bool, window: &mut Window, cx: &App) {
        if self.activity == Activity::Saving {
            return;
        }
        let setup = self
            .operation
            .as_ref()
            .is_some_and(|op| matches!(op.state.as_str(), "needs_start" | "needs_install"));
        let editing = self.activity == Activity::Editing;
        let mut handles = Vec::new();
        if editing {
            handles.push(self.fields[0].read(cx).focus_handle(cx).tab_stop(true));
            if !setup {
                handles.push(self.controls[0].clone());
                handles.push(self.controls[6].clone());
            }
        }
        handles.push(self.controls[1].clone());
        if editing && self.advanced {
            handles.extend(
                self.fields[1..]
                    .iter()
                    .map(|field| field.read(cx).focus_handle(cx).tab_stop(true)),
            );
        }
        if setup {
            handles.extend(self.controls[4..6].iter().cloned());
        }
        handles.push(self.controls[2].clone());
        if editing && !setup {
            handles.push(self.controls[3].clone());
        }
        let current = handles.iter().position(|handle| handle.is_focused(window));
        let next = match (current, reverse) {
            (Some(index), true) => (index + handles.len() - 1) % handles.len(),
            (Some(index), false) => (index + 1) % handles.len(),
            (None, _) => 0,
        };
        window.focus(&handles[next]);
    }
    fn edit_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.operation = None;
        self.message.clear();
        window.focus(&self.fields[0].read(cx).focus_handle(cx));
        cx.notify();
    }

    fn enter_manual(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.mode = EntryMode::Manual;
        self.operation = None;
        self.error = None;
        self.message.clear();
        for field in &self.fields {
            field.update(cx, |e, cx| e.set_text("", cx));
        }
        self.advanced = false;
        window.focus(&self.fields[0].read(cx).focus_handle(cx));
        cx.notify();
    }
    fn matches(&self, cx: &App) -> Vec<SSHAlias> {
        if self.mode == EntryMode::Manual {
            return Vec::new();
        }
        let query = self.fields[0].read(cx).text().to_ascii_lowercase();
        self.aliases
            .iter()
            .filter(|a| a.host.to_ascii_lowercase().contains(&query))
            .cloned()
            .collect()
    }
    fn scan(&mut self, cx: &mut Context<Self>) {
        if self.scanning {
            return;
        }
        self.mode = EntryMode::Suggestions;
        self.scanning = true;
        let generation = self.generation;
        let task = cx
            .background_executor()
            .spawn(async { local().ssh_aliases() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.scanning = false;
                if this.generation != generation {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(list) => {
                        this.aliases = list.aliases;
                        this.message = list.warnings.into_iter()
                            .filter(|warning| warning != "Aliases are local config suggestions; conditional rules are not evaluated.")
                            .collect::<Vec<_>>().join("\n");
                        if this.aliases.is_empty() && this.message.is_empty() {
                            this.message = "No SSH aliases found. Enter user@host above.".into();
                        }
                    }
                    Err(error) => {
                        this.error = Some(format!(
                            "Could not read SSH aliases: {error}. Enter a host manually."
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn connect(&mut self, cx: &mut Context<Self>) {
        // enter never authorizes setup, including after a failed check.
        if self.activity != Activity::Editing
            || self
                .operation
                .as_ref()
                .is_some_and(|o| matches!(o.state.as_str(), "needs_install" | "needs_start"))
        {
            return;
        }
        if let Some(operation) = self.operation.clone().filter(|op| op.state == "ready") {
            self.persist(&operation, cx);
            return;
        }
        let text = self.fields[0].read(cx).text().trim().to_string();
        let matches = self.matches(cx);
        let host = matches.get(self.selected).map_or(text, |a| a.host.clone());
        if host.is_empty() {
            self.error = Some("Enter an SSH alias or user@host.".into());
            cx.notify();
            return;
        }
        let name = self.fields[1].read(cx).text().trim().to_string();
        let socket = self.fields[3].read(cx).text().trim().to_string();
        let draft = crate::settings::store::SSHWorker {
            name: if name.is_empty() {
                worker_name(&host)
            } else {
                name
            },
            host: host.clone(),
            config: self.fields[2].read(cx).text().trim().into(),
            socket: if socket.is_empty() {
                "/automatic/ev.sock".into()
            } else {
                socket
            },
        };
        if let Err(error) = crate::settings::store::validate(&crate::settings::store::Form {
            ssh_workers: vec![draft],
            ..Default::default()
        }) {
            self.error = Some(error);
            cx.notify();
            return;
        }
        self.fields[0].update(cx, |e, cx| e.set_text(&host, cx));
        let request = SSHRequest {
            id: ev_client::new_input_id(),
            host,
            config: self.fields[2].read(cx).text().trim().into(),
            socket: self.fields[3].read(cx).text().trim().into(),
            action: "check".into(),
            previous: String::new(),
        };
        self.begin(request, cx);
    }
    fn setup(&mut self, cx: &mut Context<Self>) {
        let (Some(operation), Some(mut request)) = (self.operation.as_ref(), self.request.clone())
        else {
            return;
        };
        request.action = match operation.state.as_str() {
            "needs_install" => "install",
            "needs_start" => "start",
            _ => return,
        }
        .into();
        request.previous.clone_from(&operation.id);
        request.id = ev_client::new_input_id();
        self.begin(request, cx);
    }
    fn begin(&mut self, request: SSHRequest, cx: &mut Context<Self>) {
        self.cancel_operation();
        self.generation += 1;
        let generation = self.generation;
        self.cancelled = Arc::new(AtomicBool::new(false));
        let cancelled = self.cancelled.clone();
        self.activity = Activity::Working;
        // remove focus from setup confirmation before any later outcome.
        self.focus = true;
        self.error = None;
        self.operation = None;
        self.message = "Connecting securely over SSH...".into();
        self.request = Some(request.clone());
        for field in &self.fields {
            field.update(cx, |e, cx| e.set_enabled(false, cx));
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || poll_operation(&request, &cancelled, &tx));
        cx.spawn(async move |this, cx| {
            loop {
                ev_gui::Timer::after(Duration::from_millis(100)).await;
                let mut finished = false;
                while let Ok(result) = rx.try_recv() {
                    let updated = this.update(cx, |this, cx| this.receive(generation, result, cx));
                    if !matches!(updated, Ok(true)) {
                        finished = true;
                        break;
                    }
                }
                if finished
                    || !this
                        .update(cx, |this, _| this.generation == generation)
                        .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }
    fn receive(
        &mut self,
        generation: u64,
        result: Result<SSHOperation, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        self.activity = if result.as_ref().is_ok_and(|o| o.state == "running") {
            Activity::Working
        } else {
            Activity::Editing
        };
        match result {
            Ok(operation) => {
                self.message = if operation.message.is_empty() {
                    operation.phase.clone()
                } else {
                    operation.message.clone()
                };
                match operation.state.as_str() {
                    "ready" => {
                        self.persist(&operation, cx);
                    }
                    "failed" | "cancelled" => {
                        self.error = Some(std::mem::take(&mut self.message));
                    }
                    "running" | "needs_start" | "needs_install" => {}
                    _ => {
                        self.error = Some(
                            "Unexpected SSH operation state. Check the host before retrying."
                                .into(),
                        );
                    }
                }
                self.operation = Some(operation);
            }
            Err(error) => {
                self.error = Some(format!(
                    "{error}. Check SSH access in Terminal before retrying. Setup may have completed; Ev will not retry it automatically."
                ));
            }
        }
        if self.activity == Activity::Editing {
            for field in &self.fields {
                field.update(cx, |e, cx| e.set_enabled(true, cx));
            }
        }
        cx.notify();
        self.activity == Activity::Working
    }
    fn persist(&mut self, operation: &SSHOperation, cx: &mut Context<Self>) {
        self.activity = Activity::Saving;
        self.error = None;
        self.message = "Saving connection...".into();
        for field in &self.fields {
            field.update(cx, |e, cx| e.set_enabled(false, cx));
        }
        let name = self.fields[1].read(cx).text().trim().to_string();
        cx.emit(ConnectMachineEvent::Ready {
            name: if name.is_empty() {
                worker_name(&operation.host)
            } else {
                name
            },
            host: operation.host.clone(),
            config: operation.config.clone(),
            socket: operation.socket.clone(),
        });
        cx.notify();
    }
    fn cancel_operation(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        // completed checks remain eligible for the separately confirmed setup.
        if self
            .operation
            .as_ref()
            .is_some_and(|op| op.state != "running")
        {
            return;
        }
        if let Some(request) = &self.request {
            let id = request.id.clone();
            std::thread::spawn(move || {
                let _ = local().ssh_cancel(&id);
            });
        }
    }
    pub(crate) fn close(&mut self, cx: &mut Context<Self>) {
        if self.activity == Activity::Saving {
            return;
        }
        self.cancel_operation();
        self.generation += 1;
        cx.emit(ConnectMachineEvent::Closed);
    }
}
impl Drop for ConnectMachine {
    fn drop(&mut self) {
        self.cancel_operation();
    }
}
impl ConnectMachine {
    fn suggestions(&self, cx: &mut Context<Self>) -> ev_gui::Div {
        let matches = self.matches(cx);
        let mut panel =
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    button("ssh-scan", false)
                        .track_focus(&self.controls[0])
                        .debug_selector(|| "ssh-scan".into())
                        .child(if self.scanning {
                            "Reading SSH config..."
                        } else {
                            "Find SSH hosts"
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.scan(cx))),
                )
                .child(div().text_color(theme::muted()).child(
                    "From your local SSH config. No hosts are contacted until you connect.",
                ));
        for (index, alias) in matches.iter().take(6).enumerate() {
            let host = alias.host.clone();
            panel = panel.child(
                div()
                    .id(("ssh-alias", index))
                    .debug_selector(move || format!("ssh-alias-{index}"))
                    .p_2()
                    .rounded_md()
                    .bg(if index == self.selected {
                        theme::selected()
                    } else {
                        theme::raised()
                    })
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(icons::icon(Icon::Server, 18., theme::muted()))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .font_weight(ev_gui::FontWeight::SEMIBOLD)
                                    .child(alias.host.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(theme::muted())
                                    .child(crate::inspector::tilde(&alias.source)),
                            ),
                    )
                    .child(icons::icon(
                        if index == self.selected {
                            Icon::Check
                        } else {
                            Icon::ChevronRight
                        },
                        14.,
                        theme::muted(),
                    ))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.mode = EntryMode::Manual;
                        this.fields[0].update(cx, |e, cx| e.set_text(&host, cx));
                        this.selected = 0;
                        window.focus(&this.fields[0].read(cx).focus_handle(cx));
                        cx.notify();
                    })),
            );
        }
        panel
            .child(div().text_size(px(12.)).text_color(theme::muted()).child(
                if self.mode == EntryMode::Manual {
                    "Enter the exact SSH alias or user@host to connect."
                } else if matches.is_empty() && !self.scanning {
                    "No matching hosts. Enter a host directly, or use manual entry."
                } else {
                    "Choose a host, or enter one manually."
                },
            ))
            .child(
                button("ssh-manual", false)
                    .track_focus(&self.controls[6])
                    .child("Enter a host manually")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.enter_manual(window, cx);
                    })),
            )
    }
    fn setup_confirmation(&self, op: &SSHOperation, cx: &mut Context<Self>) -> ev_gui::Div {
        let install = op.state == "needs_install";
        let text = if install {
            format!(
                "{} / {}/{}\nInstall the bundled worker in ~/.local/share/ev/ssh/bin/ and start Ev. No sudo, downloads or credentials copied. Existing installations stay unchanged.",
                op.host, op.os, op.arch
            )
        } else {
            format!(
                "{} / {}/{}\nStart the existing Ev server. No installation or upgrade.",
                op.host, op.os, op.arch
            )
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .id("ssh-setup-details")
                    .debug_selector(|| "ssh-setup-details".into())
                    .p_3()
                    .bg(theme::panel())
                    .rounded_md()
                    .child(text),
            )
            .child(
                button("ssh-confirm-setup", true)
                    .track_focus(&self.controls[4])
                    .debug_selector(|| "ssh-confirm-setup".into())
                    .child(if install {
                        "Install and start"
                    } else {
                        "Start Ev"
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.setup(cx))),
            )
            .child(
                button("ssh-edit", false)
                    .track_focus(&self.controls[5])
                    .debug_selector(|| "ssh-edit".into())
                    .child("Edit connection instead")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.edit_connection(window, cx);
                    })),
            )
    }
}
impl ConnectMachine {
    fn progress(&self) -> ev_gui::Stateful<ev_gui::Div> {
        div()
            .id("ssh-progress")
            .debug_selector(|| "ssh-progress".into())
            .flex()
            .items_center()
            .gap_2()
            .child(icons::icon(Icon::ShieldCheck, 16., theme::muted()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(self.activity == Activity::Working, |row| {
                        row.child(div().font_weight(ev_gui::FontWeight::SEMIBOLD).child(
                            match self.operation.as_ref().map_or("", |o| o.phase.as_str()) {
                                "checking" => "Checking compatibility",
                                "installing" | "transferring" | "uploading" => "Transferring Ev",
                                "starting" => "Starting Ev",
                                "verifying" => "Verifying connection",
                                _ => "Connecting securely",
                            },
                        ))
                    })
                    .child(self.message.clone()),
            )
    }
    fn footer(&self, can_connect: bool, cx: &mut Context<Self>) -> ev_gui::Div {
        div().child(
            div()
                .flex()
                .justify_end()
                .gap_2()
                .child(
                    button("ssh-cancel", false)
                        .track_focus(&self.controls[2])
                        .debug_selector(|| "ssh-cancel".into())
                        .child("Cancel")
                        .when(self.activity == Activity::Saving, |b| b.opacity(0.5))
                        .when(self.activity != Activity::Saving, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                        }),
                )
                .when(can_connect, |row| {
                    row.child(
                        button("ssh-connect", true)
                            .track_focus(&self.controls[3])
                            .debug_selector(|| "ssh-connect".into())
                            .child(
                                if self
                                    .operation
                                    .as_ref()
                                    .is_some_and(|op| op.state == "ready")
                                {
                                    "Retry save".to_string()
                                } else {
                                    let host = self.matches(cx).get(self.selected).map_or_else(
                                        || self.fields[0].read(cx).text().trim().to_string(),
                                        |a| a.host.clone(),
                                    );
                                    if host.is_empty() {
                                        "Connect".into()
                                    } else {
                                        format!("Connect to {host}")
                                    }
                                },
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.connect(cx))),
                    )
                }),
        )
    }
}
impl Render for ConnectMachine {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.focus {
            self.focus = false;
            window.focus(&self.fields[0].read(cx).focus_handle(cx));
        }
        let matches = self.matches(cx);
        self.fields[0].update(cx, |e, _| e.set_suggesting(!matches.is_empty()));
        let setup = self
            .operation
            .as_ref()
            .filter(|o| matches!(o.state.as_str(), "needs_install" | "needs_start"));
        let mut panel = div().id("connect-machine").debug_selector(|| "connect-machine".into()).capture_key_down(cx.listener(Self::key))
            .capture_action(cx.listener(|this, _: &crate::editor::Complete, window, cx| this.focus_next(false, window, cx)))
            .w(px(560.)).p_6().flex().flex_col().gap_4().rounded_xl().bg(theme::raised()).border_1().border_color(theme::border()).text_color(theme::text()).text_size(px(13.))
            .child(div().flex().items_center().gap_3().child(icons::icon(Icon::Server, 24., theme::muted())).child(div().text_size(px(20.)).font_weight(ev_gui::FontWeight::SEMIBOLD).child("Connect a machine")))
            .child(div().text_color(theme::muted()).child("Use an SSH alias or user@host. Connect checks Ev without changing the remote machine."))
            .child(div().id("ssh-host").debug_selector(|| "ssh-host".into()).child(forms::input(&self.fields[0], 36.)));
        if self.activity == Activity::Editing && setup.is_none() {
            panel = panel.child(self.suggestions(cx));
        }
        panel = panel.child(
            button("ssh-advanced", false)
                .track_focus(&self.controls[1])
                .debug_selector(|| "ssh-advanced".into())
                .child(if self.advanced {
                    "Hide Advanced"
                } else {
                    "Advanced"
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    this.advanced = !this.advanced;
                    window.focus(&this.controls[1]);
                    cx.notify();
                })),
        );
        if self.advanced {
            for (index, label) in [
                (1, "Connection name"),
                (2, "SSH config (absolute path)"),
                (3, "Remote socket (absolute path)"),
            ] {
                panel = panel
                    .child(div().text_color(theme::muted()).child(label))
                    .child(
                        div()
                            .id(("ssh-field", index))
                            .debug_selector(move || format!("ssh-field-{index}"))
                            .child(forms::input(&self.fields[index], 32.)),
                    );
            }
        }
        if !self.message.is_empty() && self.error.is_none() {
            panel = panel.child(self.progress());
        }
        if let Some(op) = setup {
            panel = panel.child(self.setup_confirmation(op, cx));
        }
        if let Some(error) = &self.error {
            panel = panel.child(
                div()
                    .id("ssh-error")
                    .debug_selector(|| "ssh-error".into())
                    .text_color(theme::danger())
                    .child(error.clone()),
            );
        }
        let can_connect = self.activity == Activity::Editing && setup.is_none();
        panel.child(self.footer(can_connect, cx))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[ev_gui::test]
    fn hiding_advanced_keeps_escape_routed_to_dialog(cx: &mut ev_gui::TestAppContext) {
        let (form, cx) = cx.add_window_view(|_, cx| ConnectMachine::new(false, cx));
        let closed = std::rc::Rc::new(std::cell::Cell::new(false));
        let observed = closed.clone();
        let _subscription = cx.update(|_, cx| {
            cx.subscribe(&form, move |_, event, _| {
                if matches!(event, ConnectMachineEvent::Closed) {
                    observed.set(true);
                }
            })
        });
        cx.run_until_parked();
        let bounds = cx.debug_bounds("ssh-advanced").unwrap();
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            form.read_with(cx, |form, cx| {
                assert!(form.advanced);
                window.focus(&form.fields[2].read(cx).focus_handle(cx));
            });
        });
        let bounds = cx.debug_bounds("ssh-advanced").unwrap();
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        assert!(
            closed.get(),
            "Escape must reach the dialog after hiding the focused editor"
        );
    }

    #[ev_gui::test]
    fn editing_setup_returns_focus_to_visible_host(cx: &mut ev_gui::TestAppContext) {
        let (form, cx) = cx.add_window_view(|_, cx| ConnectMachine::new(false, cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            cx.bind_keys(crate::editor::bindings());
            form.update(cx, |form, cx| {
                form.operation = Some(SSHOperation {
                    state: "needs_install".into(),
                    ..Default::default()
                });
                window.focus(&form.controls[4]);
                cx.notify();
            });
        });
        cx.run_until_parked();
        let bounds = cx.debug_bounds("ssh-edit").unwrap();
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            form.read_with(cx, |form, cx| {
                assert!(
                    form.fields[0].read(cx).focus_handle(cx).is_focused(window),
                    "Edit connection must focus the visible host, not the removed confirmation"
                );
            });
        });
        cx.simulate_input(" ");
        cx.simulate_keystrokes("enter");
        form.read_with(cx, |form, cx| {
            assert_eq!(form.fields[0].read(cx).text(), " ");
            assert_eq!(
                form.error.as_deref(),
                Some("Enter an SSH alias or user@host.")
            );
            assert!(
                form.request.is_none(),
                "empty host must not contact any server"
            );
            assert!(form.operation.is_none());
        });
    }

    #[ev_gui::test]
    fn keyboard_editing_setup_returns_focus_to_host(cx: &mut ev_gui::TestAppContext) {
        let (form, cx) = cx.add_window_view(|_, cx| ConnectMachine::new(false, cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            cx.bind_keys(crate::editor::bindings());
            form.update(cx, |form, cx| {
                form.operation = Some(SSHOperation {
                    state: "needs_start".into(),
                    ..Default::default()
                });
                window.focus(&form.controls[5]);
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|window, cx| {
            form.read_with(cx, |form, cx| {
                assert!(form.operation.is_none());
                assert!(form.fields[0].read(cx).focus_handle(cx).is_focused(window));
                assert!(form.request.is_none());
            });
        });
    }

    #[ev_gui::test]
    fn enter_cannot_confirm_remote_setup(cx: &mut ev_gui::TestAppContext) {
        let (form, cx) = cx.add_window_view(|_, cx| ConnectMachine::new(false, cx));
        cx.update(|_, cx| {
            cx.bind_keys(crate::editor::bindings());
            form.update(cx, |form, cx| {
                form.fields[0].update(cx, |e, cx| e.set_text("my-host", cx));
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            form.update(cx, |form, cx| {
                form.receive(
                    form.generation,
                    Ok(SSHOperation {
                        state: "needs_install".into(),
                        host: "my-host".into(),
                        ..Default::default()
                    }),
                    cx,
                );
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        form.read_with(cx, |form, cx| {
            assert!(form.activity != Activity::Working);
            assert!(form.request.is_none(), "enter must not start a mutation");
            assert_eq!(form.fields[0].read(cx).text(), "my-host");
            assert_eq!(form.operation.as_ref().unwrap().state, "needs_install");
        });
        cx.simulate_keystrokes("escape");
        form.read_with(cx, |form, _| {
            assert!(form.cancelled.load(Ordering::Acquire));
            assert_eq!(form.generation, 1);
        });
    }
    #[ev_gui::test]
    fn search_arrows_and_tab_keep_native_focus(cx: &mut ev_gui::TestAppContext) {
        let (form, cx) = cx.add_window_view(|_, cx| ConnectMachine::new(false, cx));
        cx.update(|_, cx| {
            cx.bind_keys(crate::editor::bindings());
            form.update(cx, |form, cx| {
                form.mode = EntryMode::Suggestions;
                form.aliases = vec![
                    SSHAlias {
                        host: "alpha".into(),
                        source: "config".into(),
                    },
                    SSHAlias {
                        host: "beta".into(),
                        source: "config".into(),
                    },
                ];
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("down");
        form.read_with(cx, |form, _| assert_eq!(form.selected, 1));
        cx.simulate_input("be");
        cx.run_until_parked();
        form.read_with(cx, |form, cx| {
            assert_eq!(form.selected, 0);
            assert_eq!(form.matches(cx)[0].host, "beta");
        });
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| {
            form.read_with(cx, |form, cx| {
                assert!(!form.fields[0].read(cx).focus_handle(cx).is_focused(window));
            });
        });
        cx.simulate_keystrokes("tab enter");
        cx.run_until_parked();
        form.read_with(cx, |form, cx| {
            assert!(form.mode == EntryMode::Manual);
            assert_eq!(form.fields[0].read(cx).text(), "");
            assert!(form.matches(cx).is_empty());
        });
    }
    #[test]
    fn ready_waits_for_persistence_and_preserves_save_errors() {
        let mut cx = ev_gui::TestAppContext::single();
        let form = cx.new(|cx| ConnectMachine::new(false, cx));
        form.update(&mut cx, |form, cx| {
            form.fields[0].update(cx, |e, cx| e.set_text("draft", cx));
        });
        form.update(&mut cx, |form, cx| {
            form.receive(
                form.generation,
                Ok(SSHOperation {
                    state: "ready".into(),
                    host: "host".into(),
                    socket: "/tmp/ev.sock".into(),
                    ..Default::default()
                }),
                cx,
            );
            assert!(form.activity == Activity::Saving);
            form.saved(Err("Settings changed; retry saving.".into()), cx);
            assert!(form.activity != Activity::Saving);
            assert_eq!(
                form.error.as_deref(),
                Some("Settings changed; retry saving.")
            );
            assert_eq!(form.fields[0].read(cx).text(), "draft");
        });
    }
    #[test]
    fn old_generations_cannot_save_or_replace_current_errors() {
        let mut cx = ev_gui::TestAppContext::single();
        let form = cx.new(|cx| ConnectMachine::new(false, cx));
        form.update(&mut cx, |form, cx| {
            form.generation = 2;
            form.error = Some("current error".into());
            assert!(!form.receive(
                1,
                Ok(SSHOperation {
                    state: "ready".into(),
                    ..Default::default()
                }),
                cx
            ));
            assert!(form.activity == Activity::Editing);
            assert_eq!(form.error.as_deref(), Some("current error"));
            assert!(!form.receive(1, Err("old error".into()), cx));
            assert_eq!(form.error.as_deref(), Some("current error"));
        });
    }
    #[test]
    fn manual_entry_never_substitutes_a_matching_alias() {
        let mut cx = ev_gui::TestAppContext::single();
        let form = cx.new(|cx| ConnectMachine::new(false, cx));
        form.update(&mut cx, |form, cx| {
            form.aliases = vec![SSHAlias {
                host: "production".into(),
                source: "config".into(),
            }];
            form.fields[0].update(cx, |e, cx| e.set_text("prod", cx));
            assert!(
                form.matches(cx).is_empty(),
                "manual input must remain literal, not select production"
            );
        });
    }
    #[test]
    fn saving_cannot_be_closed_and_retry_does_not_recheck() {
        let mut cx = ev_gui::TestAppContext::single();
        let form = cx.new(|cx| ConnectMachine::new(false, cx));
        form.update(&mut cx, |form, cx| {
            form.receive(
                0,
                Ok(SSHOperation {
                    state: "ready".into(),
                    host: "verified".into(),
                    ..Default::default()
                }),
                cx,
            );
            form.close(cx);
            assert_eq!(form.generation, 0, "saving must not be cancelled");
            form.saved(Err("disk full".into()), cx);
            form.connect(cx);
            assert!(
                form.activity == Activity::Saving,
                "retry must only persist ready operation"
            );
            assert!(
                form.request.is_none(),
                "retry must not begin another SSH operation"
            );
        });
    }
    #[test]
    fn invalid_advanced_fields_fail_before_any_ssh_operation() {
        let mut cx = ev_gui::TestAppContext::single();
        let form = cx.new(|cx| ConnectMachine::new(false, cx));
        form.update(&mut cx, |form, cx| {
            form.fields[0].update(cx, |e, cx| e.set_text("buildbox", cx));
            form.fields[1].update(cx, |e, cx| e.set_text("Invalid Name", cx));
            form.connect(cx);
            assert!(form.request.is_none());
            assert!(form.error.is_some());
            assert!(form.activity == Activity::Editing);
        });
    }
    #[test]
    fn safe_names_derive_from_host_not_user() {
        assert_eq!(worker_name("Ciro@My-Host.example"), "my-hostexample");
        assert_eq!(worker_name("local"), "ssh-machine");
        assert_eq!(worker_name("user@__machine"), "machine");
        assert_eq!(worker_name("!!!"), "ssh-machine");
    }
}
