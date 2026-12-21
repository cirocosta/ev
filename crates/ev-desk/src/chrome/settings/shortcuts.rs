//! The Shortcuts tab (`144c5067:crates/ev-view/src/shortcuts.rs:500-580`):
//! a hint, a search field and "Retry / Reload", the status, the recorder
//! while one is open, then the commands in two groups, Application and
//! Composer, each row with its key, whether it is Modified, and Record,
//! Clear and Reset.
//!
//! The groups are a calm two-column list: a command's name on the text
//! edge and its key in a keycap on the right. A row's three buttons are
//! laid out and reachable always, but drawn only while the row is under
//! the pointer or holds the keyboard: ninety ghost buttons at once read as
//! noise. The old page said "Default" on every unchanged row; this one
//! says only "Modified".

use ev_draw::color::Paint;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, TextFieldState, Ui};

use super::{field_style, note, section_title, typed, words};
use crate::chrome::controls::{Button, Kind, button};
use crate::settings::shortcuts::{Recording, Table};
use crate::theme::{Styles, Type, bleed, height, radius, role, space};

/// What the tab shows.
pub struct Facts<'a> {
    /// The rows.
    pub table: &'a Table,
    /// The rows the search matches.
    pub visible: &'a [usize],
    /// The key being recorded.
    pub recording: Option<&'a Recording>,
    /// What the last read or write said when it failed.
    pub error: Option<&'a str>,
    /// A read or write is out.
    pub busy: bool,
    /// The rows can be edited.
    pub editable: bool,
}

/// What the reader did in the tab.
// independent things a frame's clicks can say, not a state machine
#[allow(clippy::struct_excessive_bools)]
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Out {
    /// Record, by row.
    pub record: Option<usize>,
    /// Clear, by row.
    pub clear: Option<usize>,
    /// Reset, by row.
    pub reset: Option<usize>,
    /// Save of the recorded key.
    pub save: bool,
    /// Cancel of the recording.
    pub cancel: bool,
    /// "Retry / Reload".
    pub reload: bool,
    /// "Reset all".
    pub reset_all: bool,
    /// Escape in the search field.
    pub escaped: bool,
    /// The search changed: the rows it matches are worked out again.
    pub searched: bool,
}

/// A ghost button of a row, drawn only while the row is `shown`; `name`
/// is what a screen reader says. One that cannot be used now is the
/// disabled look and is not offered by name.
#[allow(clippy::too_many_arguments)]
fn small(
    ui: &mut Ui,
    styles: &Styles,
    id: Id,
    name: &str,
    label: &str,
    on: bool,
    shown: bool,
) -> bool {
    let spec = Button::new(Kind::Ghost, label)
        .enabled(on)
        .concealed(!shown);
    button(
        ui,
        styles,
        None,
        id,
        if on { spec.named(name) } else { spec },
    )
}

/// A key in a keycap: the `mono` role on `fill_1`, [`height::INLINE`]
/// tall, but the `label` role for macOS's symbols, which the fallback
/// draws small in a monospace cell. A command with no key says so in the
/// second ink, with no cap.
fn keycap(ui: &mut Ui, styles: &Styles, key: &str) {
    if key == "Unbound" {
        ui.label(
            Id::new("key"),
            key,
            &typed(styles, Type::LABEL, role::TEXT_2),
            false,
        );
        return;
    }
    let face = if cfg!(target_os = "macos") {
        Type::LABEL
    } else {
        Type::MONO
    };
    let cap = Style::row()
        .size(Sizing::FIT, Sizing::Fixed(height::INLINE))
        .padding(Edges::xy(space::S4, 0.0))
        .radius(radius::SMALL)
        .fill(Paint::indexed(role::FILL_1))
        .align(Align::Center, Align::Center);
    ui.container(Id::new("key"), &cap, |ui| {
        ui.label(Id::new("l"), key, &typed(styles, face, role::TEXT), false);
    });
}

/// A command: a list row of [`height::LIST`], its name (and "Modified")
/// on the text edge, its key in a keycap ending on the right text edge,
/// and Record, Clear and Reset before the key while the row is under the
/// pointer or holds the keyboard. The toolkit draws the row's hover and
/// keyboard fills.
fn row(
    ui: &mut Ui,
    styles: &Styles,
    at: usize,
    data: &crate::settings::shortcuts::Row,
    on: bool,
    out: &mut Out,
) {
    let id = Id::new("row").with(at as u64);
    let base = at as u64;
    let buttons = [
        Id::new("record").with(base),
        Id::new("clear").with(base),
        Id::new("reset").with(base),
    ];
    // the row or one of its buttons under the pointer or holding the keys:
    // the buttons are declared in the row's "actions" container, in its
    // scope
    let full = ui.scoped(id);
    let actions = Id::within(full, Id::new("actions"));
    let mine = |node: Option<Id>| {
        node.is_some_and(|n| n == full || buttons.iter().any(|&b| Id::within(actions, b) == n))
    };
    let shown = mine(ui.hovered()) || mine(ui.focused());
    let line = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::LIST))
        .padding(Edges::xy(bleed::READING, 0.0))
        .gap(space::S8)
        .radius(radius::CONTROL)
        .align(Align::Start, Align::Center);
    ui.clickable(id, Role::ListItem, data.name, &line, |ui, _| {
        let name = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("name"), &name, |ui| {
            ui.label(
                Id::new("l"),
                data.name,
                &typed(styles, Type::UI, role::TEXT),
                false,
            );
            if data.modified {
                ui.label(
                    Id::new("state"),
                    "Modified",
                    &typed(styles, Type::LABEL, role::TEXT_2),
                    false,
                );
            }
        });
        let actions = Style::row()
            .size(Sizing::FIT, Sizing::FIT)
            .gap(space::S4)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("actions"), &actions, |ui| {
            let [record, clear, reset] = buttons;
            if small(ui, styles, record, &data.record, "Record", on, shown) {
                out.record = Some(at);
            }
            if small(ui, styles, clear, &data.clear, "Clear", on, shown) {
                out.clear = Some(at);
            }
            if small(ui, styles, reset, &data.reset, "Reset", on, shown) {
                out.reset = Some(at);
            }
        });
        keycap(ui, styles, &data.key);
    });
}

/// A group of commands: its title and its rows, with no box.
fn group(
    ui: &mut Ui,
    styles: &Styles,
    facts: &Facts,
    composer: bool,
    on: bool,
    out: &mut Out,
) -> bool {
    let first = facts
        .visible
        .iter()
        .any(|&at| facts.table.rows[at].composer == composer);
    if !first {
        return false;
    }
    let outer = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S12);
    let id = if composer { "composer" } else { "application" };
    ui.container(Id::new("group").with(u64::from(composer)), &outer, |ui| {
        section_title(
            ui,
            styles,
            id,
            if composer { "Composer" } else { "Application" },
        );
        let rows = Style::column().size(Sizing::GROW, Sizing::FIT);
        ui.container(Id::new("rows"), &rows, |ui| {
            for &at in facts.visible {
                let data = &facts.table.rows[at];
                if data.composer == composer {
                    row(ui, styles, at, data, on, out);
                }
            }
        });
    });
    true
}

/// The key being recorded: a block on `fill_1` one bleed outside the
/// text edge, the key pressed (or what to do), Save (ink) and Cancel.
fn recorder(ui: &mut Ui, styles: &Styles, rec: &Recording, out: &mut Out) {
    let style = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(bleed::READING, space::S12))
        .gap(space::S8)
        .fill(Paint::indexed(role::FILL_1))
        .radius(radius::BLOCK);
    ui.container(Id::new("recorder"), &style, |ui| {
        let line = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("line"), &line, |ui| {
            let label = if rec.shown.is_empty() {
                "Press one shortcut"
            } else {
                &rec.shown
            };
            let words_style = Style::row().size(Sizing::GROW, Sizing::FIT);
            ui.container(Id::new("candidate-row"), &words_style, |ui| {
                ui.label(
                    Id::new("candidate"),
                    label,
                    &typed(styles, Type::UI, role::TEXT),
                    false,
                );
            });
            let cancel = Button::new(Kind::Secondary, "Cancel");
            if button(ui, styles, None, Id::new("cancel"), cancel) {
                out.cancel = true;
            }
            let valid = rec.candidate.is_some() && rec.error.is_none();
            let save = Button::new(Kind::Primary, "Save").enabled(valid);
            if button(ui, styles, None, Id::new("save"), save) {
                out.save = true;
            }
        });
        if let Some(error) = &rec.error {
            ui.label(Id::new("error"), error, &styles.error, true);
        }
    });
}

/// The tab.
pub fn body(ui: &mut Ui, styles: &Styles, facts: &Facts, search: &mut TextFieldState) -> Out {
    let mut out = Out::default();
    let head = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S8);
    ui.container(Id::new("head"), &head, |ui| {
        note(
            ui,
            styles,
            "hint",
            "Record a single shortcut, then Save or Cancel. Escape can also be recorded.",
        );
        let bar = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("bar"), &bar, |ui| {
            let style = field_style(ui, styles);
            let field = ui.text_field(Id::new("search"), search, "Search shortcuts", &style);
            out.escaped = field.escaped;
            out.searched = field.changed;
            let reload = Button::new(Kind::Secondary, "Retry / Reload");
            if button(ui, styles, None, Id::new("reload"), reload) && !facts.busy {
                out.reload = true;
            }
            let reset_all = Button::new(Kind::Secondary, "Reset all");
            if button(ui, styles, None, Id::new("reset-all"), reset_all)
                && facts.editable
                && facts.recording.is_none()
            {
                out.reset_all = true;
            }
        });
        if facts.busy {
            note(ui, styles, "busy", "Loading or saving shortcuts...");
        } else if let Some(error) = facts.error {
            words(ui, Id::new("error"), error, &styles.error, true);
        }
        if let Some(rec) = facts.recording {
            recorder(ui, styles, rec, &mut out);
        }
    });
    let on = facts.editable && facts.recording.is_none();
    let mut matched = false;
    for composer in [false, true] {
        matched |= group(ui, styles, facts, composer, on, &mut out);
    }
    if !matched {
        words(
            ui,
            Id::new("no-results"),
            "No shortcuts match your search.",
            &typed(styles, Type::UI, role::TEXT_2),
            false,
        );
    }
    out
}
