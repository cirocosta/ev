//! The Shortcuts tab (`144c5067:crates/ev-view/src/shortcuts.rs:500-580`):
//! a hint, a search field and "Retry / Reload", the status, the recorder
//! while one is open, then the commands in two groups, Application and
//! Composer, each row with its key, whether it is Modified or Default,
//! and Record, Clear and Reset.

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_ui::{Align, Edges, Id, Sizing, Style, TextFieldState, Ui};

use super::{dim, note, section_title, sized};
use crate::chrome::controls::{Button, Kind, button};
use crate::settings::shortcuts::{Recording, Table};
use crate::theme::{Styles, slots};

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

/// A ghost button of a row (a list of thirty rows must not show ninety
/// filled ones); `name` is what a screen reader says. One that cannot be
/// used now is the disabled look.
fn small(ui: &mut Ui, styles: &Styles, id: Id, name: &str, label: &str, on: bool) -> bool {
    let spec = Button::new(Kind::Ghost, label).enabled(on);
    // a disabled one is not offered to a screen reader by name
    button(
        ui,
        styles,
        None,
        id,
        if on { spec.named(name) } else { spec },
    )
}

fn row(
    ui: &mut Ui,
    styles: &Styles,
    at: usize,
    data: &crate::settings::shortcuts::Row,
    on: bool,
    out: &mut Out,
) {
    let (border, background) = (ui.theme().border, ui.theme().background);
    let line = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(16.0, 10.0))
        .gap(8.0)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("row").with(at as u64), &line, |ui| {
        let name = Style::row().size(Sizing::GROW, Sizing::FIT);
        ui.container(Id::new("name"), &name, |ui| {
            ui.label(
                Id::new("l"),
                data.name,
                &sized(styles.body, 13.0, None),
                false,
            );
        });
        let chip = Style::row()
            .size(Sizing::FIT, Sizing::Fixed(26.0))
            .padding(Edges::xy(8.0, 0.0))
            .radius(6.0)
            .fill(background)
            .border(1.0, border)
            .align(Align::Center, Align::Center);
        ui.container(Id::new("key"), &chip, |ui| {
            ui.label(
                Id::new("l"),
                &data.key,
                &sized(styles.body, 12.0, None),
                false,
            );
        });
        let state = Style::row()
            .size(Sizing::Fixed(52.0), Sizing::FIT)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("state"), &state, |ui| {
            let word = if data.modified { "Modified" } else { "Default" };
            ui.label(
                Id::new("l"),
                word,
                &dim(sized(styles.body, 11.0, None)),
                false,
            );
        });
        let base = at as u64;
        if small(
            ui,
            styles,
            Id::new("record").with(base),
            &data.record,
            "Record",
            on,
        ) {
            out.record = Some(at);
        }
        if small(
            ui,
            styles,
            Id::new("clear").with(base),
            &data.clear,
            "Clear",
            on,
        ) {
            out.clear = Some(at);
        }
        if small(
            ui,
            styles,
            Id::new("reset").with(base),
            &data.reset,
            "Reset",
            on,
        ) {
            out.reset = Some(at);
        }
    });
}

fn group(
    ui: &mut Ui,
    styles: &Styles,
    facts: &Facts,
    composer: bool,
    on: bool,
    out: &mut Out,
) -> bool {
    let mut any = false;
    let (raised, border) = (ui.theme().raised, ui.theme().border);
    let first = facts
        .visible
        .iter()
        .any(|&at| facts.table.rows[at].composer == composer);
    if !first {
        return false;
    }
    let outer = Style::column().size(Sizing::GROW, Sizing::FIT).gap(12.0);
    let id = if composer { "composer" } else { "application" };
    ui.container(Id::new("group").with(u64::from(composer)), &outer, |ui| {
        section_title(
            ui,
            styles,
            id,
            if composer { "Composer" } else { "Application" },
        );
        let boxed = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .fill(raised)
            .radius(8.0)
            .border(1.0, border);
        ui.container(Id::new("box"), &boxed, |ui| {
            let mut shown = false;
            for &at in facts.visible {
                let data = &facts.table.rows[at];
                if data.composer != composer {
                    continue;
                }
                if shown {
                    let hairline = Style::row()
                        .size(Sizing::GROW, Sizing::Fixed(1.0))
                        .fill(border);
                    ui.container(Id::new("line").with(at as u64), &hairline, |_| {});
                }
                shown = true;
                any = true;
                row(ui, styles, at, data, on, out);
            }
        });
    });
    any
}

fn recorder(ui: &mut Ui, styles: &Styles, rec: &Recording, out: &mut Out) {
    let (raised, border) = (ui.theme().raised, ui.theme().border);
    let style = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(16.0, 12.0))
        .gap(8.0)
        .fill(raised)
        .radius(8.0)
        .border(1.0, border);
    ui.container(Id::new("recorder"), &style, |ui| {
        let line = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(12.0)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("line"), &line, |ui| {
            let label = if rec.shown.is_empty() {
                "Press one shortcut"
            } else {
                &rec.shown
            };
            ui.label(
                Id::new("candidate"),
                label,
                &sized(styles.body, 13.0, None),
                false,
            );
            let valid = rec.candidate.is_some() && rec.error.is_none();
            let save = Button::new(Kind::Primary, "Save").enabled(valid);
            if button(ui, styles, None, Id::new("save"), save) {
                out.save = true;
            }
            let cancel = Button::new(Kind::Secondary, "Cancel");
            if button(ui, styles, None, Id::new("cancel"), cancel) {
                out.cancel = true;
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
    let head = Style::column().size(Sizing::GROW, Sizing::FIT).gap(12.0);
    ui.container(Id::new("head"), &head, |ui| {
        note(
            ui,
            styles,
            "hint",
            "Record a single shortcut, then Save or Cancel. Escape can also be recorded.",
        );
        let bar = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(12.0)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("bar"), &bar, |ui| {
            let style = super::super::start::field_style(ui, styles);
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
            ui.label(Id::new("error"), error, &styles.error, true);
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
        ui.label(
            Id::new("no-results"),
            "No shortcuts match your search.",
            &TextStyle {
                paint: Paint::indexed(slots::FAINT),
                ..sized(styles.body, 13.0, None)
            },
            false,
        );
    }
    out
}
