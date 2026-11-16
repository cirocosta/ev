//! What Home draws of its mentions (`crate::mention`): the chips inside
//! the box, the line under it that says where the session will run, and
//! the picker that floats under the box while it holds an `@` query.
//!
//! ```text
//!  What would you like to do?
//!  ┌──────────────────────────────────────────────┐
//!  │ (Research ×) fix the flaky test @mach        │
//!  └──────────────────────────────────────────────┘
//!  ┌ alpha                              Machine ┐
//!  │ beta                               Machine │
//!  └────────────────────────────────────────────┘
//!  Runs on alpha · Research · Own folder
//! ```
//!
//! The keyboard stays in the box: Up and Down move the picker's row,
//! Return and Tab take it, Escape closes the picker and keeps the text
//! (`keys`). The row the keyboard is on is a fill, not a ring.

use std::sync::Arc;

use ev_draw::color::Paint;
use ev_draw::text::{ShapedGlyph, Shaper, StyleRun, TextStyle};
use ev_host::{Event, Key, KeyState};
use ev_ui::{Align, Anchor, Edges, Id, Role, Side, Sizing, Style, Ui};

use super::controls::{self, Button};
use crate::icons::{Icon, Mark};
use crate::mention::{Entry, Kind, LOADING, Mention, NO_MATCH};
use crate::theme::{Styles, Type, height, icon, radius, role, space};

/// The picker's width: room for a project's name and what the row is.
pub const PICKER_WIDTH: f32 = 360.0;

/// The words of the line under the box, made when what they say
/// changes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    /// "Runs on alpha", or that no server answers.
    pub machine: String,
    /// The project's name, or "No project".
    pub project: String,
    /// The directory, or "Own folder" for a General session.
    pub place: String,
    /// The machine can be changed: there is more than one.
    pub machines: bool,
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
            + 2.0 * width("\u{b7}");
    }
}

/// What the picker shows.
pub struct PickerView<'a> {
    pub entries: &'a [Entry],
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
pub fn keys(ui: &Ui, field: Id, picking: bool, at_start: bool, chips: bool) -> Keys {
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
            Key::Up if picking => keys.moved -= 1,
            Key::Down if picking => keys.moved += 1,
            Key::Enter | Key::Tab if picking => keys.take = true,
            Key::Escape if picking => keys.dismiss = true,
            Key::Backspace if at_start && chips => keys.pop = true,
            _ => continue,
        }
        e.consume();
    }
    keys
}

/// The chips of the taken mentions, inside the box before the text;
/// returns the one whose remove control was clicked.
pub fn chips(
    ui: &mut Ui,
    styles: &Styles,
    mentions: &[Mention],
    marks: &mut Vec<Mark>,
) -> Option<usize> {
    let mut removed = None;
    let label = TextStyle {
        paint: Paint::indexed(role::TEXT),
        ..styles.small
    };
    for (at, mention) in mentions.iter().enumerate() {
        // a pill: half its height for corners, the label 8 in from its
        // left, the remove control flush on its right
        let chip = Style::row()
            .size(
                Sizing::fit(0.0, PICKER_WIDTH / 2.0),
                Sizing::Fixed(height::INLINE),
            )
            .padding(Edges {
                left: space::S8,
                right: 0.0,
                top: 0.0,
                bottom: 0.0,
            })
            .radius(height::INLINE / 2.0)
            .fill(Paint::indexed(role::FILL_2))
            .align(Align::Start, Align::Center);
        ui.container(Id::new("chip").with(at as u64), &chip, |ui| {
            ui.label_truncated(Id::new("l"), mention.label(), &label);
            let x = Style::row()
                .size(Sizing::Fixed(height::INLINE), Sizing::Fixed(height::INLINE))
                .radius(height::INLINE / 2.0)
                .align(Align::Center, Align::Center);
            let r = ui.clickable(
                Id::new("remove"),
                Role::Button,
                "Remove context",
                &x,
                |ui, _| {
                    marks.push(Mark {
                        id: ui.scoped(Id::new("i")),
                        icon: Icon::X,
                        size: icon::SMALL,
                        slot: role::TEXT_2,
                    });
                    let glyph =
                        Style::row().size(Sizing::Fixed(icon::SMALL), Sizing::Fixed(icon::SMALL));
                    ui.container(Id::new("i"), &glyph, |_| {});
                },
            );
            if r.clicked() {
                removed = Some(at);
            }
        });
        ui.spacer(Sizing::Fixed(space::S4), Sizing::Fixed(1.0));
    }
    removed
}

/// The line under the box: where the session runs, its project and its
/// directory, each a quiet control that opens the picker for its kind
/// (none while `live` is off). Its text lands on the box's text edge:
/// on a row of its own (`own_row`) it starts `S4` in and each control
/// pads its label by `S8`; in a row that already starts `S4` in, it fits
/// its words.
pub fn line(ui: &mut Ui, styles: &Styles, words: &Line, own_row: bool, live: bool) -> Option<Kind> {
    let mut asked = None;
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
                Kind::Directory,
                "Change directory",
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
        }
    });
    asked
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

/// The picker, floating under the node `under` (declared in this scope),
/// its left edge on that node's.
pub fn picker(ui: &mut Ui, styles: &Styles, under: Id, view: &PickerView) -> PickerOut {
    let mut out = PickerOut::default();
    let float = Id::new("mention-picker");
    // a press in the box moves the caret, and the query decides
    if ui.pressed_outside(float) && ui.pressed_outside(under) {
        out.dismissed = true;
        return out;
    }
    let t = ui.theme();
    let (raised, line) = (t.raised, t.border);
    // never wider than the box it hangs from: in a narrow window a wider
    // one is pushed off the box's edge
    let width = ui
        .rect(under)
        .map_or(PICKER_WIDTH, |r| r.w.min(PICKER_WIDTH));
    let panel = Style::column()
        .size(Sizing::Fixed(width), Sizing::FIT)
        .fill(raised)
        .border(1.0, line)
        .radius(radius::FLOAT)
        // 4 inside a 12 surface, rows of 8: concentric corners, and the
        // rows' text (4 + 8 in) on the box's text edge (its padding, 12)
        .padding(Edges::all(space::S4));
    let at = Anchor::Node {
        id: under,
        side: Side::Below,
        align: Align::Start,
        offset: ev_draw::geom::Point::new(0.0, space::S4),
    };
    let placed = ui.rect(float).is_some();
    let name = TextStyle {
        font: styles.fonts.regular,
        size: Type::UI.size,
        line_height: Type::UI.line,
        paint: Paint::indexed(role::TEXT),
        ..styles.body
    };
    let refused = TextStyle {
        paint: Paint::indexed(role::TEXT_3),
        ..name
    };
    ui.floating(float, at, &panel, |ui| {
        for (n, entry) in view.entries.iter().enumerate() {
            let mut style = Style::row()
                .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
                .padding(Edges::xy(space::S8, 0.0))
                .gap(space::S8)
                .radius(radius::BLOCK)
                .align(Align::Start, Align::Center);
            if n == view.at {
                // the keyboard's row: the fill the other menus show it with
                style = style.fill(ui.theme().row_focus);
            }
            let text = if entry.refused.is_some() {
                &refused
            } else {
                &name
            };
            let r = ui.clickable(
                Id::new("row").with(n as u64),
                Role::MenuItem,
                &entry.label,
                &style,
                |ui, _| {
                    let words = Style::row()
                        .size(Sizing::GROW, Sizing::FIT)
                        .align(Align::Start, Align::Center);
                    ui.container(Id::new("words"), &words, |ui| {
                        ui.label_truncated(Id::new("l"), &entry.label, text);
                    });
                    ui.label(Id::new("d"), entry.detail, &styles.small, false);
                },
            );
            if r.clicked() {
                out.clicked = Some(n);
            }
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
                .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
                .padding(Edges::xy(space::S8, 0.0))
                .align(Align::Start, Align::Center);
            ui.container(Id::new("note"), &style, |ui| {
                ui.label_truncated(Id::new("l"), note, &styles.small);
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

/// One `text_3` line per machine whose catalog could not be listed, each
/// with a Retry link; the index of the Retry clicked.
fn failed_lines(ui: &mut Ui, styles: &Styles, failed: &[(Arc<str>, String)]) -> Option<usize> {
    let quiet = TextStyle {
        paint: Paint::indexed(role::TEXT_3),
        ..styles.small
    };
    let mut retry = None;
    for (n, (_, line)) in failed.iter().enumerate() {
        let style = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
            .padding(Edges::xy(space::S8, 0.0))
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
