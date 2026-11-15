//! The General tab (`144c5067:crates/ev-view/src/settings.rs:597-680`,
//! `settings/workers.rs:95-191`): Preferences (notification sounds,
//! system-wide dictation), Connections (SSH workers), and a footer with
//! the status, Reload and Save changes. A banner asks what to do with
//! unsaved edits when the reader closes the page.

use ev_draw::color::Paint;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};

use super::{action, dim, note, section_title, sized};
use crate::settings::general::{General, MOST_WORKERS, WorkerRow};
use crate::theme::Styles;

/// The words under the two preferences about what the dictation asks for.
pub const DICTATION_NOTE: &str = "Dictation asks for Accessibility and Microphone access. It sees every keystroke\u{2019}s keycode and modifiers, never the text. Off by default.";
/// What this viewer says about sound and dictation: the choice is kept,
/// the feature is not built.
pub const NOT_BUILT: &str = "This viewer does not play sounds or take dictation yet. The choices are saved in the settings file and apply when it does.";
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

fn boxed(ui: &mut Ui, id: &'static str, body: impl FnOnce(&mut Ui)) {
    let (raised, border) = (ui.theme().raised, ui.theme().border);
    let style = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .fill(raised)
        .radius(8.0)
        .border(1.0, border);
    ui.container(Id::new(id), &style, body);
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

/// A switch with its words: title and description on the left, "On" or
/// "Off" and the track on the right.
fn preference(ui: &mut Ui, styles: &Styles, words: &Words, on: bool, enabled: bool) -> bool {
    let Words {
        id,
        title,
        description,
        switch,
    } = *words;
    let line = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(20.0, 20.0))
        .gap(24.0)
        .align(Align::Start, Align::Center);
    let mut clicked = false;
    ui.container(Id::new(id), &line, |ui| {
        let words = Style::column().size(Sizing::GROW, Sizing::FIT).gap(4.0);
        ui.container(Id::new("words"), &words, |ui| {
            ui.label(
                Id::new("title"),
                title,
                &sized(styles.body, 13.0, None),
                false,
            );
            ui.label(
                Id::new("description"),
                description,
                &dim(sized(styles.body, 12.0, None)),
                true,
            );
        });
        let track_style = Style::row()
            .size(Sizing::FIT, Sizing::Fixed(28.0))
            .gap(8.0)
            .padding(Edges::xy(4.0, 0.0))
            .radius(6.0)
            .align(Align::Center, Align::Center);
        let body = |ui: &mut Ui| {
            ui.label(
                Id::new("state"),
                if on { "On" } else { "Off" },
                &dim(sized(styles.body, 12.0, None)),
                false,
            );
            let track = Style::row()
                .size(Sizing::Fixed(34.0), Sizing::Fixed(20.0))
                .padding(Edges::xy(3.0, 3.0))
                .radius(10.0)
                .align(if on { Align::End } else { Align::Start }, Align::Center)
                // on is the ink: amber means "waiting for you"
                .fill(Paint::indexed(if on {
                    crate::theme::role::TEXT
                } else {
                    crate::theme::role::FILL_2
                }));
            ui.container(Id::new("track"), &track, |ui| {
                let knob = Style::row()
                    .size(Sizing::Fixed(14.0), Sizing::Fixed(14.0))
                    .radius(7.0)
                    .fill(Paint::indexed(ev_ui::slot::BACKGROUND));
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

fn hairline(ui: &mut Ui, id: &'static str) {
    let border = ui.theme().border;
    let style = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(1.0))
        .fill(border);
    ui.container(Id::new(id), &style, |_| {});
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
    let column = Style::column().size(Sizing::GROW, Sizing::FIT).gap(8.0);
    ui.container(Id::new("worker").with(at as u64), &column, |ui| {
        for (i, (label, state)) in LABELS.iter().zip(row.fields.iter_mut()).enumerate() {
            let field = Style::column().size(Sizing::GROW, Sizing::FIT).gap(4.0);
            ui.container(Id::new("field").with(i as u64), &field, |ui| {
                ui.label(
                    Id::new("label"),
                    label,
                    &sized(styles.body, 13.0, None),
                    false,
                );
                if enabled {
                    if focus && i == 0 {
                        ui.focus(Id::new("input"));
                    }
                    let style = super::super::start::field_style(ui, styles);
                    let response = ui.text_field(Id::new("input"), state, "", &style);
                    out.changed |= response.changed;
                    out.escaped |= response.escaped;
                } else {
                    // a field cannot be disabled: its value is only shown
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
}

fn workers(ui: &mut Ui, styles: &Styles, edits: &mut General, enabled: bool, out: &mut Out) {
    let pad = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(20.0, 20.0))
        .gap(12.0);
    ui.container(Id::new("workers"), &pad, |ui| {
        let header = Style::row()
            .size(Sizing::FIT, Sizing::Fixed(24.0))
            .padding(Edges::xy(4.0, 0.0))
            .radius(6.0)
            .align(Align::Start, Align::Center);
        let title = if edits.workers_open {
            "SSH workers \u{25be}"
        } else {
            "SSH workers \u{25b8}"
        };
        let id = Id::new("toggle-workers");
        let words = |ui: &mut Ui| {
            ui.label(Id::new("l"), title, &sized(styles.body, 13.0, None), false);
        };
        if enabled {
            out.toggle_workers = ui
                .clickable(id, Role::Button, "SSH workers", &header, |ui, _| words(ui))
                .clicked();
        } else {
            ui.container(id, &header, words);
        }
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
            ui.label(Id::new("invalid"), error, &styles.error, true);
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
        if action(ui, styles, Id::new("add"), label, enabled && room, false) {
            out.add = true;
        }
    });
}

/// The banner of unsaved edits at close.
pub fn banner(ui: &mut Ui, styles: &Styles, busy: bool) -> (bool, bool) {
    let (raised, accent) = (ui.theme().raised, ui.theme().accent);
    let style = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(16.0, 16.0))
        .gap(12.0)
        .fill(raised)
        .radius(8.0)
        .border(1.0, accent);
    let (mut keep, mut discard) = (false, false);
    ui.container(Id::new("confirm"), &style, |ui| {
        ui.label(
            Id::new("words"),
            "Unsaved settings. Keep editing to save in each tab, or discard all edits.",
            &sized(styles.body, 13.0, None),
            true,
        );
        let buttons = Style::row().size(Sizing::GROW, Sizing::FIT).gap(8.0);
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

/// The tab's content: both sections.
pub fn body(ui: &mut Ui, styles: &Styles, facts: &Facts, edits: &mut General) -> Out {
    let mut out = Out::default();
    let enabled = facts.editable;
    let section = Style::column().size(Sizing::GROW, Sizing::FIT).gap(12.0);
    ui.container(Id::new("preferences"), &section, |ui| {
        section_title(ui, styles, "preferences-title", "Preferences");
        boxed(ui, "preferences-box", |ui| {
            let sounds = Words {
                id: "sounds",
                title: "Notification sounds",
                description: "Play sounds for other sessions at the alert volume.",
                switch: "Notification sounds switch",
            };
            out.sounds = preference(ui, styles, &sounds, !edits.sounds_off, enabled);
            hairline(ui, "sounds-line");
            let dictation = Words {
                id: "dictation",
                title: "System-wide dictation",
                description: "Hold left Option-Space in any app to type into the focused field.",
                switch: "System-wide dictation switch",
            };
            out.dictation = preference(ui, styles, &dictation, edits.dictation_on, enabled);
            let words = Style::column()
                .size(Sizing::GROW, Sizing::FIT)
                .padding(Edges {
                    left: 20.0,
                    right: 20.0,
                    top: 0.0,
                    bottom: 20.0,
                })
                .gap(6.0);
            ui.container(Id::new("preferences-notes"), &words, |ui| {
                note(ui, styles, "dictation-note", DICTATION_NOTE);
                note(ui, styles, "not-built", NOT_BUILT);
            });
        });
    });
    ui.container(Id::new("connections"), &section, |ui| {
        section_title(ui, styles, "connections-title", "Connections");
        boxed(ui, "connections-box", |ui| {
            workers(ui, styles, edits, enabled, &mut out);
        });
    });
    out
}

/// The footer: the status, Reload and Save changes.
pub fn footer(ui: &mut Ui, styles: &Styles, facts: &Facts, out: &mut Out) {
    let line = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(0.0, 12.0))
        .gap(8.0)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("footer"), &line, |ui| {
        let words = Style::row().size(Sizing::GROW, Sizing::FIT);
        ui.container(Id::new("status"), &words, |ui| {
            ui.label(
                Id::new("l"),
                facts.status,
                &dim(sized(styles.body, 12.0, None)),
                true,
            );
        });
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
