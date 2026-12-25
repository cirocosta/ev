//! Native create and details sheet. Each edit has its own revisioned receipt.

use ev_draw::geom::Point;
use ev_live::{RequestError, Wakes};
use ev_protocol::assistants::{
    AssistantConfig, CreateAssistant, MAX_ASSISTANT_INSTRUCTIONS, NamedAssistantId,
    RenameAssistant, SaveAssistantInstructions,
};
use ev_ui::{Align, Anchor, Edges, Id, Sizing, Style, TextFieldState, TextFieldStyle, Ui};

use super::{Desk, Entry, Foreground, Identity, Reply};
use crate::chrome::controls::{Button, Kind, button};
use crate::chrome::page_shell::typed;
use crate::chrome::popup::{self, Popup};
use crate::theme::{Styles, Type, role, space};
use ev_host::Time;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Create,
    Rename,
    Instructions,
    UseLatest,
    Close,
}

struct Pending {
    ticket: u64,
    registration: u64,
    who: Identity,
    action: Action,
    origin: Foreground,
}

pub(super) struct Form {
    id: NamedAssistantId,
    machine: Arc<str>,
    baseline: Option<AssistantConfig>,
    name: TextFieldState,
    project: TextFieldState,
    instructions: TextFieldState,
    pending: Option<Pending>,
    error: Option<String>,
    focus_name: bool,
    focus_back: Option<Id>,
    choosing_machine: bool,
}

impl Form {
    fn new(id: NamedAssistantId, machine: Arc<str>, baseline: Option<AssistantConfig>) -> Self {
        let mut form = Self {
            id,
            machine,
            baseline,
            name: TextFieldState::default(),
            project: TextFieldState::default(),
            instructions: TextFieldState::default(),
            pending: None,
            error: None,
            focus_name: true,
            focus_back: None,
            choosing_machine: false,
        };
        if let Some(config) = &form.baseline {
            form.name.set_text(&config.name);
            form.instructions.set_text(&config.instructions);
        }
        form
    }

    fn identity(&self) -> Identity {
        Identity {
            machine: Arc::clone(&self.machine),
            id: self.id.clone(),
        }
    }
}

impl Desk {
    pub(crate) fn new_named_assistant(&mut self) {
        if self.named_assistants.dialog_open() {
            return;
        }
        let machine = self.shown_tab().map(|tab| &tab.key.machine);
        let preferred = machine
            .into_iter()
            .chain([&Arc::<str>::from(crate::assistant_ops::LOCAL)])
            .find_map(|name| {
                self.named_assistants
                    .machines
                    .get_key_value(name)
                    .filter(|(_, m)| m.connected && m.supported)
                    .map(|(name, _)| Arc::clone(name))
            });
        let Some(machine) = preferred.or_else(|| {
            self.named_assistants
                .machines
                .iter()
                .find(|(_, m)| m.connected && m.supported)
                .map(|(name, _)| Arc::clone(name))
        }) else {
            return;
        };
        self.show_named_form(Form::new(ev_client::new_assistant_id(), machine, None));
    }

    fn show_named_form(&mut self, mut form: Form) {
        self.named_assistants.new_intent();
        form.focus_back = self.focused.at;
        self.named_assistants.form = Some(form);
        self.again = true;
    }

    pub(crate) fn named_assistant_header(&mut self, ui: &mut Ui, at: usize) {
        let Some(who) = self
            .tabs
            .get(at)
            .and_then(|tab| self.named_identity(&tab.key))
        else {
            return;
        };
        let Some(entry) = self.named_assistants.entry(&who) else {
            return;
        };
        let row = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .align(Align::Start, Align::Center)
            .gap(space::S8)
            .padding(Edges::xy(space::S12, space::S4));
        let mut edit = false;
        ui.container(Id::new("named-assistant-header"), &row, |ui| {
            let info = Style::column().size(Sizing::GROW, Sizing::FIT);
            ui.container(Id::new("assistant-info"), &info, |ui| {
                ui.label_truncated(
                    Id::new("assistant-title"),
                    &entry.title,
                    &self.styles.ui_medium,
                );
                let subtitle = entry
                    .config
                    .project
                    .as_ref()
                    .map(|project| format!("{} · {project}", who.machine));
                ui.label_truncated(
                    Id::new("assistant-machine"),
                    subtitle.as_deref().unwrap_or(&who.machine),
                    &self.styles.label,
                );
            });
            edit = button(
                ui,
                &self.styles,
                None,
                Id::new("assistant-details"),
                Button::new(Kind::Secondary, "Assistant details"),
            );
        });
        if edit && !self.named_assistants.dialog_open() {
            self.show_named_form(Form::new(who.id, who.machine, Some(entry.config.clone())));
        }
    }

    pub(crate) fn declare_named_assistant_dialog(&mut self, ui: &mut Ui) {
        let Some(form) = &self.named_assistants.form else {
            return;
        };
        let who = form.identity();
        let latest = self
            .named_assistants
            .machines
            .get(&who.machine)
            .and_then(|m| m.entries.get(&who.id))
            .map(|entry| entry.config.revision.as_str());
        let online = self.named_assistants.registration(&who).is_some();
        let machines: Vec<_> = self
            .named_assistants
            .machines
            .iter()
            .filter_map(|(name, m)| (m.connected && m.supported).then_some(name.as_ref()))
            .collect();
        let form = self.named_assistants.form.as_mut().expect("form present");
        let action = dialog(ui, &self.styles, form, &machines, online, latest);
        match action {
            Some(Action::Close) => self.close_named_form(true),
            Some(Action::UseLatest) => {
                if let Some(config) = self.named_assistants.entry(&who).map(|e| e.config.clone()) {
                    let form = self.named_assistants.form.as_mut().expect("form present");
                    if let Some(old) = &form.baseline {
                        if form.name.text() == old.name {
                            form.name.set_text(&config.name);
                        }
                        if form.instructions.text() == old.instructions {
                            form.instructions.set_text(&config.instructions);
                        }
                    }
                    form.baseline = Some(config);
                    form.error = None;
                    self.again = true;
                }
            }
            Some(action) => self.submit_named_form(action),
            None => {}
        }
    }

    fn close_named_form(&mut self, restore: bool) {
        if let Some(form) = self.named_assistants.form.take() {
            if restore {
                self.restore_to = form.focus_back;
                self.restore_focus = true;
            }
            self.again = true;
        }
    }

    fn submit_named_form(&mut self, action: Action) {
        let origin = self.foreground();
        let ticket = self.named_assistants.ticket();
        let Some(form) = &self.named_assistants.form else {
            return;
        };
        if form.pending.is_some() {
            return;
        }
        let who = form.identity();
        let Some(registration) = self.named_assistants.registration(&who) else {
            return;
        };
        let hub = self.wiring.hub();
        let wake = Wakes::new(|| {});
        let name = form.name.text().trim().to_owned();
        let instructions = || form.instructions.text().to_owned();
        let revision = || {
            form.baseline
                .as_ref()
                .expect("edit baseline")
                .revision
                .clone()
        };
        let reply = match action {
            Action::Create => {
                let project = form.project.text().trim();
                hub.create_assistant(
                    &who.machine,
                    CreateAssistant {
                        id: who.id.clone(),
                        name,
                        project: (!project.is_empty()).then(|| project.to_owned()),
                        instructions: instructions(),
                    },
                    wake,
                )
            }
            Action::Rename => hub.rename_assistant(
                &who.machine,
                who.id.clone(),
                RenameAssistant {
                    revision: revision(),
                    name,
                },
                wake,
            ),
            Action::Instructions => hub.save_assistant_instructions(
                &who.machine,
                who.id.clone(),
                SaveAssistantInstructions {
                    revision: revision(),
                    instructions: instructions(),
                },
                wake,
            ),
            _ => return,
        };
        let form = self.named_assistants.form.as_mut().expect("form present");
        form.error = None;
        form.pending = Some(Pending {
            ticket,
            registration,
            who: who.clone(),
            action,
            origin,
        });
        self.named_request(reply, move |answer| {
            Reply::Config(who, registration, ticket, answer)
        });
        self.again = true;
    }

    pub(super) fn named_config_reply(
        &mut self,
        now: Time,
        who: Identity,
        registration: u64,
        ticket: u64,
        answer: Result<AssistantConfig, RequestError>,
    ) {
        let live = self.named_reply_live(&who.machine, registration);
        let Some(form) = &mut self.named_assistants.form else {
            return;
        };
        let Some(pending) = form
            .pending
            .take_if(|p| p.ticket == ticket && p.registration == registration && p.who == who)
        else {
            return;
        };
        self.again = true;
        if !live {
            form.error = Some(
                "The machine connection changed. Check the current settings before trying again."
                    .to_owned(),
            );
            return;
        }
        let config = match answer {
            Ok(config) if config.id == who.id => config,
            Ok(_) => {
                form.error = Some("The server returned a different assistant.".to_owned());
                return;
            }
            Err(error) => {
                form.error = Some(error.to_string());
                if let Some(m) = self.named_assistants.machines.get_mut(&who.machine) {
                    m.next = now;
                }
                return;
            }
        };
        if let Some(m) = self.named_assistants.machines.get_mut(&who.machine) {
            // An already pending read may have sampled an earlier revision.
            m.catalog_invalidated = m.catalog.is_some();
            m.next = now + super::REFRESH;
            m.entries
                .entry(who.id.clone())
                .or_insert_with(|| Entry::new(config.clone()))
                .config(config.clone());
        }
        if pending.action == Action::Create {
            self.close_named_form(true);
            if self.foreground_live(pending.origin) {
                self.ask_named_open(who, Some(pending.origin), None);
            }
            return;
        }
        if pending.action == Action::Rename {
            form.name.set_text(&config.name);
        }
        if pending.action == Action::Instructions {
            form.instructions.set_text(&config.instructions);
        }
        // A receipt's other field may have changed on the server. Keep a
        // locally edited field, but otherwise show the authoritative value.
        if let Some(old) = &form.baseline {
            if pending.action != Action::Rename && form.name.text() == old.name {
                form.name.set_text(&config.name);
            }
            if pending.action != Action::Instructions
                && form.instructions.text() == old.instructions
            {
                form.instructions.set_text(&config.instructions);
            }
        }
        form.baseline = Some(config);
    }
}

fn column(gap: f32) -> Style {
    Style::column().size(Sizing::GROW, Sizing::FIT).gap(gap)
}

fn action(ui: &mut Ui, styles: &Styles, id: &str, label: &str, kind: Kind, enabled: bool) -> bool {
    button(
        ui,
        styles,
        None,
        Id::new(id),
        Button::new(kind, label).enabled(enabled),
    )
}

fn field(
    ui: &mut Ui,
    styles: &Styles,
    name: &'static str,
    label: &str,
    state: &mut TextFieldState,
    multiline: bool,
    locked: bool,
) {
    ui.label(
        Id::within(Id::new("field-label"), Id::new(name)),
        label,
        &styles.label,
        false,
    );
    if locked {
        ui.label(Id::new(name), state.text(), &styles.ui, true);
        return;
    }
    let mut look = TextFieldStyle::from_theme(ui.theme());
    if multiline {
        look.max_lines = 5;
    } else {
        look = look.single_line();
    }
    ui.text_field(Id::new(name), state, label, &look);
}

#[allow(clippy::too_many_lines)] // one native modal declaration
fn dialog(
    ui: &mut Ui,
    styles: &Styles,
    form: &mut Form,
    machines: &[&str],
    online: bool,
    latest: Option<&str>,
) -> Option<Action> {
    let window = ui.input().size;
    let root = Style::column().size(Sizing::Fixed(window.w), Sizing::Fixed(window.h));
    let covering = root.align(Align::Center, Align::Center);
    let modal = Id::new("named-assistant-dialog");
    let pending = form.pending.is_some();
    let creating = form.baseline.is_none();
    let title = if creating {
        "New assistant"
    } else {
        "Assistant details"
    };
    let mut out = None;
    ui.modal(modal, Anchor::Window { x: Align::Start, y: Align::Start, offset: Point::default() }, &root, |ui| {
        let width = (window.w - 32.0).clamp(1.0, 480.0);
        let max_height = (window.h - 32.0).max(1.0);
        let panel = Popup::PALETTE.panel().size(Sizing::Fixed(width), Sizing::fit(0.0, max_height)).padding(Edges::all(space::S12));
        let shown = popup::backdrop(ui, "Dismiss assistant details", &covering, title, &panel, |ui| {
            ui.scroll(Id::new("assistant-form-scroll"), &Style::column().size(Sizing::GROW, Sizing::fit(0.0, (max_height - 24.0).max(1.0))), |ui| {
                ui.container(Id::new("assistant-form"), &column(space::S8), |ui| {
                    ui.label(Id::new("title"), title, &typed(styles, Type::TITLE, role::TEXT), false);
                    if form.focus_name && ui.focus_requests_allowed() { ui.focus(Id::new("name")); form.focus_name = false; }
                    field(ui, styles, "name", "Name", &mut form.name, false, pending);
                    ui.label(Id::new("machine-label"), "Machine", &styles.label, false);
                    if creating && !pending && machines.iter().any(|&name| name != form.machine.as_ref()) {
                        let select = format!("Machine: {}", form.machine);
                        if action(ui, styles, "machine", &select, Kind::Secondary, true) { form.choosing_machine = !form.choosing_machine; ui.request_frame(); }
                        if form.choosing_machine {
                            for &machine in machines {
                                if popup::item(ui, styles, &Popup::MENU, Id::within(Id::new("machine-option"), Id::new(machine)), popup::Item { checked: *form.machine == *machine, ..popup::Item::new(machine) }) {
                                    form.machine = machine.into(); form.choosing_machine = false; ui.focus(Id::new("machine")); ui.request_frame();
                                }
                            }
                        }
                    } else { ui.label(Id::new("machine-value"), &form.machine, &styles.ui, false); }
                    if let Some(config) = &form.baseline {
                        ui.label(Id::new("project-label"), "Project folder", &styles.label, false);
                        ui.label(Id::new("project-value"), config.project.as_deref().unwrap_or("Not set"), &styles.ui, true);
                    } else {
                        field(ui, styles, "project", "Project folder (optional)", &mut form.project, false, pending);
                        ui.label(Id::new("project-hint"), "A path on the selected machine. It can’t be changed after creation.", &styles.small, true);
                    }
                    field(ui, styles, "instructions", "Instructions", &mut form.instructions, true, pending);
                    let valid_instructions = form.instructions.text().len() <= MAX_ASSISTANT_INSTRUCTIONS;
                    let error = form.error.as_deref().or((!online).then_some("This assistant’s machine is offline.")).or((!valid_instructions).then_some("Instructions exceed 64 KiB."));
                    if let Some(error) = error { ui.label(Id::new("assistant-error"), error, &styles.error, true); }
                    let foot = Style::row().size(Sizing::GROW, Sizing::FIT).align(Align::End, Align::Center).gap(space::S8);
                    let enabled = online && !pending;
                    let valid_name = !form.name.text().trim().is_empty();
                    if let Some(config) = &form.baseline
                        && latest.is_some_and(|revision| revision != config.revision)
                        && action(ui, styles, "use-latest", "Use latest revision", Kind::Secondary, enabled) { out = Some(Action::UseLatest); }
                    ui.container(Id::new("foot"), &foot, |ui| {
                        if action(ui, styles, "close", if creating { "Cancel" } else { "Close" }, Kind::Ghost, !pending) { out = Some(Action::Close); }
                        if creating {
                            if action(ui, styles, "create", if pending { "Creating…" } else { "Create assistant" }, Kind::Primary, enabled && valid_name && valid_instructions) { out = Some(Action::Create); }
                        } else if let Some(config) = &form.baseline {
                            if action(ui, styles, "rename", "Rename", Kind::Secondary, enabled && valid_name && form.name.text().trim() != config.name) { out = Some(Action::Rename); }
                            if action(ui, styles, "save", "Save instructions", Kind::Primary, enabled && valid_instructions && form.instructions.text() != config.instructions) { out = Some(Action::Instructions); }
                            if pending { ui.label(Id::new("saving"), "Saving…", &styles.label, false); }
                        }
                    });
                });
            });
        });
        if shown.scrim.clicked() && !pending { out = Some(Action::Close); }
    });
    if ui.dismissed(modal) && !pending {
        out = Some(Action::Close);
    }
    out
}
