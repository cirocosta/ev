//! Home’s context line above the message box and
//! the picker that floats above the box while it holds an `@` query.
//!
use std::sync::Arc;

use ev_draw::color::Paint;
use ev_draw::text::{ShapedGlyph, Shaper, StyleRun, TextStyle};
use ev_host::{Event, Key, KeyState};
use ev_ui::{Align, Anchor, Edges, Id, Role, Side, Sizing, Style, Ui};

use super::controls::{self, Button};
use crate::chrome::popup::Popup;
use crate::directory_picker;
use crate::icons::{self, Icon, Mark};
use crate::mention::{Entry, Kind, LOADING, NO_MATCH};
use crate::theme::{Styles, height, icon, radius, role, space};

/// The picker's width: room for a project's name and what the row is.
pub const PICKER_WIDTH: f32 = 360.0;

/// The words of the line above the box, made when what they say
/// changes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    /// "Runs on alpha", or that no server answers.
    pub machine: String,
    /// The project's name, or "No project".
    pub project: String,
    /// The selected repository or directory, or "+ directory".
    pub place: String,
    pub repository: bool,
    /// The machine can be changed: there is more than one.
    pub machines: bool,
    pub remove: [Option<usize>; 3],
    /// How wide the line is with nothing cut, for the control row to
    /// tell whether it fits beside the pickers.
    pub width: f32,
}

impl Line {
    /// Measures the line's words as [`line`] sets them: each part in the
    /// `label` role with `S8` on both sides, a dot between parts.
    pub fn measure(&mut self, shaper: &dyn Shaper, styles: &Styles) {
        let width = |text: &str| {
            let mut glyphs: Vec<ShapedGlyph> = Vec::new();
            let runs = [StyleRun {
                len: u32::try_from(text.len()).unwrap_or(u32::MAX),
                style: styles.small,
            }];
            shaper.shape(text, &runs, &mut glyphs);
            glyphs.iter().map(|g| g.advance).sum::<f32>().ceil()
        };
        let parts = [&self.machine, &self.project, &self.place];
        self.width = parts
            .iter()
            .map(|p| width(p) + 2.0 * space::S8)
            .sum::<f32>()
            + 2.0 * width("\u{b7}")
            + self
                .remove
                .iter()
                .flatten()
                .map(|_| height::INLINE)
                .sum::<f32>();
    }
}

/// What the picker shows.
#[derive(Clone, Copy)]
pub struct PickerView<'a> {
    pub entries: &'a [Entry],
    pub(crate) directory: Option<directory_picker::View<'a>>,
    pub(crate) target: u64,
    pub(crate) route: u64,
    /// The row the keyboard is on.
    pub at: usize,
    /// A machine's projects are being asked for.
    pub loading: bool,
    /// The machines whose catalog could not be listed, each with the
    /// line that says so.
    pub failed: &'a [(Arc<str>, String)],
    /// Some machine's projects are listed.
    pub listed: bool,
}

/// What the keys asked of the picker and the chips in a frame.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Keys {
    /// Up and Down, summed.
    pub moved: isize,
    /// Return or Tab.
    pub take: bool,
    /// Escape.
    pub dismiss: bool,
    /// Backspace at the start of the box.
    pub pop: bool,
}

/// Takes the keys of the box `field` (its full id) that belong to the
/// picker (while `picking`) or to the chips (Backspace at the start, with
/// `chips` taken), before the box sees them: a taken key neither sends
/// nor moves focus. Escape is seen by the box all the same.
pub fn keys(
    ui: &Ui,
    field: Id,
    view: Option<&PickerView<'_>>,
    at_start: bool,
    chips: bool,
) -> Keys {
    let picking = view.is_some();
    let directory = view.and_then(|view| view.directory);
    let mut keys = Keys::default();
    for e in ui.events() {
        if e.consumed() || e.target != Some(field) {
            continue;
        }
        let Event::Key(key) = &e.event else {
            continue;
        };
        if key.state != KeyState::Down {
            continue;
        }
        let m = key.modifiers;
        if m.ctrl() || m.alt() || m.meta() || m.shift() {
            continue;
        }
        match key.key {
            // the folder picker reads its keys in order with the text
            Key::Up | Key::Down | Key::Escape if directory.is_some() => continue,
            Key::Up if picking => keys.moved -= 1,
            Key::Down if picking => keys.moved += 1,
            Key::Enter | Key::Tab if picking && directory.is_none() => keys.take = true,
            Key::Escape if picking => keys.dismiss = true,
            Key::Backspace if at_start && chips => keys.pop = true,
            _ => continue,
        }
        e.consume();
    }
    keys
}

/// The line above the box: where the session runs, its project and its
/// directory, each a quiet control that opens the picker for its kind
/// (none while `live` is off). Its text lands on the box's text edge:
/// on a row of its own (`own_row`) it starts `S4` in and each control
/// pads its label by `S8`; in a row that already starts `S4` in, it fits
/// its words.
pub fn line(
    ui: &mut Ui,
    styles: &Styles,
    words: &Line,
    own_row: bool,
    live: bool,
    marks: &mut Vec<Mark>,
) -> (Option<Kind>, Option<usize>) {
    let allow_remove = live;
    let mut asked = None;
    let mut removed = None;
    let row = if own_row {
        Style::row()
            .size(Sizing::GROW, Sizing::Fixed(height::SMALL))
            .padding(Edges {
                left: space::S4,
                right: 0.0,
                top: 0.0,
                bottom: 0.0,
            })
            .align(Align::Start, Align::Center)
    } else {
        Style::row()
            .size(Sizing::FIT, Sizing::Fixed(height::SMALL))
            .align(Align::Start, Align::Center)
    };
    let dot = TextStyle {
        paint: Paint::indexed(role::TEXT_3),
        ..styles.small
    };
    ui.container(Id::new("context"), &row, |ui| {
        let parts = [
            (
                Kind::Machine,
                "Change machine",
                words.machine.as_str(),
                live && words.machines,
            ),
            (
                Kind::Project,
                "Change project",
                words.project.as_str(),
                live,
            ),
            (
                if words.repository {
                    Kind::Repository
                } else {
                    Kind::Directory
                },
                if words.repository {
                    "Change repository"
                } else {
                    "Change directory"
                },
                words.place.as_str(),
                live,
            ),
        ];
        for (n, (kind, name, text, live)) in parts.into_iter().enumerate() {
            if n > 0 {
                ui.label(Id::new("dot").with(n as u64), "\u{b7}", &dot, false);
            }
            let id = Id::new("part").with(n as u64);
            if quiet(ui, styles, id, (name, text), live) {
                asked = Some(kind);
            }
            if let Some(at) = words.remove[n] {
                let remove = Id::new("remove").with(n as u64);
                let name = match kind {
                    Kind::Machine => "Remove machine",
                    Kind::Project => "Remove project",
                    Kind::Directory => "Remove directory",
                    Kind::Repository => "Remove repository",
                };
                let x = Style::row()
                    .size(Sizing::Fixed(height::INLINE), Sizing::Fixed(height::INLINE))
                    .radius(radius::CONTROL)
                    .align(Align::Center, Align::Center);
                if live || kind == Kind::Machine && !words.machines && allow_remove {
                    let shown = [ui.scoped(id), ui.scoped(remove)]
                        .into_iter()
                        .any(|id| ui.hovered() == Some(id) || ui.focused() == Some(id));
                    let response = ui.clickable(remove, Role::Button, name, &x, |ui, _| {
                        if shown {
                            icons::declare(
                                ui,
                                marks,
                                Id::new("i"),
                                Icon::X,
                                icon::SMALL,
                                role::TEXT_2,
                            );
                        }
                    });
                    if response.clicked() {
                        removed = Some(at);
                    }
                } else {
                    ui.spacer(Sizing::Fixed(height::INLINE), Sizing::Fixed(height::INLINE));
                }
            }
        }
    });
    (asked, removed)
}

/// A word of the line: the second text tone, a `fill_1` under the pointer.
/// `name` is what a screen reader says of the control.
fn quiet(ui: &mut Ui, styles: &Styles, id: Id, (name, text): (&str, &str), live: bool) -> bool {
    let node = ui.scoped(id);
    let mut style = Style::row()
        .size(Sizing::fit(0.0, PICKER_WIDTH), Sizing::Fixed(height::SMALL))
        .padding(Edges::xy(space::S8, 0.0))
        .radius(radius::CONTROL)
        .align(Align::Start, Align::Center);
    if live && ui.hovered() == Some(node) {
        style = style.fill(Paint::indexed(role::FILL_1));
    }
    let draw = |ui: &mut Ui| ui.label_truncated(Id::new("l"), text, &styles.small);
    if live {
        ui.control(id, Role::Button, name, &style, |ui, _| draw(ui))
            .clicked()
    } else {
        ui.group(id, Role::None, text, &style, draw);
        false
    }
}

/// What a frame of the picker says.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PickerOut {
    /// The row clicked.
    pub clicked: Option<usize>,
    /// A press outside it.
    pub dismissed: bool,
    /// The Retry of the failed catalog at this index.
    pub retry: Option<usize>,
}

/// The picker, floating above the message box `under` (declared in this scope),
/// its left edge on that node's.
#[allow(clippy::too_many_lines)] // one declaration, top to bottom
pub fn picker(ui: &mut Ui, styles: &Styles, under: Id, view: &PickerView) -> PickerOut {
    let mut out = PickerOut::default();
    let float = Id::new("mention-picker");
    // a press in the box moves the caret, and the query decides
    if ui.pressed_outside(float) && ui.pressed_outside(under) {
        out.dismissed = true;
        return out;
    }
    let popup = Popup::MENU;
    // never wider than the box it hangs from: in a narrow window a wider
    // one is pushed off the box's edge
    let width = ui
        .rect(under)
        .map_or(PICKER_WIDTH, |r| r.w.min(PICKER_WIDTH));
    let panel = popup.panel().size(Sizing::Fixed(width), Sizing::FIT);
    let at = Anchor::Node {
        id: under,
        side: Side::Above,
        align: Align::Start,
        offset: ev_draw::geom::Point::new(0.0, -space::S4),
    };
    let placed = ui.rect(float).is_some();
    // a refused row still takes a click (it says why), in the faint ink
    let refused = TextStyle {
        paint: Paint::indexed(role::TEXT_3),
        ..styles.ui
    };
    let kind = TextStyle {
        paint: Paint::indexed(role::TEXT_3),
        ..styles.label
    };
    ui.floating(float, at, &panel, |ui| {
        let rows = view
            .directory
            .map_or(view.entries.len(), directory_picker::View::len);
        if let Some(dir) = view.directory {
            let title = if dir.recent.is_empty() {
                dir.query.parent
            } else {
                "Recent directories"
            };
            caption(ui, Id::new("folder"), title, &kind);
        }
        for n in 0..rows {
            let (label, detail, dim) = if let Some(dir) = view.directory {
                let detail = if n < dir.recent.len() {
                    "Recent"
                } else if dir.name(n).is_some() {
                    "Folder"
                } else {
                    "Use this path"
                };
                if n == dir.recent.len() && n > 0 {
                    caption(ui, Id::new("start-folder"), dir.query.parent, &kind);
                }
                (dir.label(n), detail, false)
            } else {
                let entry = &view.entries[n];
                (entry.label.as_str(), entry.detail, entry.refused.is_some())
            };
            let style = popup.row(n == view.at);
            let text = if dim { &refused } else { &styles.ui };
            let id = if let Some(dir) = view.directory {
                let category = if n < dir.recent.len() {
                    "recent"
                } else if dir.name(n).is_some() {
                    "folder"
                } else {
                    "typed"
                };
                let group = Id::within(
                    Id::new(category).with(view.target).with(view.route),
                    Id::new(dir.query.parent),
                );
                Id::within(group, Id::new(label))
            } else {
                Id::new("row").with(n as u64)
            };
            let r = ui.clickable(id, Role::MenuItem, label, &style, |ui, _| {
                let words = Style::row()
                    .size(Sizing::GROW, Sizing::FIT)
                    .align(Align::Start, Align::Center);
                ui.container(Id::new("words"), &words, |ui| {
                    if let Some(dir) = view.directory.filter(|dir| dir.name(n).is_some()) {
                        let mut marks = std::array::from_fn(|_| 0..0);
                        let matched = directory_picker::marked(label, dir.query.prefix, &mut marks);
                        let lead = TextStyle {
                            paint: ui.theme().accent,
                            ..*text
                        };
                        ui.label_marked(Id::new("l"), label, text, matched, &lead);
                    } else {
                        ui.label_truncated(Id::new("l"), label, text);
                    }
                });
                ui.label(Id::new("d"), detail, &kind, false);
            });
            if r.clicked() {
                out.clicked = Some(n);
            }
        }
        if let Some(dir) = view.directory {
            if let Some(note) = dir.note {
                if dir.failed {
                    ui.container(
                        Id::new("folder-error"),
                        &Style::row().align(Align::Start, Align::Center),
                        |ui| {
                            caption(ui, Id::new("note"), note, &kind);
                            let link = Button {
                                flush: true,
                                ..Button::new(controls::Kind::Link, "Retry")
                            };
                            if controls::button(ui, styles, None, Id::new("retry"), link) {
                                out.retry = Some(0);
                            }
                        },
                    );
                } else {
                    caption(ui, Id::new("note"), note, &kind);
                }
            }
            if dir.completion().is_some() {
                caption(
                    ui,
                    Id::new("hint"),
                    "Tab complete   ·   → open   ·   Enter use",
                    &kind,
                );
            } else if dir.len() > 1 {
                caption(ui, Id::new("hint"), "→ open   ·   Enter use", &kind);
            }
            return;
        }
        // a failed catalog says so in the last rows, under any matches:
        // its projects may be missing from them. with nothing listed at
        // all, that is all there is to say. the keyboard's cursor stays
        // on the matches; Retry is a button of its own
        let failed = !view.loading;
        let note = if view.loading {
            Some(LOADING)
        } else if view.entries.is_empty() && (view.listed || view.failed.is_empty()) {
            Some(NO_MATCH)
        } else {
            None
        };
        if let Some(note) = note {
            let style = Style::row()
                .size(Sizing::GROW, Sizing::Fixed(popup.row))
                .padding(Edges::xy(popup.inset, 0.0))
                .align(Align::Start, Align::Center);
            ui.container(Id::new("note"), &style, |ui| {
                ui.label_truncated(Id::new("l"), note, &kind);
            });
        }
        if failed {
            out.retry = failed_lines(ui, styles, view.failed);
        }
    });
    if !placed {
        ui.request_frame();
    }
    out
}

fn caption(ui: &mut Ui, id: Id, text: &str, ink: &TextStyle) {
    let popup = Popup::MENU;
    let style = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(popup.row))
        .padding(Edges::xy(popup.inset, 0.0))
        .align(Align::Start, Align::Center);
    ui.container(id, &style, |ui| ui.label_truncated(Id::new("l"), text, ink));
}

/// One `text_3` line per machine whose catalog could not be listed, each
/// with a Retry link; the index of the Retry clicked.
fn failed_lines(ui: &mut Ui, styles: &Styles, failed: &[(Arc<str>, String)]) -> Option<usize> {
    let quiet = TextStyle {
        paint: Paint::indexed(role::TEXT_3),
        ..styles.small
    };
    let mut retry = None;
    for (n, (_, line)) in failed.iter().enumerate() {
        // a line of the popup, not a row the keyboard moves to
        let popup = Popup::MENU;
        let style = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(popup.row))
            .padding(Edges::xy(popup.inset, 0.0))
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("failed").with(n as u64), &style, |ui| {
            let words = Style::row()
                .size(Sizing::GROW, Sizing::FIT)
                .align(Align::Start, Align::Center);
            ui.container(Id::new("words"), &words, |ui| {
                ui.label_truncated(Id::new("l"), line, &quiet);
            });
            let link = Button {
                flush: true,
                ..Button::new(controls::Kind::Link, "Retry")
            };
            if controls::button(ui, styles, None, Id::new("retry"), link) {
                retry = Some(n);
            }
        });
    }
    retry
}
