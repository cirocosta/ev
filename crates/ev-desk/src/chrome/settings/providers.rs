//! The Providers and Defaults tabs
//! (`144c5067:crates/ev-view/src/settings/providers.rs:528-1075`): the
//! machine chips, the notice, then either the connections (cards, the
//! editor of the selected one, what can be added) or the five roles of
//! the defaults; a footer with the status, Save, Discard edits and
//! Reload.

use ev_draw::color::Paint;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, TextFieldState, Ui};

use super::{action, field_label, field_style, footer_row, note, section, typed, value_box, words};
use crate::chrome::controls::{Button, Kind, button};
use crate::chrome::side::Choice;
use crate::settings::providers::{Act, Providers, ROLES, VOICES};
use crate::theme::{Styles, Type, bleed, radius, role as ink, space};

/// The words under the machines.
const NOTICE: &str = "Changes apply to new work. Existing sessions keep their model.";
/// What a machine that is not this one says of its connections.
const READ_ONLY: &str = "Connections and login are read-only remotely. Manage them on this machine; Defaults remain editable.";
/// What the connection editor says of a key.
const KEY_NOTE: &str = "The key goes to this machine's server and is not shown again. Copy and cut do nothing in the field, shown or not; Reveal draws it on screen until you leave.";
/// The key field's label and what it shows while empty.
const KEY_LABEL: &str = "API key (write only)";
/// Room for a full row of Codex effort chips at the reading control size.
const EFFORT_ROW_WIDTH: f32 = 376.0;
/// Room for either half of the row before its chips need to stack.
const EFFORT_GROUP_WIDTH: f32 = 210.0;

/// What the reader did in a frame of either tab.
#[derive(Default)]
pub struct Out {
    /// A click.
    pub act: Option<Act>,
    /// A field changed.
    pub changed: bool,
}

/// A choice of a row of them: a ghost button, the chosen one on `fill_2`;
/// one that cannot be used is the disabled look.
fn chip(ui: &mut Ui, styles: &Styles, id: Id, label: &str, on: bool, enabled: bool) -> bool {
    let spec = Button::new(Kind::Ghost, label).on(on).enabled(enabled);
    button(ui, styles, None, id, spec)
}

/// A row of choices, [`space::S4`] apart, the first one's words on the
/// text edge.
fn chips(ui: &mut Ui, id: &'static str, body: impl FnOnce(&mut Ui)) {
    ui.container(Id::new(id), &chip_row(Sizing::GROW), body);
}

fn chip_row(width: Sizing) -> Style {
    Style::row()
        .size(width, Sizing::FIT)
        .gap(space::S4)
        .align(Align::Start, Align::Center)
}

/// A labeled field, [`space::S4`] under its label; one that cannot be
/// edited shows its value.
fn field(
    ui: &mut Ui,
    styles: &Styles,
    id: Id,
    label: &str,
    state: &mut TextFieldState,
    enabled: bool,
    out: &mut Out,
) {
    let column = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S4);
    ui.container(id, &column, |ui| {
        field_label(ui, styles, label);
        if enabled {
            let style = field_style(ui, styles);
            let response = ui.text_field(Id::new("input"), state, "Use default", &style);
            out.changed |= response.changed;
        } else {
            value_box(ui, styles, Id::new("input"), state.text());
        }
    });
}

/// The API key's field: masked, so it shows one bullet per character, and
/// Enter sets the key. Returns whether Enter was pressed with a key typed.
fn key_field(ui: &mut Ui, styles: &Styles, s: &mut Providers, out: &mut Out) -> bool {
    // the field is a secret always; Reveal changes what is drawn, and
    // nothing else
    s.key.set_secret(true);
    s.key.set_revealed(s.reveal);
    let mut submitted = false;
    let column = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S4);
    ui.container(Id::new("f-key"), &column, |ui| {
        field_label(ui, styles, KEY_LABEL);
        if std::mem::take(&mut s.focus_key) {
            ui.focus(Id::new("input"));
        }
        let style = field_style(ui, styles);
        let response = ui.text_field(Id::new("input"), &mut s.key, "Paste a key", &style);
        out.changed |= response.changed;
        // the connection the key is being typed for, noted once
        if response.changed && s.key_for.is_none() {
            s.key_for = s
                .connection
                .and_then(|i| s.draft.connections.get(i))
                .map(|c| c.id.clone());
        }
        submitted = response.submitted;
        note(ui, styles, "key-note", KEY_NOTE);
    });
    submitted
}

/// The machine whose providers the tabs show: a label and the machines
/// as a row of ghost buttons, the chosen one on `fill_2`; what a change
/// applies to under them.
fn machines(ui: &mut Ui, styles: &Styles, list: &[Choice], s: &Providers, out: &mut Out) {
    let column = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S4);
    ui.container(Id::new("machines"), &column, |ui| {
        field_label(ui, styles, "Machine");
        let row = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S4)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("machine-chips"), &row, |ui| {
            for (at, (name, label)) in list.iter().enumerate() {
                let on = s.machine.as_deref() == Some(name.as_str());
                let id = Id::new("machine").with(at as u64);
                if chip(ui, styles, id, label, on, !s.busy) {
                    out.act = Some(Act::Machine(at));
                }
            }
        });
        note(ui, styles, "notice", NOTICE);
        if !s.overrides.is_empty() {
            note(ui, styles, "overrides", &s.overrides);
        }
    });
}

/// A connection: a list row with its name and, on the right, whether it
/// is configured; what it serves under them. The selected one is on
/// `fill_2`, one reading bleed outside its words; the toolkit draws the
/// hover and the keyboard's fill.
fn card(ui: &mut Ui, styles: &Styles, at: usize, s: &Providers, out: &mut Out) {
    let card = &s.cards[at];
    let chosen = s.connection == Some(at);
    let mut style = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(bleed::READING, space::S8))
        .gap(space::S2)
        .radius(radius::CONTROL);
    if chosen {
        style = style.fill(Paint::indexed(ink::FILL_2));
    }
    let clicked = ui
        .clickable(
            Id::new("card").with(at as u64),
            Role::ListItem,
            &card.name,
            &style,
            |ui, _| {
                let head = Style::row()
                    .size(Sizing::GROW, Sizing::FIT)
                    .gap(space::S12)
                    .align(Align::Start, Align::Center);
                ui.container(Id::new("head"), &head, |ui| {
                    let name = Style::row().size(Sizing::GROW, Sizing::FIT);
                    ui.container(Id::new("name"), &name, |ui| {
                        ui.label(
                            Id::new("l"),
                            &card.name,
                            &typed(styles, Type::UI, ink::TEXT),
                            false,
                        );
                    });
                    // configured is a fact, not something waiting: no amber
                    let word = if card.configured {
                        "Configured"
                    } else {
                        "Not configured"
                    };
                    ui.label(
                        Id::new("state"),
                        word,
                        &typed(styles, Type::LABEL, ink::TEXT_2),
                        false,
                    );
                });
                let meta = typed(styles, Type::LABEL, ink::TEXT_2);
                ui.label(Id::new("detail"), &card.detail, &meta, true);
                if !card.problem.is_empty() {
                    ui.label(Id::new("problem"), &card.problem, &meta, true);
                }
            },
        )
        .clicked();
    if clicked && !s.busy {
        out.act = Some(Act::Select(at));
    }
}

/// A row of buttons, [`space::S8`] apart, the first one's box on the
/// column's box.
fn buttons(ui: &mut Ui, id: &'static str, body: impl FnOnce(&mut Ui)) {
    let style = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S8)
        .align(Align::Start, Align::Center);
    ui.container(Id::new(id), &style, body);
}

// the rows, the editor and the adds, in the order they show
#[allow(clippy::too_many_lines)]
fn connections(ui: &mut Ui, styles: &Styles, s: &mut Providers, out: &mut Out) {
    let manage = s.manage();
    let busy = s.busy;
    section(ui, styles, "connections", "Connections", |ui| {
        if !manage {
            note(ui, styles, "read-only", READ_ONLY);
        }
        let column = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S4);
        ui.container(Id::new("cards"), &column, |ui| {
            for at in 0..s.cards.len() {
                card(ui, styles, at, s, out);
            }
        });
    });
    // what the editor needs of the selected connection, as booleans: a
    // steady frame copies no text
    let selected = s
        .connection
        .and_then(|i| s.draft.connections.get(i))
        .map(|c| {
            let saved = s.reply.as_ref().is_some_and(|r| {
                r.snapshot
                    .config
                    .connections
                    .iter()
                    .any(|saved| saved.id == c.id)
            });
            (
                matches!(c.adapter.as_str(), "codex" | "claude"),
                c.adapter == "chat",
                saved,
            )
        });
    if let Some((fixed_adapter, chat, saved)) = selected {
        let editable = manage && !busy;
        section(ui, styles, "editor", "Connection details", |ui| {
            field(
                ui,
                styles,
                Id::new("f-name"),
                "Name",
                &mut s.conn[0],
                editable,
                out,
            );
            field(
                ui,
                styles,
                Id::new("f-id"),
                "Connection ID (stable; changing it affects references)",
                &mut s.conn[3],
                editable && !fixed_adapter && !saved,
                out,
            );
            if chat {
                field(
                    ui,
                    styles,
                    Id::new("f-url"),
                    "API URL (HTTPS or loopback HTTP)",
                    &mut s.conn[1],
                    editable,
                    out,
                );
            }
            if !fixed_adapter {
                field(
                    ui,
                    styles,
                    Id::new("f-models"),
                    "Model IDs (comma-separated)",
                    &mut s.conn[2],
                    editable,
                    out,
                );
            }
            if manage {
                if fixed_adapter {
                    note(
                        ui,
                        styles,
                        "login-note",
                        "Use codex login or claude auth login on this machine, then choose Automatic.",
                    );
                } else {
                    let submitted = key_field(ui, styles, s, out);
                    let typed = !s.key.is_empty();
                    let ready = !busy && typed;
                    let reveal = if s.reveal { "Hide" } else { "Reveal" };
                    buttons(ui, "key-actions", |ui| {
                        if action(ui, styles, Id::new("set-key"), "Set key", ready, false)
                            || (submitted && ready)
                        {
                            out.act = Some(Act::SetKey);
                        }
                        let ghost = |kind, label| Button::new(kind, label).enabled(typed);
                        if button(
                            ui,
                            styles,
                            None,
                            Id::new("clear-key"),
                            ghost(Kind::Ghost, "Clear"),
                        ) {
                            out.act = Some(Act::ClearKey);
                        }
                        if button(
                            ui,
                            styles,
                            None,
                            Id::new("reveal-key"),
                            ghost(Kind::Ghost, reveal),
                        ) {
                            out.act = Some(Act::Reveal);
                        }
                    });
                }
                buttons(ui, "login", |ui| {
                    if action(ui, styles, Id::new("auto"), "Automatic", !busy, false) {
                        out.act = Some(Act::Auth(ev_protocol::providers::AuthSource::Auto));
                    }
                    if action(ui, styles, Id::new("logout"), "Log out", !busy, false) {
                        out.act = Some(Act::Auth(ev_protocol::providers::AuthSource::LoggedOut));
                    }
                    if action(
                        ui,
                        styles,
                        Id::new("remove"),
                        "Remove connection",
                        !busy,
                        false,
                    ) {
                        out.act = Some(Act::Remove);
                    }
                });
            }
        });
    }
    if manage && let Some(reply) = &s.reply {
        section(ui, styles, "adds", "Add a connection", |ui| {
            buttons(ui, "add-buttons", |ui| {
                for (at, adapter) in reply.snapshot.adapters.iter().enumerate() {
                    let taken = matches!(adapter.id.as_str(), "codex" | "claude")
                        && s.draft.connections.iter().any(|c| c.adapter == adapter.id);
                    if action(
                        ui,
                        styles,
                        Id::new("add").with(at as u64),
                        &s.adds[at],
                        !busy && !taken,
                        false,
                    ) {
                        out.act = Some(Act::Add(at));
                    }
                }
            });
        });
    }
}

/// Options for a role's field: the chosen one filled.
fn options<'a>(
    ui: &mut Ui,
    styles: &Styles,
    (id, style): (&'static str, &Style),
    (role, field): (usize, usize),
    values: impl Iterator<Item = &'a str>,
    (current, editable): (&str, bool),
    out: &mut Out,
) {
    ui.container(Id::new(id), style, |ui| {
        for (at, value) in values.enumerate() {
            let label = if value.is_empty() { "Default" } else { value };
            let on = current == value;
            if chip(
                ui,
                styles,
                Id::new("o").with(at as u64),
                label,
                on,
                editable,
            ) {
                out.act = Some(Act::Set(role, field, value.to_owned()));
            }
        }
    });
}

/// Both groups keep their IDs when the second moves below the first.
fn effort_options<'a>(
    ui: &mut Ui,
    styles: &Styles,
    width: f32,
    role: usize,
    values: &(impl Iterator<Item = &'a str> + Clone),
    selection: (&str, bool),
    out: &mut Out,
) {
    let count = values.clone().count();
    let single_column = width < EFFORT_GROUP_WIDTH;
    let stacked = single_column || count > 3 && width < EFFORT_ROW_WIDTH;
    let groups = if stacked {
        Style::column()
    } else {
        Style::row()
    }
    .size(Sizing::GROW, Sizing::FIT)
    .gap(space::S4);
    let chip_group = if single_column {
        Style::column().gap(space::S4)
    } else {
        chip_row(Sizing::FIT)
    };
    let split = count.div_ceil(2);
    ui.container(Id::new("effort-options"), &groups, |ui| {
        for (group, start) in [("lower", 0), ("higher", split)] {
            options(
                ui,
                styles,
                (group, &chip_group),
                (role, 1),
                values.clone().skip(start).take(split),
                selection,
                out,
            );
        }
    });
}

/// A labeled row of choices: the label [`space::S4`] above it.
fn labeled(
    ui: &mut Ui,
    styles: &Styles,
    id: &'static str,
    label: &str,
    body: impl FnOnce(&mut Ui),
) {
    let column = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S4);
    ui.container(Id::new(id), &column, |ui| {
        field_label(ui, styles, label);
        body(ui);
    });
}

// one role: a heading, its connections, and the fields it has, as a
// section on the page with no box
#[allow(clippy::too_many_lines)]
fn role(ui: &mut Ui, styles: &Styles, i: usize, width: f32, s: &mut Providers, out: &mut Out) {
    let (name, capability) = ROLES[i];
    let editable = s.can_set_defaults() && !s.busy;
    // borrowed, not copied: a steady frame allocates nothing
    let reply = s.reply.clone();
    let providers: &[ev_protocol::providers::ProviderInfo] =
        reply.as_ref().map_or(&[], |r| &r.snapshot.providers);
    let Providers {
        draft,
        roles,
        audit,
        realtime_model,
        ..
    } = s;
    let assignment = i.checked_sub(1).map(|index| draft.defaults.roles()[index]);
    let connection = assignment.map_or(draft.defaults.work.connection.as_str(), |a| {
        a.connection.as_str()
    });
    let outer = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S12);
    ui.container(Id::new("role").with(i as u64), &outer, |ui| {
        let head = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S8)
            .padding(Edges {
                left: bleed::READING,
                right: 0.0,
                top: 0.0,
                bottom: 0.0,
            })
            .align(Align::Start, Align::Center);
        ui.container(Id::new("head"), &head, |ui| {
            ui.label(
                Id::new("name"),
                name,
                &typed(styles, Type::TITLE, ink::TEXT),
                false,
            );
            if let Some(assignment) = assignment {
                let label = if assignment.enabled {
                    "Enabled"
                } else {
                    "Disabled"
                };
                if chip(
                    ui,
                    styles,
                    Id::new("enabled"),
                    label,
                    assignment.enabled,
                    editable,
                ) {
                    out.act = Some(Act::Toggle(i));
                }
            }
        });
        let rows = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S16);
        ui.container(Id::new("rows"), &rows, |ui| {
            chips(ui, "connections", |ui| {
                for (at, p) in providers
                    .iter()
                    .filter(|p| p.capabilities.iter().any(|c| c == capability))
                    .enumerate()
                {
                    let on = connection == p.id;
                    if chip(
                        ui,
                        styles,
                        Id::new("c").with(at as u64),
                        &p.name,
                        on,
                        editable,
                    ) {
                        out.act = Some(Act::Choose(i, p.id.clone()));
                    }
                }
            });
            if i == 2 {
                words(
                    ui,
                    Id::new("audit"),
                    audit,
                    &typed(styles, Type::UI, ink::TEXT),
                    false,
                );
            }
            if i < 2 {
                let column = Style::column()
                    .size(Sizing::GROW, Sizing::FIT)
                    .gap(space::S4);
                ui.container(Id::new("model-block"), &column, |ui| {
                    field(
                        ui,
                        styles,
                        Id::new("model"),
                        "Model ID",
                        &mut roles[i][0],
                        editable,
                        out,
                    );
                    // the connection's models: suggestions under the field
                    if let Some(p) = providers.iter().find(|p| p.id == connection) {
                        chips(ui, "models", |ui| {
                            for (at, m) in p.models.iter().enumerate() {
                                if chip(
                                    ui,
                                    styles,
                                    Id::new("m").with(at as u64),
                                    m,
                                    false,
                                    editable,
                                ) {
                                    out.act = Some(Act::Set(i, 0, m.clone()));
                                }
                            }
                        });
                    }
                });
                if let Some(p) = providers.iter().find(|p| p.id == connection)
                    && matches!(p.adapter.as_str(), "codex" | "claude")
                {
                    let model = roles[i][0].text();
                    let model = if model.is_empty() {
                        p.default_model
                            .as_deref()
                            .or_else(|| p.models.first().map(String::as_str))
                            .unwrap_or_default()
                    } else {
                        model
                    };
                    let choices = p.model_efforts.get(model);
                    let leading: &[&str] = match (choices.is_some(), p.adapter.as_str()) {
                        (true, _) => &[""],
                        (false, "claude") => &["low", "medium", "high"],
                        (false, _) => &["", "minimal", "low", "medium", "high"],
                    };
                    let values = leading
                        .iter()
                        .copied()
                        .chain(choices.into_iter().flatten().map(String::as_str));
                    labeled(ui, styles, "effort", "Effort", |ui| {
                        effort_options(
                            ui,
                            styles,
                            width,
                            i,
                            &values,
                            (roles[i][1].text(), editable),
                            out,
                        );
                    });
                }
            }
            if matches!(i, 1 | 2) {
                field(
                    ui,
                    styles,
                    Id::new("budget"),
                    "Budget (runs per hour, positive when enabled)",
                    &mut roles[i][2],
                    editable,
                    out,
                );
            }
            if i == 3 {
                if !realtime_model.is_empty() {
                    note(ui, styles, "live-model", realtime_model);
                }
                labeled(ui, styles, "voice", "Voice", |ui| {
                    options(
                        ui,
                        styles,
                        ("voice-options", &chip_row(Sizing::GROW)),
                        (i, 3),
                        VOICES.iter().copied(),
                        (roles[i][3].text(), editable),
                        out,
                    );
                });
            }
        });
    });
}

/// The Providers tab (`defaults` false) or the Defaults tab.
pub fn body(
    ui: &mut Ui,
    styles: &Styles,
    list: &[Choice],
    defaults: bool,
    width: f32,
    s: &mut Providers,
) -> Out {
    let mut out = Out::default();
    machines(ui, styles, list, s, &mut out);
    if s.reply.is_none() {
        return out;
    }
    if defaults {
        for i in 0..ROLES.len() {
            role(ui, styles, i, width, s, &mut out);
        }
    } else {
        connections(ui, styles, s, &mut out);
    }
    out
}

/// The footer: the status, then Discard edits and Reload (secondary) and
/// Save, the ink one, last.
pub fn footer(ui: &mut Ui, styles: &Styles, s: &Providers, stacked: bool) -> Option<Act> {
    let mut act = None;
    let status = if s.status.is_empty() && s.dirty {
        "Unsaved changes"
    } else {
        &s.status
    };
    footer_row(ui, styles, status, stacked, |ui| {
        if action(
            ui,
            styles,
            Id::new("discard"),
            "Discard edits",
            !s.busy && (s.dirty || !s.key.is_empty()),
            false,
        ) {
            act = Some(Act::Discard);
        }
        let reload = if s.confirm_reload {
            "Confirm reload (discard edits)"
        } else {
            "Reload"
        };
        if action(ui, styles, Id::new("reload"), reload, !s.busy, false) {
            act = Some(Act::Reload);
        }
        let save = if s.busy { "Working..." } else { "Save" };
        if action(ui, styles, Id::new("save"), save, !s.busy && s.dirty, true) {
            act = Some(Act::Save);
        }
    });
    act
}
