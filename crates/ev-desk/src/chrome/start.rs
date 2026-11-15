//! The pages that start a session, besides Home (`empty::home`): the
//! directory page (machine, "Start without a project", a directory) and
//! the page of a session the server prepares.
//!
//! ```text
//!  New directory session
//!  Machine                      [local] [build]
//!  The session runs there, with that server's model and permission defaults.
//!  Without a project            [Start without a project]
//!  Or use an existing directory [ ~/work/repo ]  [Start in directory] [Clear]
//! ```

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, TextFieldState, TextFieldStyle, Ui};

use super::side::Choice;
use crate::theme::{Styles, scale, slots};

/// The words under the machine chips.
pub const MACHINE_NOTE: &str =
    "The session runs there, with that server's model and permission defaults.";
/// The words under "Without a project".
pub const GENERAL_NOTE: &str =
    "Each chat gets its own persistent folder on the selected machine. No setup needed.";
/// The words under the directory field.
pub const DIRECTORY_NOTE: &str = "An existing directory on the selected machine: an absolute path, or one under ~. No Git workspace or project setup; sessions share its files.";
/// What no machine at all answers.
pub const NO_SERVER: &str = "No ev server is reachable";

/// What the directory page shows.
pub struct DirectoryFacts<'a> {
    /// `(name, label)` of each machine, as the filter menu lists them.
    pub machines: &'a [Choice],
    /// The machine chosen, by name.
    pub chosen: Option<&'a str>,
    /// Why the last start did not begin.
    pub error: Option<&'a str>,
}

/// What the reader did on the directory page.
// independent things a frame's clicks can say, not a state machine
#[allow(clippy::struct_excessive_bools)]
#[derive(Default, Debug, PartialEq, Eq)]
pub struct DirectoryOut {
    /// A machine chip.
    pub machine: Option<String>,
    /// "Start without a project".
    pub general: bool,
    /// "Start in directory", or Enter in the field.
    pub directory: bool,
    /// "Clear".
    pub clear: bool,
    /// Escape in the field.
    pub escaped: bool,
    /// The field changed.
    pub changed: bool,
}

fn sized(base: TextStyle, size: f32, font: Option<ev_draw::text::FontId>) -> TextStyle {
    TextStyle {
        size,
        line_height: scale::line(size),
        font: font.unwrap_or(base.font),
        ..base
    }
}

fn dim(base: TextStyle) -> TextStyle {
    TextStyle {
        paint: Paint::indexed(ev_ui::slot::TEXT_DIM),
        ..base
    }
}

/// A button 30 points tall: the filled one in the ink, the other with a
/// hairline.
pub fn button(ui: &mut Ui, styles: &Styles, id: Id, label: &str, primary: bool) -> bool {
    let t = ui.theme();
    let border = t.border;
    let mut style = Style::row()
        .size(Sizing::FIT, Sizing::Fixed(30.0))
        .padding(Edges::xy(14.0, 0.0))
        .radius(8.0)
        .align(Align::Center, Align::Center);
    let medium = styles.crumb_title.font;
    let text = if primary {
        style = style.fill(Paint::indexed(ev_ui::slot::TEXT));
        TextStyle {
            paint: Paint::indexed(ev_ui::slot::BACKGROUND),
            ..sized(styles.body, 13.0, Some(medium))
        }
    } else {
        style = style.border(1.0, border);
        sized(styles.body, 13.0, None)
    };
    ui.clickable(id, Role::Button, label, &style, |ui, _| {
        ui.label(Id::new("l"), label, &text, false);
    })
    .clicked()
}

/// A machine chip: 26 points tall, the chosen one filled.
fn chip(ui: &mut Ui, styles: &Styles, at: u64, label: &str, on: bool) -> bool {
    let t = ui.theme();
    let border = t.border;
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
    ui.clickable(
        Id::new("machine").with(at),
        Role::Button,
        label,
        &style,
        |ui, _| ui.label(Id::new("l"), label, &text, false),
    )
    .clicked()
}

fn heading(ui: &mut Ui, styles: &Styles, id: &'static str, text: &str) {
    let font = styles.crumb_title.font;
    ui.label(
        Id::new(id),
        text,
        &sized(styles.body, 15.0, Some(font)),
        false,
    );
}

fn note(ui: &mut Ui, styles: &Styles, id: &'static str, text: &str) {
    ui.label(
        Id::new(id),
        text,
        &dim(sized(styles.body, 12.5, None)),
        true,
    );
}

/// The page column: the reading measure, 28 points under the bar.
fn page(ui: &mut Ui, title: &str, styles: &Styles, body: impl FnOnce(&mut Ui)) {
    let background = ui.theme().background;
    let outer = Style::column()
        .size(Sizing::GROW, Sizing::GROW)
        .fill(background)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("start-page"), &outer, |ui| {
        let column = Style::column()
            .size(
                Sizing::grow_between(0.0, scale::READING_MEASURE + 2.0 * scale::READING_INSET),
                Sizing::FIT,
            )
            .padding(Edges {
                left: scale::READING_INSET,
                right: scale::READING_INSET,
                top: 28.0,
                bottom: 28.0,
            })
            .gap(20.0);
        ui.container(Id::new("column"), &column, |ui| {
            let font = styles.crumb_title.font;
            ui.label(
                Id::new("title"),
                title,
                &sized(styles.body, 20.0, Some(font)),
                false,
            );
            body(ui);
        });
    });
}

pub fn field_style(ui: &Ui, styles: &Styles) -> TextFieldStyle {
    let t = ui.theme();
    let mut style = TextFieldStyle::from_theme(t).single_line();
    style.text = styles.body;
    style.radius = 6.0;
    style.padding = Edges::xy(10.0, 6.0);
    style.fill = Some(t.background);
    style.border = Some((1.0, Paint::indexed(slots::FAINT)));
    style.placeholder = TextStyle {
        paint: Paint::indexed(slots::FAINT),
        ..styles.body
    };
    style
}

/// The directory page.
pub fn directory(
    ui: &mut Ui,
    styles: &Styles,
    facts: &DirectoryFacts,
    path: &mut TextFieldState,
    focus: &mut bool,
) -> DirectoryOut {
    let mut out = DirectoryOut::default();
    page(ui, "New directory session", styles, |ui| {
        if facts.machines.is_empty() {
            let text = Style::column().size(Sizing::GROW, Sizing::FIT).gap(8.0);
            ui.container(Id::new("unavailable"), &text, |ui| {
                ui.label(Id::new("none"), NO_SERVER, &styles.error, false);
                note(
                    ui,
                    styles,
                    "none-help",
                    "Connect a machine over SSH, or run ev serve locally.",
                );
            });
            return;
        }
        let block = Style::column().size(Sizing::GROW, Sizing::FIT).gap(12.0);
        ui.container(Id::new("machine-block"), &block, |ui| {
            heading(ui, styles, "machine-h", "Machine");
            let chips = Style::row().size(Sizing::GROW, Sizing::FIT).gap(6.0);
            ui.container(Id::new("chips"), &chips, |ui| {
                for (at, (name, label)) in facts.machines.iter().enumerate() {
                    let on = facts.chosen == Some(name.as_str());
                    if chip(ui, styles, at as u64, label, on) {
                        out.machine = Some(name.clone());
                    }
                }
            });
            note(ui, styles, "machine-note", MACHINE_NOTE);
        });
        ui.container(Id::new("general-block"), &block, |ui| {
            heading(ui, styles, "general-h", "Without a project");
            note(ui, styles, "general-note", GENERAL_NOTE);
            let row = Style::row().size(Sizing::GROW, Sizing::FIT);
            ui.container(Id::new("general-row"), &row, |ui| {
                out.general = button(
                    ui,
                    styles,
                    Id::new("start-general"),
                    "Start without a project",
                    true,
                );
            });
        });
        ui.container(Id::new("directory-block"), &block, |ui| {
            heading(ui, styles, "directory-h", "Or use an existing directory");
            if std::mem::take(focus) {
                ui.focus(Id::new("path-field"));
            }
            let style = field_style(ui, styles);
            let field = ui.text_field(
                Id::new("path-field"),
                path,
                "~/work/repo or an absolute path",
                &style,
            );
            out.changed = field.changed;
            out.escaped = field.escaped;
            if field.submitted {
                out.directory = true;
            }
            note(ui, styles, "directory-note", DIRECTORY_NOTE);
            if let Some(error) = facts.error {
                ui.label(Id::new("directory-error"), error, &styles.error, true);
            }
            let actions = Style::row().size(Sizing::GROW, Sizing::FIT).gap(8.0);
            ui.container(Id::new("directory-actions"), &actions, |ui| {
                if button(
                    ui,
                    styles,
                    Id::new("start-directory"),
                    "Start in directory",
                    false,
                ) {
                    out.directory = true;
                }
                if button(ui, styles, Id::new("clear-directory"), "Clear", false) {
                    out.clear = true;
                }
            });
        });
    });
    out
}

/// What the page of a session being prepared shows.
pub struct PrepFacts<'a> {
    /// "New session in repo on local".
    pub title: &'a str,
    /// Why the server did not start it, when it did not.
    pub failed: Option<&'a str>,
    /// The first message, waiting for the session.
    pub queued: Option<&'a str>,
    /// The page takes a first message.
    pub takes_message: bool,
}

/// What the reader did on that page.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct PrepOut {
    /// Retry, under the same id.
    pub retry: bool,
    /// Cancel or Escape.
    pub cancel: bool,
    /// A first message was sent.
    pub submitted: bool,
}

/// The page of a session being prepared: what is happening, a box for
/// the first message, and Retry and Cancel when the server refused.
pub fn preparing(
    ui: &mut Ui,
    styles: &Styles,
    facts: &PrepFacts,
    message: &mut TextFieldState,
) -> PrepOut {
    let mut out = PrepOut::default();
    page(ui, facts.title, styles, |ui| {
        if let Some(why) = facts.failed {
            ui.label(Id::new("failed"), why, &styles.error, true);
            let actions = Style::row().size(Sizing::GROW, Sizing::FIT).gap(8.0);
            ui.container(Id::new("prep-actions"), &actions, |ui| {
                out.retry = button(ui, styles, Id::new("retry"), "Retry", true);
                out.cancel = button(ui, styles, Id::new("cancel"), "Cancel", false);
            });
        } else {
            note(ui, styles, "starting", "Starting the session\u{2026}");
        }
        if facts.takes_message {
            if let Some(text) = facts.queued {
                note(
                    ui,
                    styles,
                    "queued-h",
                    "Your first message goes out when the session is ready:",
                );
                ui.label(Id::new("queued"), text, &styles.body, true);
            } else {
                let style = field_style(ui, styles);
                let field = ui.text_field(
                    Id::new("first-field"),
                    message,
                    "Write the first message",
                    &style,
                );
                out.submitted = field.submitted;
                out.cancel |= field.escaped;
            }
        }
    });
    out
}
