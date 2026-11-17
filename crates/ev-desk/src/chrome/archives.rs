//! The Archives page: a list column with the page's title, the search
//! and the records, the selected record beside it, and the delete dialog
//! over both (`144c5067:crates/ev-view/src/archives.rs`,
//! `root/delete.rs`).
//!
//! The old page had a header row of its own under the toolbar and its
//! list on the panel tone behind a hairline. Here it is a page of the
//! shell ([`super::page_shell`]): the whole page on the background, the
//! list in the side column with the sidebar's edges (words 16 in, fills
//! 8 in) and rows, and in the reading column the page's title, "Back to
//! app", and the record as a title and prose on the page, not a card.
//!
//! The records are a surface the page only reserves a node for; its rows
//! are the data plane's. Everything else is declared each frame from
//! words the `Library` built once (`Library::texts`), so a steady frame
//! formats nothing.

use ev_draw::color::Paint;
use ev_draw::geom::Point;
use ev_draw::text::TextStyle;
use ev_host::{Event, Key, KeyState, Modifiers};
use ev_ui::{Align, Anchor, Edges, Id, Role, Sizing, Style, TextFieldStyle, Ui};

use super::controls::{self, Button, Kind, button};
use super::page_shell::{self, Shell};
use super::popup::Popup;
use crate::archives::{Banner, Library, Stage, describe};
use crate::theme::{Styles, Type, bleed, height, page, radius, role, side, space};

/// What the reader did in the page in one frame.
#[derive(Debug, Default)]
// independent facts of one frame, not a state machine
#[allow(clippy::struct_excessive_bools)]
pub struct Out {
    /// "Back to app".
    pub back: bool,
    /// Return from the narrow preview to its retained list.
    pub list_back: bool,
    /// Open the selected record's narrow preview.
    pub preview: bool,
    /// Escape pressed while the narrow search has focus.
    pub escape: bool,
    /// The search changed.
    pub changed: bool,
    /// A click on a row: the index and id the row had in the snapshot
    /// on screen, whether on the checkbox, the modifiers down.
    pub click: Option<(usize, u64, bool, Modifiers)>,
    /// Up (-1) and Down (+1) pressed on the list or the search.
    pub step: isize,
    /// Enter on the list or the search: open the full record.
    pub open: bool,
    /// Cmd-A on the list.
    pub select_all_key: bool,
    pub full_record: bool,
    pub timeline: bool,
    pub context: bool,
    pub review: bool,
    pub details: bool,
    /// "Select all", "Clear" and "Delete" of the selection bar.
    pub select_all: bool,
    pub clear: bool,
    pub delete: bool,
    /// The dialog's buttons.
    pub confirm: bool,
    pub cancel: bool,
    pub dismiss: bool,
    /// The record's column is scrolled: the strip shows its scroll edge.
    pub scrolled: bool,
}

/// A button of the page on the button component, of `kind`.
fn action(ui: &mut Ui, styles: &Styles, id: &str, label: &str, kind: Kind) -> bool {
    button(ui, styles, None, Id::new(id), Button::new(kind, label))
}

/// As [`action`], for a control of the selected record's pane: its id
/// carries the record, so a press made on one record cannot release on
/// the next one's button.
fn record_action(
    ui: &mut Ui,
    styles: &Styles,
    (scope, id): (u64, &str),
    label: &str,
    kind: Kind,
) -> bool {
    button(
        ui,
        styles,
        None,
        Id::new(id).with(scope),
        Button::new(kind, label),
    )
}

/// The text style of a type role in `slot`.
fn typed(styles: &Styles, kind: Type, slot: u8) -> TextStyle {
    page_shell::typed(styles, kind, slot)
}

/// Words on the list's text edge (`pad` a chrome bleed in from a fill's
/// box) or the record's (a reading bleed).
fn words(ui: &mut Ui, id: Id, text: &str, style: &TextStyle, (pad, wrap): (f32, bool)) {
    page_shell::words(ui, id, text, style, (pad, wrap));
}

/// Declares the page for one frame, `width` wide (the window's less the
/// sidebar's).
pub fn declare(ui: &mut Ui, styles: &Styles, lib: &mut Library, width: f32) -> Out {
    let mut out = Out::default();
    lib.texts();
    let window = ui.input().size;
    let side = (window.w * 0.30).clamp(220.0, 340.0);
    lib.narrow = !page_shell::roomy(width, side);
    let list_only = lib.narrow && !lib.preview;
    // every control of the record's column is scoped by the record, and
    // its scroll too: a press made on one record cannot release on the
    // next, and each record opens at its top
    let key = if list_only {
        0
    } else {
        lib.selected_record()
            .map_or(0, |r| crate::sidebar::row_id(&r.summary.key))
    };
    let shell = Shell {
        title: "Archives",
        description: None,
        bleed: bleed::READING,
        side: if lib.narrow { None } else { Some(side) },
        key,
        scroll_to: None,
        footed: false,
        width,
        action: None,
        notice: None,
    };
    let list = |ui: &mut Ui, (lib, out): &mut (&mut Library, &mut Out)| {
        // the list moves between layout parents when the window resizes
        ui.absolute_scope(Id::new("archives-list-pane"), |ui| {
            list_pane(ui, styles, lib, out);
        });
    };
    let mut cx = (&mut *lib, &mut out);
    let shown = if list_only {
        page_shell::viewport(ui, styles, &shell, &mut cx, |ui, cx| {
            if let Some(report) = &cx.0.banner {
                banner(ui, styles, report, true, cx.1);
            }
            ui.container(Id::new("list-pane"), &Style::column().grow(), |ui| {
                list(ui, cx);
            });
        })
    } else {
        page_shell::page(
            ui,
            styles,
            &shell,
            &mut cx,
            (
                list,
                |ui, (lib, out)| {
                    if lib.narrow {
                        out.list_back = action(
                            ui,
                            styles,
                            "archives-list-back",
                            "Back to records",
                            Kind::Ghost,
                        );
                    }
                    detail(ui, styles, lib, out);
                },
                |_, _| {},
            ),
        )
    };
    out.back = shown.back;
    out.scrolled = shown.scrolled;
    dialog(ui, styles, lib, &mut out);
    out
}

/// The list's field: [`height::CONTROL`] tall, its box on the list's
/// fill edge and its words on the text edge, the field's edges.
fn search_style(ui: &Ui, styles: &Styles) -> TextFieldStyle {
    let mut style = TextFieldStyle::from_theme(ui.theme()).single_line();
    style.max_lines = 1;
    style.text = typed(styles, Type::UI, role::TEXT);
    // the placeholder says what the field is for: the second ink
    style.placeholder = typed(styles, Type::UI, role::TEXT_2);
    style.radius = radius::CONTROL;
    style.fill = None;
    controls::field_edge(&mut style);
    // the toolkit puts the padding inside the resting edge
    let edge = style.border.map_or(0.0, |(width, _)| width);
    style.padding = Edges::xy(
        bleed::CHROME - edge,
        (height::CONTROL - Type::UI.line) / 2.0 - edge,
    );
    style
}

/// The head of the list column: the search and the selection bar, 8
/// apart, the column's fills [`side::FILL`] in and its words
/// [`side::TEXT`].
fn head(ui: &mut Ui, styles: &Styles, lib: &mut Library, out: &mut Out) {
    let head = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges {
            left: side::FILL,
            right: side::FILL,
            top: 0.0,
            bottom: space::S8,
        })
        .gap(space::S8);
    ui.container(Id::new("archives-head"), &head, |ui| {
        if std::mem::take(&mut lib.focus) {
            ui.focus(Id::new("archive-search"));
        }
        // Up, Down and Enter browse from the search: read before the field,
        // which keeps the keys it uses for the caret
        let search = ui.scoped(Id::new("archive-search"));
        for e in ui
            .events()
            .filter(|e| e.target == Some(search) && !e.consumed())
        {
            if let Event::Key(k) = &e.event
                && k.state == KeyState::Down
                && !k.modifiers.contains(Modifiers::META)
            {
                match k.key {
                    Key::Up => out.step -= 1,
                    Key::Down => out.step += 1,
                    Key::Enter => out.open = true,
                    // a return from the preview puts focus back here
                    Key::Escape if lib.narrow => out.escape = true,
                    _ => continue,
                }
                e.consume();
            }
        }
        let field = ui.text_field(
            Id::new("archive-search"),
            &mut lib.search,
            "Search records",
            &search_style(ui, styles),
        );
        out.changed = field.changed;
        selection_bar(ui, styles, lib, out);
    });
}

// one declaration of the left pane: head, list, hint
fn list_pane(ui: &mut Ui, styles: &Styles, lib: &mut Library, out: &mut Out) {
    head(ui, styles, lib, out);
    let list = ui.scoped(Id::new("archive-list"));
    let response = lib.view.declare(ui);
    lib.list_focus = response.response.focused();
    if response.response.clicked()
        && let Some(click) = &response.click
        // a snapshot that removed the row the reader saw: nothing to act on
        && click.hit.present
    {
        let on_box = click.hit.hit == Some(crate::archives::CHECK);
        out.click = Some((click.hit.index, click.hit.id, on_box, ui.input().modifiers));
    }
    for e in ui
        .events()
        .filter(|e| e.target == Some(list) && !e.consumed())
    {
        let Event::Key(k) = &e.event else {
            continue;
        };
        if k.state != KeyState::Down {
            continue;
        }
        match k.key {
            Key::Up => out.step -= 1,
            Key::Down => out.step += 1,
            Key::Enter => out.open = true,
            Key::Char { base: 'a', .. } if k.modifiers.contains(Modifiers::META) => {
                out.select_all_key = true;
            }
            _ => continue,
        }
        e.consume();
    }
    let edge = (side::TEXT, true);
    if lib.snap.rows.is_empty() {
        let none = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(0.0, space::S12));
        ui.container(Id::new("archives-none"), &none, |ui| {
            let text = if lib.snap.total == 0 {
                "No archived sessions yet"
            } else {
                "No matching sessions"
            };
            words(
                ui,
                Id::new("l"),
                text,
                &typed(styles, Type::UI, role::TEXT_2),
                edge,
            );
        });
    }
    // the keys are said nowhere else: the second ink
    let foot = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(side::FILL, space::S12))
        .gap(space::S4);
    ui.container(Id::new("archives-hint"), &foot, |ui| {
        if lib.narrow {
            let selected = lib.selected.as_ref().map(crate::sidebar::row_id);
            out.preview = button(
                ui,
                styles,
                None,
                Id::new("archives-preview").with(selected.unwrap_or(0)),
                Button::new(Kind::Ghost, "Preview record")
                    .chrome()
                    .enabled(selected.is_some()),
            );
        }
        words(
            ui,
            Id::new("l"),
            "Up / Down to browse \u{b7} Enter to open",
            &typed(styles, Type::CAPTION, role::TEXT_2),
            (bleed::CHROME, true),
        );
    });
}

/// The record count, or the bulk actions once any record is checked: the
/// count on the text edge, ghost buttons 8 after it, 4 apart.
fn selection_bar(ui: &mut Ui, styles: &Styles, lib: &Library, out: &mut Out) {
    let row = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
        .padding(Edges {
            left: side::TEXT - side::FILL,
            right: 0.0,
            top: 0.0,
            bottom: 0.0,
        })
        .gap(space::S4)
        .align(Align::Start, Align::Center);
    let checked = lib.checked.count();
    ui.container(Id::new("archives-selection"), &row, |ui| {
        let ink = if checked > 0 {
            role::TEXT
        } else {
            role::TEXT_2
        };
        let count = Style::row().size(Sizing::FIT, Sizing::FIT).padding(Edges {
            left: 0.0,
            right: space::S4,
            top: 0.0,
            bottom: 0.0,
        });
        ui.container(Id::new("count-row"), &count, |ui| {
            ui.label(
                Id::new("count"),
                &lib.texts.count,
                &typed(styles, Type::LABEL, ink),
                false,
            );
        });
        if lib.snap.rows.is_empty() {
            return;
        }
        let ghost = |label| Button::new(Kind::Ghost, label).chrome();
        out.select_all |= button(
            ui,
            styles,
            None,
            Id::new("archive-select-all"),
            ghost("Select all"),
        );
        if checked > 0 {
            out.clear |= button(ui, styles, None, Id::new("archive-clear"), ghost("Clear"));
            let delete = Button::new(Kind::Danger, "Delete")
                .chrome()
                .enabled(lib.deletion.is_none());
            out.delete |= button(ui, styles, None, Id::new("archive-delete"), delete);
        }
    });
}

/// The deletion outcome. Over a finite list, long reports scroll inside
/// the banner so the dismissal and the list can still be reached.
fn banner(ui: &mut Ui, styles: &Styles, report: &Banner, above_list: bool, out: &mut Out) {
    let style = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(bleed::READING, space::S12))
        .gap(space::S4)
        .fill(Paint::indexed(role::FILL_1))
        .radius(radius::BLOCK);
    ui.container(Id::new("archives-banner"), &style, |ui| {
        let ink = if report.failed {
            styles.error
        } else {
            typed(styles, Type::UI.weight(500), role::TEXT)
        };
        ui.label(Id::new("t"), &report.title, &ink, true);
        if !report.detail.is_empty() {
            let body = |ui: &mut Ui| {
                ui.label(
                    Id::new("d"),
                    &report.detail,
                    &typed(styles, Type::LABEL, role::TEXT_2),
                    true,
                );
            };
            if above_list {
                let scroll =
                    Style::column().size(Sizing::GROW, Sizing::fit(0.0, 3.0 * Type::LABEL.line));
                ui.scroll(Id::new("report"), &scroll, body);
            } else {
                body(ui);
            }
        }
        out.dismiss |= action(ui, styles, "archive-dismiss", "Dismiss", Kind::Ghost);
    });
}

/// The record in the reading column: the banner of how something ended,
/// then the record's state, title, place and tags, its actions, notices,
/// summary and details, 24 apart; or what the list holds when no record
/// is selected.
#[allow(clippy::too_many_lines)]
fn detail(ui: &mut Ui, styles: &Styles, lib: &mut Library, out: &mut Out) {
    let text = (bleed::READING, true);
    if let Some(report) = &lib.banner {
        banner(ui, styles, report, false, out);
    }
    let Some(record) = lib.selected_record().cloned() else {
        nothing(ui, styles, lib.snap.total == 0);
        return;
    };
    let scope = crate::sidebar::row_id(&record.summary.key);
    let column = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S24);
    ui.container(Id::new("archive-column").with(scope), &column, |ui| {
                let detail = &lib.texts.detail;
                let head = Style::column()
                    .size(Sizing::GROW, Sizing::FIT)
                    .gap(space::S4);
                ui.container(Id::new("head"), &head, |ui| {
                    let meta = typed(styles, Type::LABEL, role::TEXT_2);
                    words(ui, Id::new("state"), &detail.state, &meta, text);
                    words(
                        ui,
                        Id::new("title"),
                        &detail.title,
                        &typed(styles, Type::TITLE, role::TEXT),
                        text,
                    );
                    words(ui, Id::new("place"), &detail.place, &meta, text);
                    if !detail.labels.is_empty() {
                        // tags sit in the words' line, their box on the
                        // text edge like inline code: they are not a row
                        let chips = Style::row()
                            .size(Sizing::GROW, Sizing::FIT)
                            .padding(Edges::xy(bleed::READING, space::S4))
                            .gap(space::S4)
                            .align(Align::Start, Align::Center);
                        ui.container(Id::new("labels"), &chips, |ui| {
                            for (at, label) in detail.labels.iter().enumerate() {
                                let chip = Style::row()
                                    .size(Sizing::FIT, Sizing::Fixed(height::INLINE))
                                    .padding(Edges::xy(space::S8, 0.0))
                                    .radius(radius::SMALL)
                                    .fill(Paint::indexed(role::FILL_1))
                                    .align(Align::Center, Align::Center);
                                ui.container(Id::new("label").with(at as u64), &chip, |ui| {
                                    ui.label(Id::new("l"), label, &meta, false);
                                });
                            }
                        });
                    }
                });
                let actions = Style::row()
                    .size(Sizing::GROW, Sizing::FIT)
                    .gap(space::S8)
                    .align(Align::Start, Align::Center);
                ui.container(Id::new("record-actions"), &actions, |ui| {
                    out.full_record |= record_action(
                        ui,
                        styles,
                        (scope, "archive-full-record"),
                        "Full record",
                        Kind::Secondary,
                    );
                    out.timeline |= record_action(
                        ui,
                        styles,
                        (scope, "archive-timeline"),
                        "Execution timeline",
                        Kind::Secondary,
                    );
                });
                notices(ui, styles, &record);
                summary(ui, styles, &record, out);
                let marker = if lib.details_open {
                    "Record details \u{25be}"
                } else {
                    "Record details \u{25b8}"
                };
                let column = Style::column()
                    .size(Sizing::GROW, Sizing::FIT)
                    .gap(space::S8);
                ui.container(Id::new("record-details"), &column, |ui| {
                    let row = Style::row().size(Sizing::GROW, Sizing::FIT);
                    ui.container(Id::new("toggle-row"), &row, |ui| {
                        let toggle = Button::new(Kind::Ghost, marker).named("Record details");
                        out.details |= button(
                            ui,
                            styles,
                            None,
                            Id::new("archive-record-details").with(scope),
                            toggle,
                        );
                    });
                    if lib.details_open {
                        let body = Style::column()
                            .size(Sizing::GROW, Sizing::FIT)
                            .gap(space::S8);
                        ui.container(Id::new("archive-details-body"), &body, |ui| {
                            let meta = typed(styles, Type::LABEL, role::TEXT_2);
                            if let Some(line) = record.line()
                                && !line.repo.is_empty()
                            {
                                words(ui, Id::new("repo"), &line.repo, &meta, text);
                            }
                            words(ui, Id::new("source"), &detail.source, &meta, text);
                            if record.line().is_some_and(|l| l.workspace_removed) {
                                words(
                                    ui,
                                    Id::new("removed"),
                                    "Workspace removed \u{b7} Full session record retained",
                                    &meta,
                                    text,
                                );
                            }
                            words(
                                ui,
                                Id::new("kept"),
                                "The record is kept independently of its workspace. Permanently deleting its history also removes this library entry.",
                                &meta,
                                text,
                            );
                        });
                    }
                });
            });
}

/// The centered words when no record is selected.
fn nothing(ui: &mut Ui, styles: &Styles, empty: bool) {
    let column = Style::column()
        .size(Sizing::GROW, Sizing::GROW)
        .gap(space::S4)
        .align(Align::Center, Align::Center);
    ui.container(Id::new("archives-nothing"), &column, |ui| {
        let (head, hint) = if empty {
            (
                "A place for work worth revisiting",
                "Archived sessions appear here with their conversation and approved summary.",
            )
        } else {
            (
                "No matching sessions",
                "Try fewer search terms, a label, or a repository name.",
            )
        };
        ui.label(
            Id::new("a"),
            head,
            &typed(styles, Type::TITLE, role::TEXT),
            false,
        );
        ui.label(
            Id::new("b"),
            hint,
            &typed(styles, Type::UI, role::TEXT_2),
            false,
        );
    });
}

/// What stays visible about a record's cleanup and its machine: blocks on
/// `fill_1`, one bleed outside the words, with no edge.
fn notices(ui: &mut Ui, styles: &Styles, record: &ev_live::ArchiveRecord) {
    let line = record.line();
    let pending = line.is_some_and(|l| l.cleanup_pending);
    let retained = line.is_some_and(|l| l.retained);
    let mut at = 0u64;
    let mut note = |ui: &mut Ui, text: &str| {
        at += 1;
        let style = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(bleed::READING, space::S8))
            .fill(Paint::indexed(role::FILL_1))
            .radius(radius::BLOCK);
        ui.container(Id::new("notice").with(at), &style, |ui| {
            ui.label(
                Id::new("l"),
                text,
                &typed(styles, Type::UI, role::TEXT),
                true,
            );
        });
    };
    if pending {
        note(
            ui,
            "Workspace cleanup is incomplete. Finish cleanup before removing its workspace.",
        );
    }
    if retained {
        note(
            ui,
            "This older archive kept its workspace and cannot enter the reviewed archive flow. Its original record remains available.",
        );
    }
    if record.offline {
        note(
            ui,
            "This machine is offline. The listing may be out of date; opening the full record requires a connection.",
        );
    }
}

/// The summary: its title (the title role), what it is (label, the
/// second ink), its actions and the summary in prose, on the page.
fn summary(ui: &mut Ui, styles: &Styles, record: &ev_live::ArchiveRecord, out: &mut Out) {
    let scope = crate::sidebar::row_id(&record.summary.key);
    let approved = record.reviewed();
    let text = (bleed::READING, true);
    let column = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S12);
    ui.container(Id::new("archive-summary"), &column, |ui| {
        let head = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S4);
        ui.container(Id::new("summary-head"), &head, |ui| {
            words(
                ui,
                Id::new("head"),
                if approved {
                    "Approved summary"
                } else {
                    "No summary yet"
                },
                &typed(styles, Type::TITLE, role::TEXT),
                text,
            );
            words(
                ui,
                Id::new("note"),
                if approved {
                    "Approved by you. Background refreshes do not change this summary."
                } else {
                    "This session\u{2019}s full conversation is preserved. Review it to keep a useful summary and labels for next time."
                },
                &typed(styles, Type::LABEL, role::TEXT_2),
                text,
            );
        });
        if let Some(line) = record.line()
            && approved
        {
            words(
                ui,
                Id::new("summary"),
                &line.summary,
                &typed(styles, Type::PROSE, role::TEXT),
                text,
            );
        }
        let actions = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("summary-actions"), &actions, |ui| {
            if approved {
                out.context |= record_action(
                    ui,
                    styles,
                    (scope, "archive-context"),
                    "Start from context",
                    Kind::Primary,
                );
            }
            // "Finish archive cleanup" retries the cleanup of a session that
            // is closed: the row menu's rule, never for a live session
            let finish = approved
                && crate::chrome::rowmenu::archive_label(&record.summary)
                    == Some("Retry archive cleanup");
            if finish || (!approved && record.reviewable()) {
                let label = if approved {
                    "Finish archive cleanup"
                } else {
                    "Review this archive"
                };
                out.review |= record_action(
                    ui,
                    styles,
                    (scope, "archive-review"),
                    label,
                    Kind::Secondary,
                );
            }
        });
    });
}

/// The delete dialog, over the page: the popup look (`bg_raised`, the
/// `line` edge, the float shadow, [`radius::FLOAT`], 24 in), its title in the title role,
/// what it removes in the `ui` role's second ink, Cancel (secondary) and
/// the confirm (danger) right-aligned 8 apart, on the panel, with no band
/// of their own.
#[allow(clippy::too_many_lines)]
fn dialog(ui: &mut Ui, styles: &Styles, lib: &Library, out: &mut Out) {
    let Some(deletion) = &lib.deletion else {
        return;
    };
    // the dialog is up from the first moment: while the plan is worked
    // out nothing under it can be checked or unchecked
    let (plan, running) = match &deletion.stage {
        Stage::Planning => (None, false),
        Stage::Asking { plan, .. } => (Some(plan), false),
        Stage::Running(plan) => (Some(plan), true),
    };
    let name = deletion.name.as_str();
    let drafts = matches!(&deletion.stage, Stage::Asking { drafts: true, .. });
    let window = ui.input().size;
    let root = Style::column().size(Sizing::Fixed(window.w), Sizing::Fixed(window.h));
    let covering = root.align(Align::Center, Align::Center);
    let title = match plan {
        None => "Checking...".to_owned(),
        Some(plan) if plan.targets.len() == 1 => "Delete this archived session?".to_owned(),
        Some(plan) => format!("Delete {} sessions?", plan.targets.len()),
    };
    let modal = Id::new("archive-delete-dialog");
    ui.modal(
        modal,
        Anchor::Window {
            x: Align::Start,
            y: Align::Start,
            offset: Point::default(),
        },
        &root,
        |ui| {
            // a click outside the dialog leaves everything as it was. The
            // scrim draws no hover: its overlay covered the whole window,
            // the panel's fill too
            let scrim = ui.control(
                Id::new("scrim"),
                Role::Button,
                "Close dialog",
                &covering,
                |ui, _| {
                    // the popup look at the floating radius (the
                    // palette's), with a dialog's 24 of padding
                    let panel = Popup::PALETTE
                        .panel()
                        .size(Sizing::Fixed(page::DIALOG), Sizing::FIT)
                        .padding(Edges::all(space::S24))
                        .gap(space::S24);
                    // it takes the press so the scrim does not, and draws
                    // no hover: a panel is not a button
                    ui.control(Id::new("panel"), Role::Group, "Delete", &panel, |ui, _| {
                        let body = Style::column()
                            .size(Sizing::GROW, Sizing::FIT)
                            .gap(space::S8);
                        let quiet = typed(styles, Type::UI, role::TEXT_2);
                        ui.container(Id::new("body"), &body, |ui| {
                            ui.label(
                                Id::new("title"),
                                &title,
                                &typed(styles, Type::TITLE, role::TEXT),
                                true,
                            );
                            if !name.is_empty() {
                                ui.label(
                                    Id::new("name"),
                                    name,
                                    &typed(styles, Type::UI, role::TEXT),
                                    true,
                                );
                            }
                            if let Some(plan) = plan {
                                ui.label(Id::new("what"), &describe(plan), &quiet, true);
                            } else {
                                ui.label(
                                    Id::new("what"),
                                    "Checking what would be deleted...",
                                    &quiet,
                                    true,
                                );
                            }
                            if drafts {
                                ui.label(
                                    Id::new("drafts"),
                                    "Unsaved changes and unsent messages in these sessions will also be discarded.",
                                    &quiet,
                                    true,
                                );
                            }
                        });
                        let foot = Style::row()
                            .size(Sizing::GROW, Sizing::FIT)
                            .gap(space::S8)
                            .align(Align::End, Align::Center);
                        ui.container(Id::new("foot"), &foot, |ui| {
                            if !running {
                                out.cancel |= action(
                                    ui,
                                    styles,
                                    "archive-delete-cancel",
                                    "Cancel",
                                    Kind::Secondary,
                                );
                            }
                            let label = if !running {
                                "Delete permanently"
                            } else if deletion.progress.is_empty() {
                                "Deleting..."
                            } else {
                                deletion.progress.as_str()
                            };
                            let confirm = Button::new(Kind::Danger, label)
                                .enabled(!running && plan.is_some());
                            out.confirm |= button(
                                ui,
                                styles,
                                None,
                                Id::new("archive-delete-confirm"),
                                confirm,
                            );
                        });
                    });
                },
            );
            out.cancel |= scrim.clicked() && !running;
        },
    );
    out.cancel |= ui.dismissed(modal) && !running;
}
