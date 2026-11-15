//! The Archives page: a left pane with the search and the records, a
//! right pane with the selected record, and the delete dialog over both
//! (`144c5067:crates/ev-view/src/archives.rs`, `root/delete.rs`).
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

use super::controls::{Button, Kind, button};
use crate::archives::{Library, Stage, describe};
use crate::theme::{Styles, height, radius, role, size, space};

/// What the reader did in the page in one frame.
#[derive(Debug, Default)]
// independent facts of one frame, not a state machine
#[allow(clippy::struct_excessive_bools)]
pub struct Out {
    /// "Back to app".
    pub back: bool,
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

/// Declares the page for one frame.
#[allow(clippy::too_many_lines)]
pub fn declare(ui: &mut Ui, styles: &Styles, lib: &mut Library) -> Out {
    let mut out = Out::default();
    let t = ui.theme();
    let (surface, border, background) = (t.surface, t.border, t.background);
    lib.texts();
    let window = ui.input().size;
    let row = Style::column().grow().fill(background);
    ui.container(Id::new("archives"), &row, |ui| {
        bar(ui, styles, &mut out);
        let body = Style::row().grow();
        ui.container(Id::new("archives-body"), &body, |ui| {
            let width = (window.w * 0.30).clamp(220.0, 340.0);
            let left = Style::column()
                .size(Sizing::Fixed(width), Sizing::GROW)
                .fill(surface);
            ui.container(Id::new("archives-left"), &left, |ui| {
                list_pane(ui, styles, lib, &mut out);
            });
            let edge = Style::row()
                .size(Sizing::Fixed(1.0), Sizing::GROW)
                .fill(border);
            ui.container(Id::new("archives-edge"), &edge, |_| {});
            detail_pane(ui, styles, lib, &mut out);
        });
    });
    dialog(ui, styles, lib, &mut out);
    out
}

/// "Archives" and "Back to app", under the window's toolbar.
fn bar(ui: &mut Ui, styles: &Styles, out: &mut Out) {
    let border = ui.theme().border;
    let outer = Style::column().size(Sizing::GROW, Sizing::FIT);
    ui.container(Id::new("archives-bar"), &outer, |ui| {
        let line = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(height::STRIP))
            .padding(Edges::xy(space::S24, 0.0))
            .align(Align::Start, Align::Center);
        ui.container(Id::new("line"), &line, |ui| {
            ui.label(Id::new("title"), "Archives", &styles.control_muted, false);
            ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
            out.back = action(ui, styles, "archive-back", "Back to app", Kind::Ghost);
        });
        let hairline = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(1.0))
            .fill(border);
        ui.container(Id::new("rule"), &hairline, |_| {});
    });
}

// one declaration of the left pane: search, count, list, hint
#[allow(clippy::too_many_lines)]
fn list_pane(ui: &mut Ui, styles: &Styles, lib: &mut Library, out: &mut Out) {
    let head = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(space::S16, space::S12))
        .gap(space::S8);
    let t = ui.theme();
    let body = t.body;
    let mut field_style = TextFieldStyle::from_theme(t);
    field_style.single_line = true;
    field_style.max_lines = 1;
    field_style.radius = radius::CONTROL;
    field_style.placeholder = TextStyle {
        paint: Paint::indexed(role::TEXT_3),
        ..body
    };
    ui.container(Id::new("archives-head"), &head, |ui| {
        ui.label(Id::new("t"), "Archived sessions", &styles.bold, false);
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
                    _ => continue,
                }
                e.consume();
            }
        }
        let field = ui.text_field(
            Id::new("archive-search"),
            &mut lib.search,
            "Search records",
            &field_style,
        );
        out.changed = field.changed;
        selection_bar(ui, styles, lib, out);
    });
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
    if lib.snap.rows.is_empty() {
        let none = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(space::S16, space::S12));
        ui.container(Id::new("archives-none"), &none, |ui| {
            let words = if lib.snap.total == 0 {
                "No archived sessions yet"
            } else {
                "No matching sessions"
            };
            ui.label(Id::new("l"), words, &styles.control_muted, false);
        });
    }
    let foot = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(space::S16, space::S12));
    ui.container(Id::new("archives-hint"), &foot, |ui| {
        ui.label(
            Id::new("l"),
            "Up / Down to browse \u{b7} Enter to open",
            &styles.faint,
            false,
        );
    });
}

/// The record count, or the bulk actions once any record is checked.
fn selection_bar(ui: &mut Ui, styles: &Styles, lib: &Library, out: &mut Out) {
    let row = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::SMALL))
        .gap(space::S8)
        .align(Align::Start, Align::Center);
    let checked = lib.checked.count();
    ui.container(Id::new("archives-selection"), &row, |ui| {
        let ink = if checked > 0 {
            &styles.control
        } else {
            &styles.faint
        };
        ui.label(Id::new("count"), &lib.texts.count, ink, false);
        if lib.snap.rows.is_empty() {
            return;
        }
        out.select_all |= action(ui, styles, "archive-select-all", "Select all", Kind::Ghost);
        if checked > 0 {
            out.clear |= action(ui, styles, "archive-clear", "Clear", Kind::Ghost);
            let delete = Button::new(Kind::Danger, "Delete").enabled(lib.deletion.is_none());
            out.delete |= button(ui, styles, None, Id::new("archive-delete"), delete);
        }
    });
}

#[allow(clippy::too_many_lines)]
fn detail_pane(ui: &mut Ui, styles: &Styles, lib: &mut Library, out: &mut Out) {
    let t = ui.theme();
    let (raised, border) = (t.raised, t.border);
    let pane = Style::column().size(Sizing::GROW, Sizing::GROW);
    ui.container(Id::new("archives-right"), &pane, |ui| {
        if let Some(banner) = &lib.banner {
            let style = Style::column()
                .size(Sizing::GROW, Sizing::FIT)
                .padding(Edges::xy(space::S24, space::S8))
                .gap(space::S4)
                .fill(raised);
            ui.container(Id::new("archives-banner"), &style, |ui| {
                let ink = if banner.failed {
                    &styles.error
                } else {
                    &styles.bold
                };
                ui.label(Id::new("t"), &banner.title, ink, true);
                if !banner.detail.is_empty() {
                    ui.label(Id::new("d"), &banner.detail, &styles.small, true);
                }
                out.dismiss |= action(ui, styles, "archive-dismiss", "Dismiss", Kind::Ghost);
            });
        }
        let Some(record) = lib.selected_record().cloned() else {
            nothing(ui, styles, lib.snap.total == 0);
            return;
        };
        let body = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(space::S32, space::S24))
            .gap(space::S24)
            .align(Align::Start, Align::Start);
        // every control of the pane is scoped by the record: a press made
        // on one record cannot release on the next
        let scope = crate::sidebar::row_id(&record.summary.key);
        ui.scroll(Id::new("archive-detail").with(scope), &body, |ui| {
            let column = Style::column()
                .size(Sizing::grow_between(0.0, size::MEASURE + 64.0), Sizing::FIT)
                .gap(space::S24);
            ui.container(Id::new("archive-column"), &column, |ui| {
                let detail = &lib.texts.detail;
                let head = Style::column()
                    .size(Sizing::GROW, Sizing::FIT)
                    .gap(space::S8);
                ui.container(Id::new("head"), &head, |ui| {
                    ui.label(Id::new("state"), &detail.state, &styles.small, false);
                    ui.label(Id::new("title"), &detail.title, &styles.bold, true);
                    ui.label(Id::new("place"), &detail.place, &styles.small, false);
                    if !detail.labels.is_empty() {
                        let chips = Style::row()
                            .size(Sizing::GROW, Sizing::FIT)
                            .gap(space::S8)
                            .align(Align::Start, Align::Center);
                        ui.container(Id::new("labels"), &chips, |ui| {
                            for (at, label) in detail.labels.iter().enumerate() {
                                let chip = Style::row()
                                    .padding(Edges::xy(space::S8, space::S4))
                                    .radius(radius::CONTROL)
                                    .fill(raised);
                                ui.container(Id::new("label").with(at as u64), &chip, |ui| {
                                    ui.label(Id::new("l"), label, &styles.small, false);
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
                    out.full_record |=
                        record_action(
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
                summary_card(ui, styles, &record, out);
                let toggle = Style::row()
                    .padding(Edges::xy(0.0, space::S4))
                    .align(Align::Start, Align::Center);
                let marker = if lib.details_open { "\u{25be}" } else { "\u{25b8}" };
                let toggled = ui
                    .clickable(
                        Id::new("archive-record-details").with(scope),
                        Role::Button,
                        "Record details",
                        &toggle,
                        |ui, _| {
                            ui.label(Id::new("a"), marker, &styles.small, false);
                            ui.label(Id::new("b"), " Record details", &styles.control, false);
                        },
                    )
                    .clicked();
                out.details |= toggled;
                if lib.details_open {
                    let card = Style::column()
                        .size(Sizing::GROW, Sizing::FIT)
                        .padding(Edges::xy(space::S16, space::S12))
                        .gap(space::S12)
                        .border(1.0, border)
                        .radius(radius::BLOCK);
                    ui.container(Id::new("archive-details-body"), &card, |ui| {
                        if let Some(line) = record.line()
                            && !line.repo.is_empty()
                        {
                            ui.label(Id::new("repo"), &line.repo, &styles.small, true);
                        }
                        ui.label(Id::new("source"), &detail.source, &styles.small, true);
                        if record.line().is_some_and(|l| l.workspace_removed) {
                            ui.label(
                                Id::new("removed"),
                                "Workspace removed \u{b7} Full session record retained",
                                &styles.small,
                                true,
                            );
                        }
                        ui.label(
                            Id::new("kept"),
                            "The record is kept independently of its workspace. Permanently deleting its history also removes this library entry.",
                            &styles.small,
                            true,
                        );
                    });
                }
            });
        });
    });
}

/// The centered words when no record is selected.
fn nothing(ui: &mut Ui, styles: &Styles, empty: bool) {
    let column = Style::column()
        .size(Sizing::GROW, Sizing::GROW)
        .gap(space::S8)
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
        ui.label(Id::new("a"), head, &styles.bold, false);
        ui.label(Id::new("b"), hint, &styles.small, false);
    });
}

/// What stays visible about a record's cleanup and its machine.
fn notices(ui: &mut Ui, styles: &Styles, record: &ev_live::ArchiveRecord) {
    let border = ui.theme().border;
    let line = record.line();
    let pending = line.is_some_and(|l| l.cleanup_pending);
    let retained = line.is_some_and(|l| l.retained);
    let mut at = 0u64;
    let mut note = |ui: &mut Ui, text: &str| {
        at += 1;
        let style = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(space::S12, space::S8))
            .border(1.0, border)
            .radius(radius::BLOCK);
        ui.container(Id::new("notice").with(at), &style, |ui| {
            ui.label(Id::new("l"), text, &styles.small, true);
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

fn summary_card(ui: &mut Ui, styles: &Styles, record: &ev_live::ArchiveRecord, out: &mut Out) {
    let scope = crate::sidebar::row_id(&record.summary.key);
    let t = ui.theme();
    let (raised, border) = (t.raised, t.border);
    let approved = record.reviewed();
    let card = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(space::S24, space::S24))
        .gap(space::S12)
        .fill(raised)
        .border(1.0, border)
        .radius(radius::BLOCK);
    ui.container(Id::new("archive-summary-card"), &card, |ui| {
        ui.label(
            Id::new("head"),
            if approved {
                "Approved summary"
            } else {
                "No summary yet"
            },
            &styles.bold,
            false,
        );
        ui.label(
            Id::new("note"),
            if approved {
                "Approved by you. Background refreshes do not change this summary."
            } else {
                "This session\u{2019}s full conversation is preserved. Review it to keep a useful summary and labels for next time."
            },
            &styles.small,
            true,
        );
        let actions = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("summary-actions"), &actions, |ui| {
            if approved {
                out.context |=
                    record_action(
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
        if let Some(line) = record.line()
            && approved
        {
            ui.label(Id::new("summary"), &line.summary, &styles.body, true);
        }
    });
}

/// The delete dialog, over the page.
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
    let t = ui.theme();
    let (raised, border, surface) = (t.raised, t.border, t.surface);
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
            // a click outside the dialog leaves everything as it was
            let scrim = ui.clickable(
                Id::new("scrim"),
                Role::Button,
                "Close dialog",
                &covering,
                |ui, _| {
                    let panel = Style::column()
                        .size(Sizing::Fixed(440.0), Sizing::FIT)
                        .fill(raised)
                        .border(1.0, border)
                        .radius(radius::FLOAT);
                    ui.clickable(Id::new("panel"), Role::Group, "Delete", &panel, |ui, _| {
                        let body = Style::column()
                            .size(Sizing::GROW, Sizing::FIT)
                            .padding(Edges::xy(space::S24, space::S24))
                            .gap(space::S8);
                        ui.container(Id::new("body"), &body, |ui| {
                            ui.label(Id::new("title"), &title, &styles.bold, true);
                            if !name.is_empty() {
                                ui.label(Id::new("name"), name, &styles.control, true);
                            }
                            if let Some(plan) = plan {
                                ui.label(Id::new("what"), &describe(plan), &styles.small, true);
                            } else {
                                ui.label(
                                    Id::new("what"),
                                    "Checking what would be deleted...",
                                    &styles.small,
                                    true,
                                );
                            }
                            if drafts {
                                ui.label(
                                    Id::new("drafts"),
                                    "Unsaved changes and unsent messages in these sessions will also be discarded.",
                                    &styles.small,
                                    true,
                                );
                            }
                        });
                        // the footer is a tray inset from the panel's edge, so
                        // its radius follows the panel's: 12 minus the border
                        // and the 8 point inset leaves 3, drawn as the 4 of
                        // the scale
                        let tray = Style::column()
                            .size(Sizing::GROW, Sizing::FIT)
                            .padding(Edges::all(space::S8));
                        let foot = Style::row()
                            .size(Sizing::GROW, Sizing::FIT)
                            .padding(Edges::xy(space::S16, space::S8))
                            .gap(space::S8)
                            .radius(radius::SMALL)
                            .fill(surface)
                            .align(Align::End, Align::Center);
                        ui.container(Id::new("tray"), &tray, |ui| {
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
                                let confirm = Button::new(Kind::Danger, label).enabled(!running && plan.is_some());
                                out.confirm |= button(
                                    ui,
                                    styles,
                                    None,
                                    Id::new("archive-delete-confirm"),
                                    confirm,
                                );
                            });
                        });
                    });
                },
            );
            out.cancel |= scrim.clicked() && !running;
        },
    );
    out.cancel |= ui.dismissed(modal) && !running;
}
