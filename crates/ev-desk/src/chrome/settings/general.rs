//! The General tab (`144c5067:crates/ev-view/src/settings.rs:597-680`,
//! `settings/workers.rs:95-191`): Preferences (notification sounds,
//! system-wide dictation), Connections (SSH workers), and a footer with
//! the status, Reload and Save changes. A banner asks what to do with
//! unsaved edits when the reader closes the page.

use ev_draw::color::Paint;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};

use super::{action, field_label, field_style, footer_row, note, section, typed, value_box, words};
use crate::chrome::controls::{Button, Kind, button};
use crate::settings::general::{General, MOST_WORKERS, WorkerRow};
use crate::theme::{Styles, Type, bleed, height, page, radius, role, space};

/// The words under the two preferences about what the dictation asks for.
pub const DICTATION_NOTE: &str = "Dictation asks for Accessibility and Microphone access. It sees every keystroke\u{2019}s keycode and modifiers, never the text. Audio is sent to OpenAI using your Codex login. Off by default.";
/// Notification sounds are saved for the pending sound implementation.
pub const NOT_BUILT: &str =
    "This viewer does not play notification sounds yet. The choice is saved in the settings file.";
/// The labels of a worker's fields.
const LABELS: [&str; 4] = [
    "Name (target ssh:NAME)",
    "SSH alias",
    "SSH config (optional absolute path)",
    "Remote Ev socket (absolute path)",
];

/// What the tab shows besides the edits.
// independent facts of one frame, not a state machine
#[allow(clippy::struct_excessive_bools)]
pub struct Facts<'a> {
    /// The file was read well and nothing is out.
    pub editable: bool,
    /// A read or write is out.
    pub busy: bool,
    /// The footer's words.
    pub status: &'a str,
    /// The page asks what to do with the edits.
    pub confirming: bool,
    /// The form differs from the file.
    pub dirty: bool,
    /// The last save found the file changed.
    pub conflict: bool,
}

/// What the reader did.
// independent things a frame's clicks can say, not a state machine
#[allow(clippy::struct_excessive_bools)]
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Out {
    /// The sounds switch.
    pub sounds: bool,
    /// The dictation switch.
    pub dictation: bool,
    /// The SSH workers header.
    pub toggle_workers: bool,
    /// "Add SSH worker".
    pub add: bool,
    /// "Remove worker", by index.
    pub remove: Option<usize>,
    /// A field changed.
    pub changed: bool,
    /// Escape in a field.
    pub escaped: bool,
    /// Reload.
    pub reload: bool,
    /// Save changes.
    pub save: bool,
    /// "Keep editing".
    pub keep: bool,
    /// "Discard and close".
    pub discard: bool,
}

/// The words of a preference: the node's name, the title, the line under
/// it, and the switch's name for the window.
#[derive(Clone, Copy)]
struct Words<'a> {
    id: &'static str,
    title: &'a str,
    description: &'a str,
    switch: &'a str,
}

/// A switch with its words: title (`ui`) and description (`label`, the
/// second ink) on the text edge, "On" or "Off" and the track ending on
/// the right text edge. The track is [`page::SWITCH`]; on is the ink,
/// since amber means "waiting for you".
fn preference(ui: &mut Ui, styles: &Styles, words: &Words, on: bool, enabled: bool) -> bool {
    let Words {
        id,
        title,
        description,
        switch,
    } = *words;
    // the switch's box takes a step of 4 beside the track; the row's right
    // padding gives it back so the track ends on the text edge
    let line = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges {
            left: bleed::READING,
            right: bleed::READING - space::S4,
            top: 0.0,
            bottom: 0.0,
        })
        .gap(space::S24)
        .align(Align::Start, Align::Center);
    let mut clicked = false;
    ui.container(Id::new(id), &line, |ui| {
        let words = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S2);
        ui.container(Id::new("words"), &words, |ui| {
            ui.label(
                Id::new("title"),
                title,
                &typed(styles, Type::UI, role::TEXT),
                false,
            );
            ui.label(
                Id::new("description"),
                description,
                &typed(styles, Type::LABEL, role::TEXT_2),
                true,
            );
        });
        let track_style = Style::row()
            .size(Sizing::FIT, Sizing::Fixed(height::CONTROL))
            .gap(space::S8)
            .padding(Edges::xy(space::S4, 0.0))
            .radius(radius::CONTROL)
            .align(Align::Center, Align::Center);
        let body = |ui: &mut Ui| {
            ui.label(
                Id::new("state"),
                if on { "On" } else { "Off" },
                &typed(styles, Type::LABEL, role::TEXT_2),
                false,
            );
            let (width, tall) = page::SWITCH;
            let track = Style::row()
                .size(Sizing::Fixed(width), Sizing::Fixed(tall))
                .padding(Edges::all(space::S2))
                .radius(tall / 2.0)
                .align(if on { Align::End } else { Align::Start }, Align::Center)
                .fill(Paint::indexed(if on { role::TEXT } else { role::FILL_2 }));
            ui.container(Id::new("track"), &track, |ui| {
                let side = tall - 2.0 * space::S2;
                let knob = Style::row()
                    .size(Sizing::Fixed(side), Sizing::Fixed(side))
                    .radius(side / 2.0)
                    .fill(Paint::indexed(role::BG));
                ui.container(Id::new("knob"), &knob, |_| {});
            });
        };
        if enabled {
            clicked = ui
                .clickable(
                    Id::new("switch"),
                    Role::Button,
                    switch,
                    &track_style,
                    |ui, _| {
                        body(ui);
                    },
                )
                .clicked();
        } else {
            ui.container(Id::new("switch"), &track_style, body);
        }
    });
    clicked
}

/// A labeled field of a worker, [`space::S4`] under its label; one that
/// cannot be edited shows its value.
fn worker_field(
    ui: &mut Ui,
    styles: &Styles,
    (i, label): (usize, &str),
    state: &mut ev_ui::TextFieldState,
    (focus, enabled): (bool, bool),
    out: &mut Out,
) {
    let field = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S4);
    ui.container(Id::new("field").with(i as u64), &field, |ui| {
        field_label(ui, styles, label);
        if enabled {
            if focus {
                ui.focus(Id::new("input"));
            }
            let style = field_style(ui, styles);
            let response = ui.text_field(Id::new("input"), state, "", &style);
            out.changed |= response.changed;
            out.escaped |= response.escaped;
        } else {
            // a field cannot be disabled: its value is only shown
            value_box(ui, styles, Id::new("input"), state.text());
        }
    });
}

fn worker(
    ui: &mut Ui,
    styles: &Styles,
    at: usize,
    row: &mut WorkerRow,
    focus: bool,
    enabled: bool,
    out: &mut Out,
) {
    let column = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S16);
    ui.container(Id::new("worker").with(at as u64), &column, |ui| {
        for (i, (label, state)) in LABELS.iter().zip(row.fields.iter_mut()).enumerate() {
            worker_field(
                ui,
                styles,
                (i, label),
                state,
                (focus && i == 0, enabled),
                out,
            );
        }
        let actions = Style::row().size(Sizing::GROW, Sizing::FIT);
        ui.container(Id::new("actions"), &actions, |ui| {
            if action(
                ui,
                styles,
                Id::new("remove"),
                "Remove worker",
                enabled,
                false,
            ) {
                out.remove = Some(at);
            }
        });
    });
}

fn workers(ui: &mut Ui, styles: &Styles, edits: &mut General, enabled: bool, out: &mut Out) {
    let column = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S16);
    ui.container(Id::new("workers"), &column, |ui| {
        // a ghost disclosure, its words on the text edge
        let title = if edits.workers_open {
            "SSH workers \u{25be}"
        } else {
            "SSH workers \u{25b8}"
        };
        let toggle = Button::new(Kind::Ghost, title)
            .named("SSH workers")
            .enabled(enabled);
        let head = Style::row().size(Sizing::GROW, Sizing::FIT);
        ui.container(Id::new("workers-head"), &head, |ui| {
            out.toggle_workers = button(ui, styles, None, Id::new("toggle-workers"), toggle);
        });
        if !edits.workers_open {
            return;
        }
        note(
            ui,
            styles,
            "workers-note",
            "Ev must already run remotely. Saved changes reload on this machine only.",
        );
        if let Some(error) = &edits.ssh_invalid {
            words(ui, Id::new("invalid"), error, &styles.error, true);
        }
        let focus = edits.focus_worker.take();
        for (at, row) in edits.workers.iter_mut().enumerate() {
            worker(ui, styles, at, row, focus == Some(at), enabled, out);
        }
        let label = if edits.ssh_invalid.is_some() {
            "Replace invalid SSH workers"
        } else {
            "Add SSH worker"
        };
        let room = edits.workers.len() < MOST_WORKERS;
        let actions = Style::row().size(Sizing::GROW, Sizing::FIT);
        ui.container(Id::new("add-row"), &actions, |ui| {
            if action(ui, styles, Id::new("add"), label, enabled && room, false) {
                out.add = true;
            }
        });
    });
}

/// The banner of unsaved edits at close: a block on `fill_1` one bleed
/// outside the text edge, its words and Keep editing, Discard and close.
pub fn banner(ui: &mut Ui, styles: &Styles, busy: bool) -> (bool, bool) {
    let style = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(bleed::READING, space::S12))
        .gap(space::S12)
        .fill(Paint::indexed(role::FILL_1))
        .radius(radius::BLOCK);
    let (mut keep, mut discard) = (false, false);
    ui.container(Id::new("confirm"), &style, |ui| {
        ui.label(
            Id::new("words"),
            "Unsaved settings. Keep editing to save in each tab, or discard all edits.",
            &typed(styles, Type::UI, role::TEXT),
            true,
        );
        let buttons = Style::row().size(Sizing::GROW, Sizing::FIT).gap(space::S8);
        ui.container(Id::new("buttons"), &buttons, |ui| {
            keep = action(ui, styles, Id::new("keep"), "Keep editing", true, false);
            discard = action(
                ui,
                styles,
                Id::new("discard"),
                "Discard and close",
                !busy,
                false,
            );
        });
    });
    (keep, discard)
}

/// The tab's content: both sections, with no box.
pub fn body(ui: &mut Ui, styles: &Styles, facts: &Facts, edits: &mut General) -> Out {
    let mut out = Out::default();
    let enabled = facts.editable;
    section(ui, styles, "preferences", "Preferences", |ui| {
        let sounds = Words {
            id: "sounds",
            title: "Notification sounds",
            description: "Play sounds for other sessions at the alert volume.",
            switch: "Notification sounds switch",
        };
        out.sounds = preference(ui, styles, &sounds, !edits.sounds_off, enabled);
        let dictation = Words {
            id: "dictation",
            title: "System-wide dictation",
            description: if cfg!(target_os = "macos") {
                "Hold left ⌥Space in any app to type into the focused field."
            } else {
                "Hold left Option-Space in any app to type into the focused field."
            },
            switch: "System-wide dictation switch",
        };
        out.dictation = preference(ui, styles, &dictation, edits.dictation_on, enabled);
        let notes = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S4);
        ui.container(Id::new("preferences-notes"), &notes, |ui| {
            note(ui, styles, "dictation-note", DICTATION_NOTE);
            note(ui, styles, "not-built", NOT_BUILT);
        });
    });
    section(ui, styles, "connections", "Connections", |ui| {
        workers(ui, styles, edits, enabled, &mut out);
    });
    out
}

/// The footer: the status, Reload, and Save changes, the ink one, last.
pub fn footer(ui: &mut Ui, styles: &Styles, facts: &Facts, stacked: bool, out: &mut Out) {
    footer_row(ui, styles, facts.status, stacked, |ui| {
        let reload = if facts.conflict {
            "Reload (conflict)"
        } else {
            "Reload"
        };
        out.reload = action(ui, styles, Id::new("reload"), reload, !facts.busy, false);
        let save = if facts.busy {
            "Working..."
        } else {
            "Save changes"
        };
        out.save = action(
            ui,
            styles,
            Id::new("save"),
            save,
            !facts.busy && facts.dirty,
            true,
        );
    });
}
