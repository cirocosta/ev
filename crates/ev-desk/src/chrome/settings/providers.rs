//! The Providers and Defaults tabs
//! (`144c5067:crates/ev-view/src/settings/providers.rs:528-1075`): the
//! machine chips, the notice, then either the connections (cards, the
//! editor of the selected one, what can be added) or the five roles of
//! the defaults; a footer with the status, Save, Discard edits and
//! Reload.

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, TextFieldState, Ui};

use super::{action, dim, note, section_title, sized};
use crate::chrome::controls::{Button, Kind, button};
use crate::chrome::side::Choice;
use crate::settings::providers::{Act, Providers, ROLES, VOICES};
use crate::theme::{Styles, slots};

/// The words under the machines.
const NOTICE: &str = "Changes apply to new work. Existing sessions keep their model.";
/// What a machine that is not this one says of its connections.
const READ_ONLY: &str = "Connections and login are read-only remotely. Manage them on this machine; Defaults remain editable.";
/// What the connection editor says of a key.
const KEY_NOTE: &str = "The key goes to this machine's server and is not shown again. Copy and cut do nothing in the field, shown or not; Reveal draws it on screen until you leave.";
/// The key field's label and what it shows while empty.
const KEY_LABEL: &str = "API key (write only)";

/// What the reader did in a frame of either tab.
#[derive(Default)]
pub struct Out {
    /// A click.
    pub act: Option<Act>,
    /// A field changed.
    pub changed: bool,
}

/// A 26 point chip: the chosen one filled.
fn chip(ui: &mut Ui, styles: &Styles, id: Id, label: &str, on: bool, enabled: bool) -> bool {
    let border = ui.theme().border;
    let mut style = Style::row()
        .size(Sizing::FIT, Sizing::Fixed(26.0))
        .padding(Edges::xy(10.0, 0.0))
        .radius(6.0)
        .border(1.0, border)
        .align(Align::Center, Align::Center);
    let mut text = sized(styles.body, 12.5, None);
    if on {
        style = style.fill(Paint::indexed(slots::SELECTED));
    } else {
        text = dim(text);
    }
    if !enabled {
        ui.container(id, &style, |ui| ui.label(Id::new("l"), label, &text, false));
        return false;
    }
    ui.clickable(id, Role::Button, label, &style, |ui, _| {
        ui.label(Id::new("l"), label, &text, false);
    })
    .clicked()
}

fn chips(ui: &mut Ui, id: &'static str, body: impl FnOnce(&mut Ui)) {
    let style = Style::row().size(Sizing::GROW, Sizing::FIT).gap(6.0);
    ui.container(Id::new(id), &style, body);
}

/// A labeled field; one that cannot be edited shows its value.
fn field(
    ui: &mut Ui,
    styles: &Styles,
    id: Id,
    label: &str,
    state: &mut TextFieldState,
    enabled: bool,
    out: &mut Out,
) {
    let column = Style::column().size(Sizing::GROW, Sizing::FIT).gap(4.0);
    ui.container(id, &column, |ui| {
        ui.label(
            Id::new("label"),
            label,
            &dim(sized(styles.body, 12.5, None)),
            false,
        );
        if enabled {
            let style = super::super::start::field_style(ui, styles);
            let response = ui.text_field(Id::new("input"), state, "Use default", &style);
            out.changed |= response.changed;
        } else {
            let (background, border) = (ui.theme().background, ui.theme().border);
            let boxed = Style::row()
                .size(Sizing::GROW, Sizing::Fixed(34.0))
                .padding(Edges::xy(10.0, 0.0))
                .radius(6.0)
                .fill(background)
                .border(1.0, border)
                .align(Align::Start, Align::Center);
            ui.container(Id::new("input"), &boxed, |ui| {
                ui.label(
                    Id::new("value"),
                    state.text(),
                    &dim(sized(styles.body, 13.0, None)),
                    false,
                );
            });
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
    let column = Style::column().size(Sizing::GROW, Sizing::FIT).gap(4.0);
    ui.container(Id::new("f-key"), &column, |ui| {
        ui.label(
            Id::new("label"),
            KEY_LABEL,
            &dim(sized(styles.body, 12.5, None)),
            false,
        );
        if std::mem::take(&mut s.focus_key) {
            ui.focus(Id::new("input"));
        }
        let style = super::super::start::field_style(ui, styles);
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
    });
    submitted
}

fn boxed(ui: &mut Ui, id: Id, gap: f32, body: impl FnOnce(&mut Ui)) {
    let (raised, border) = (ui.theme().raised, ui.theme().border);
    let style = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(16.0, 16.0))
        .gap(gap)
        .fill(raised)
        .radius(8.0)
        .border(1.0, border);
    ui.container(id, &style, body);
}

fn machines(ui: &mut Ui, styles: &Styles, list: &[Choice], s: &Providers, out: &mut Out) {
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(12.0)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("machines"), &row, |ui| {
        ui.label(
            Id::new("caption"),
            "Machine",
            &dim(sized(styles.body, 12.0, None)),
            false,
        );
        chips(ui, "machine-chips", |ui| {
            for (at, (name, label)) in list.iter().enumerate() {
                let on = s.machine.as_deref() == Some(name.as_str());
                if chip(
                    ui,
                    styles,
                    Id::new("machine").with(at as u64),
                    label,
                    on,
                    !s.busy,
                ) {
                    out.act = Some(Act::Machine(at));
                }
            }
        });
    });
}

fn card(ui: &mut Ui, styles: &Styles, at: usize, s: &Providers, out: &mut Out) {
    let card = &s.cards[at];
    let (raised, border, accent) = (ui.theme().raised, ui.theme().border, ui.theme().accent);
    let chosen = s.connection == Some(at);
    let style = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(16.0, 14.0))
        .gap(4.0)
        .fill(raised)
        .radius(8.0)
        .border(1.0, if chosen { accent } else { border });
    let clicked = ui
        .clickable(
            Id::new("card").with(at as u64),
            Role::Button,
            &card.name,
            &style,
            |ui, _| {
                let head = Style::row()
                    .size(Sizing::GROW, Sizing::FIT)
                    .gap(12.0)
                    .align(Align::Start, Align::Center);
                ui.container(Id::new("head"), &head, |ui| {
                    let name = Style::row().size(Sizing::GROW, Sizing::FIT);
                    ui.container(Id::new("name"), &name, |ui| {
                        let font = styles.crumb_title.font;
                        ui.label(
                            Id::new("l"),
                            &card.name,
                            &sized(styles.body, 13.0, Some(font)),
                            false,
                        );
                    });
                    let state = sized(styles.body, 11.0, None);
                    let state = if card.configured {
                        TextStyle {
                            paint: Paint::indexed(ev_ui::slot::ACCENT),
                            ..state
                        }
                    } else {
                        dim(state)
                    };
                    let word = if card.configured {
                        "Configured"
                    } else {
                        "Not configured"
                    };
                    ui.label(Id::new("state"), word, &state, false);
                });
                ui.label(
                    Id::new("detail"),
                    &card.detail,
                    &dim(sized(styles.body, 12.0, None)),
                    true,
                );
                if !card.problem.is_empty() {
                    ui.label(
                        Id::new("problem"),
                        &card.problem,
                        &dim(sized(styles.body, 12.0, None)),
                        true,
                    );
                }
            },
        )
        .clicked();
    if clicked && !s.busy {
        out.act = Some(Act::Select(at));
    }
}

// the cards, the editor and the adds, in the order they show
#[allow(clippy::too_many_lines)]
fn connections(ui: &mut Ui, styles: &Styles, s: &mut Providers, out: &mut Out) {
    let manage = s.manage();
    let busy = s.busy;
    if !manage {
        note(ui, styles, "read-only", READ_ONLY);
    }
    section_title(ui, styles, "connections-title", "Connections");
    let column = Style::column().size(Sizing::GROW, Sizing::FIT).gap(8.0);
    ui.container(Id::new("cards"), &column, |ui| {
        for at in 0..s.cards.len() {
            card(ui, styles, at, s, out);
        }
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
        boxed(ui, Id::new("editor"), 12.0, |ui| {
            section_title(ui, styles, "editor-title", "Connection details");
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
                    note(ui, styles, "key-note", KEY_NOTE);
                    let typed = !s.key.is_empty();
                    let ready = !busy && typed;
                    let reveal = if s.reveal { "Hide" } else { "Reveal" };
                    chips(ui, "key-actions", |ui| {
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
                chips(ui, "login", |ui| {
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
        section_title(ui, styles, "add-title", "Add a connection");
        chips(ui, "adds", |ui| {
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
    }
}

/// A row of options for a role's field: the chosen one filled.
fn options(
    ui: &mut Ui,
    styles: &Styles,
    id: &'static str,
    (role, field): (usize, usize),
    values: &[&str],
    (current, editable): (&str, bool),
    out: &mut Out,
) {
    chips(ui, id, |ui| {
        for (at, value) in values.iter().enumerate() {
            let label = if value.is_empty() { "Default" } else { value };
            let on = current == *value;
            if chip(
                ui,
                styles,
                Id::new("o").with(at as u64),
                label,
                on,
                editable,
            ) {
                out.act = Some(Act::Set(role, field, (*value).to_owned()));
            }
        }
    });
}

// one role: a header, its connection chips, and the fields it has
#[allow(clippy::too_many_lines)]
fn role(ui: &mut Ui, styles: &Styles, i: usize, s: &mut Providers, out: &mut Out) {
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
        ..
    } = s;
    let assignment = draft.defaults.roles()[i];
    boxed(ui, Id::new("role").with(i as u64), 12.0, |ui| {
        let head = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(8.0)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("head"), &head, |ui| {
            let font = styles.crumb_title.font;
            ui.label(
                Id::new("name"),
                name,
                &sized(styles.body, 16.0, Some(font)),
                false,
            );
            if i != 0 {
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
        chips(ui, "connections", |ui| {
            for (at, p) in providers
                .iter()
                .filter(|p| p.capabilities.iter().any(|c| c == capability))
                .enumerate()
            {
                let on = assignment.connection == p.id;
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
            ui.label(
                Id::new("audit"),
                audit,
                &sized(styles.body, 13.0, None),
                false,
            );
        }
        if i < 2 {
            field(
                ui,
                styles,
                Id::new("model"),
                "Model ID",
                &mut roles[i][0],
                editable,
                out,
            );
            if let Some(p) = providers.iter().find(|p| p.id == assignment.connection) {
                chips(ui, "models", |ui| {
                    for (at, m) in p.models.iter().enumerate() {
                        if chip(ui, styles, Id::new("m").with(at as u64), m, false, editable) {
                            out.act = Some(Act::Set(i, 0, m.clone()));
                        }
                    }
                });
                if matches!(p.adapter.as_str(), "codex" | "claude") {
                    ui.label(
                        Id::new("effort"),
                        "Effort",
                        &dim(sized(styles.body, 12.5, None)),
                        false,
                    );
                    let values: &[&str] = if p.adapter == "claude" {
                        &["low", "medium", "high"]
                    } else {
                        &["", "minimal", "low", "medium", "high"]
                    };
                    options(
                        ui,
                        styles,
                        "effort-options",
                        (i, 1),
                        values,
                        (roles[i][1].text(), editable),
                        out,
                    );
                }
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
            note(ui, styles, "live-model", "Model: gpt-live-1-codex");
            ui.label(
                Id::new("voice"),
                "Voice",
                &dim(sized(styles.body, 12.5, None)),
                false,
            );
            options(
                ui,
                styles,
                "voice-options",
                (i, 3),
                &VOICES,
                (roles[i][3].text(), editable),
                out,
            );
        }
    });
}

/// The Providers tab (`defaults` false) or the Defaults tab.
pub fn body(
    ui: &mut Ui,
    styles: &Styles,
    list: &[Choice],
    defaults: bool,
    s: &mut Providers,
) -> Out {
    let mut out = Out::default();
    machines(ui, styles, list, s, &mut out);
    note(ui, styles, "notice", NOTICE);
    if !s.overrides.is_empty() {
        note(ui, styles, "overrides", &s.overrides);
    }
    if s.reply.is_none() {
        return out;
    }
    if defaults {
        for i in 0..ROLES.len() {
            role(ui, styles, i, s, &mut out);
        }
    } else {
        connections(ui, styles, s, &mut out);
    }
    out
}

/// The footer: the status, Save, Discard edits, Reload.
pub fn footer(ui: &mut Ui, styles: &Styles, s: &Providers) -> Option<Act> {
    let mut act = None;
    let line = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(0.0, 12.0))
        .gap(8.0)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("footer"), &line, |ui| {
        let words = Style::row().size(Sizing::GROW, Sizing::FIT);
        ui.container(Id::new("status"), &words, |ui| {
            let text = if s.status.is_empty() && s.dirty {
                "Unsaved changes"
            } else {
                &s.status
            };
            ui.label(
                Id::new("l"),
                text,
                &dim(sized(styles.body, 12.0, None)),
                true,
            );
        });
        let save = if s.busy { "Working..." } else { "Save" };
        if action(ui, styles, Id::new("save"), save, !s.busy && s.dirty, true) {
            act = Some(Act::Save);
        }
        if action(
            ui,
            styles,
            Id::new("discard"),
            "Discard edits",
            !s.busy,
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
    });
    act
}
