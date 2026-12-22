//! Native controls and reading surfaces for repository review.

use ev_draw::color::Paint;
use ev_protocol::git_review::{Commit, File, FileStatus};
use ev_ui::{Align, Anchor, Context, Edges, Id, Role, Sizing, Style, TextFieldStyle, Ui};
use std::{ops::Range, time::Duration};

use super::body::PreparedCommit;
use super::{Mode, OpenCommit, Pick, Review, WorktreeSide, short_id};
use crate::{
    chrome::{
        controls::{Button, Kind, button, button_styled, field_edge, ghost_icon, segmented},
        page_shell::typed,
        popup::Popup,
    },
    feed::copy::{FeedClipboard, FeedCopy},
    icons::{Icon, Mark},
    theme::{Styles, Type, height, radius, role, space},
};

pub(super) const WIDE: f32 = 820.0;
pub(super) const INSPECTOR_WIDTH: f32 = 304.0;
const INSPECTOR_MIN: f32 = 260.0;
const HISTORY_LIST_MIN: f32 = 340.0;
const HISTORY_GRIP: f32 = 6.0;
pub(super) const SPLIT: f32 = 540.0;
const COMPACT_HEADING: f32 = 680.0;
const HISTORY_ROW: f32 = 44.0;

#[derive(Default)]
pub(super) struct ShaCopy {
    feedback: Option<(Id, ev_host::Time)>,
    label: String,
}

impl ShaCopy {
    fn expire(&mut self, ui: &mut Ui) {
        if let Some((_, until)) = self.feedback {
            if ui.now() < until {
                ui.request_frame_at(until);
            } else {
                self.feedback = None;
            }
        }
    }

    fn button(
        &mut self,
        ui: &mut Ui,
        styles: &Styles,
        clipboard: &mut FeedClipboard,
        action: &str,
        object: &str,
    ) {
        let id = Id::within(Id::new(action), Id::new(object));
        let full = ui.scoped(id);
        let short = short_id(object);
        self.label.clear();
        self.label.push_str(action);
        self.label.push(' ');
        self.label.push_str(short);
        let mono = typed(styles, Type::MONO, role::TEXT_2);
        let spec = Button {
            pad: space::S4,
            ..Button::new(Kind::Ghost, short)
                .named(&self.label)
                .on(self.feedback.is_some_and(|(active, _)| active == full))
        };
        if button_styled(ui, (mono, mono), None, id, spec, None)
            && let Some(order) = ui.last_click_order(full)
        {
            clipboard.offer(order, FeedCopy::Text(object.to_owned()));
            // acknowledge the activation; the host has no pasteboard receipt.
            self.feedback = Some((full, ui.now() + Duration::from_millis(600)));
            ui.request_frame();
        }
    }
}

pub(super) fn show(
    ui: &mut Ui,
    cx: &Context,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    review: &mut Review,
    width: f32,
    clipboard: &mut FeedClipboard,
) -> Option<super::OpenReview> {
    review.sha_copy.expire(ui);
    review.graph.marks.clear();
    review.graph.clip = None;
    review.inspecting = false;
    if let Some(pull) = review.pull.as_mut() {
        super::pull::show(ui, styles, marks, pull, &mut review.diff, width, clipboard);
        return None;
    }
    let keys = ui.scoped(super::pinned::KEYS);
    if let Some(reader) = &mut review.reader {
        reader.begin_frame();
    }
    if review.stacked() {
        with_reader(cx, keys, review, |reader, review| {
            reader.show(ui, styles, marks, review, width, clipboard);
        });
        return None;
    }
    let mut open = None;
    let page = Style::column().size(Sizing::GROW, Sizing::GROW);
    ui.container(Id::new("page"), &page, |ui| match review.mode {
        Mode::History => {
            if repository_intro(ui, keys, styles, marks, review, width) {
                open = history(
                    ui,
                    styles,
                    review,
                    width,
                    clipboard,
                    |ui, review, clipboard, width| {
                        with_reader(cx, keys, review, |reader, review| {
                            reader.show_inspector(ui, styles, review, clipboard, width)
                        })
                    },
                );
            }
        }
        Mode::Pulls => {
            if repository_intro(ui, keys, styles, marks, review, width)
                && review.picker.requested.is_none()
                && let Some((number, title)) = review.pulls.show(ui, styles, marks)
            {
                open = Some(super::OpenReview::Pull(super::OpenPull {
                    number,
                    scope: review.pulls.scope().cloned(),
                    title: Some(title),
                    repository: None,
                    monitor: false,
                }));
            }
        }
    });
    open
}

fn with_reader<T>(
    cx: &Context,
    keys: Id,
    review: &mut Review,
    show: impl FnOnce(&mut super::pinned::Reader, &mut Review) -> T,
) -> T {
    let generation = review.reader_generation;
    let mut reader = review
        .reader
        .take()
        .unwrap_or_else(|| Box::new(super::pinned::Reader::new(cx, keys)));
    let result = show(&mut reader, review);
    // a mode or ref action may retire the reader inside its introduction
    if generation == review.reader_generation {
        review.reader = Some(reader);
    }
    result
}

#[allow(clippy::too_many_arguments)] // the view identity is independent of layout
pub(super) fn repository_intro(
    ui: &mut Ui,
    keys: Id,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    review: &mut Review,
    width: f32,
) -> bool {
    let mut ready = false;
    ui.absolute_scope(Id::within(keys, Id::new("repository-controls")), |ui| {
        let generation = review.reader_generation;
        heading(ui, styles, marks, review, width);
        if generation != review.reader_generation {
            ui.request_frame();
            return;
        }
        if review.picker.open {
            super::repository_picker::show(ui, styles, review);
            rule(ui, "repository-picker-edge", false);
        }
        error(ui, styles, review);
        if review.repo.is_none() {
            if review.error.is_none() && !review.picker.open {
                state(ui, styles, "Opening Git repository…");
            }
            return;
        }
        ready = true;
    });
    ready
}

pub(super) fn error(ui: &mut Ui, styles: &Styles, review: &mut Review) {
    if let Some(error) = review.error.clone()
        && !(review.picker.open && review.repo.is_none())
    {
        ui.container(Id::new("failure"), &bar(), |ui| {
            text(ui, styles, "error", &error, Type::UI, role::DANGER, true);
            if button(
                ui,
                styles,
                None,
                Id::new("retry"),
                Button::new(Kind::Secondary, "Retry"),
            ) {
                review.error = None;
                review.picker.auto_prompt = !review.initialized;
                ui.request_frame();
            }
        });
    }
}

pub(super) fn bar() -> Style {
    Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .align(Align::Start, Align::Center)
        .padding(Edges::xy(space::S16, space::S8))
        .gap(space::S8)
}

pub(super) fn column() -> Style {
    Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(space::S16, space::S12))
        .gap(space::S8)
}

fn spacer(ui: &mut Ui) {
    ui.container(Id::new("spacer"), &Style::row().grow(), |_| {});
}

pub(super) fn rule(ui: &mut Ui, id: &str, vertical: bool) {
    let (w, h) = if vertical {
        (Sizing::Fixed(1.0), Sizing::GROW)
    } else {
        (Sizing::GROW, Sizing::Fixed(1.0))
    };
    ui.container(
        Id::new(id),
        &Style::row().size(w, h).fill(Paint::indexed(role::LINE)),
        |_| {},
    );
}

pub(super) fn text(
    ui: &mut Ui,
    styles: &Styles,
    id: &str,
    value: &str,
    kind: Type,
    ink: u8,
    wrap: bool,
) {
    let style = typed(styles, kind, ink);
    if wrap {
        ui.label(Id::new(id), value, &style, true);
    } else {
        ui.label_truncated(Id::new(id), value, &style);
    }
}

thread_local! {
    static LINE: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Shows words that are put together each frame, from a buffer that is kept:
/// a list has a few of them in each row.
fn written(words: std::fmt::Arguments<'_>, show: impl FnOnce(&str)) {
    use std::fmt::Write as _;
    let mut line = LINE.take();
    line.clear();
    let _ = line.write_fmt(words);
    show(&line);
    LINE.set(line);
}

// These rows have a fixed height. Keep the ordinary widget focus and
// accessibility roles while declaring only the viewport and a small margin.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn visible_rows(ui: &mut Ui, scroll: Id, len: usize, height: f32) -> Range<usize> {
    let y = ui.scroll_offset_of(scroll);
    let viewport = ui.rect(scroll).map_or(ui.input().size.h, |rect| rect.h);
    let first = (y / height) as usize;
    let last = ((y + viewport) / height).ceil() as usize;
    first.saturating_sub(4).min(len)..last.saturating_add(4).min(len)
}

#[allow(clippy::cast_precision_loss)]
fn skipped_rows(ui: &mut Ui, id: &str, rows: usize, height: f32) {
    if rows != 0 {
        ui.container(
            Id::new(id),
            &Style::row().size(Sizing::GROW, Sizing::Fixed(rows as f32 * height)),
            |_| {},
        );
    }
}

pub(super) fn state(ui: &mut Ui, styles: &Styles, message: &str) {
    ui.container(Id::new("state"), &column(), |ui| {
        text(ui, styles, "label", message, Type::UI, role::TEXT_2, true);
    });
}

pub(super) fn heading(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    rv: &mut Review,
    width: f32,
) {
    let modes_scope = ui.scoped(Id::new("repository-modes"));
    ui.container(Id::new("heading"), &bar(), |ui| {
        let picker = Id::new("repository");
        if rv.picker.focus == super::PickerFocus::Trigger {
            rv.picker.focus = super::PickerFocus::Keep;
            ui.focus(picker);
        }
        let title = rv
            .root
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or(&rv.root);
        if rv.stacked() {
            text(ui, styles, "name", title, Type::TITLE, role::TEXT, false);
        } else if button(
            ui,
            styles,
            Some(marks),
            picker,
            Button::new(
                Kind::Secondary,
                if rv.repo.is_none() && rv.error.is_some() {
                    "Choose repository"
                } else {
                    title
                },
            )
            .truncate()
            .menu()
            .on(rv.picker.open),
        ) {
            rv.toggle_repository_picker(ui);
        }
        if rv.picker.open && super::repository_picker::escaped(ui, picker) {
            rv.toggle_repository_picker(ui);
        }
        if width > WIDE {
            text(
                ui,
                styles,
                "root",
                &rv.root,
                Type::MONO,
                role::TEXT_2,
                false,
            );
        }
        spacer(ui);
        if rv.worktree.is_some()
            && ghost_icon(
                ui,
                marks,
                Id::new("refresh-changes"),
                "Refresh Changes",
                Icon::RefreshCw,
                false,
            )
        {
            rv.request_worktree_refresh();
        }
        if !rv.stacked() && width >= COMPACT_HEADING {
            ui.absolute_scope(modes_scope, |ui| modes(ui, styles, marks, rv));
        }
    });
    if !rv.stacked() && width < COMPACT_HEADING {
        ui.container(Id::new("compact-modes"), &bar(), |ui| {
            ui.absolute_scope(modes_scope, |ui| modes(ui, styles, marks, rv));
        });
    }
    if rv.worktree_roster_unavailable {
        ui.container(Id::new("worktree-roster-status"), &bar(), |ui| {
            text(
                ui,
                styles,
                "status",
                if rv.patch.files.is_some() {
                    "Worktree changes are unavailable. Showing last known files."
                } else {
                    "Worktree changes are unavailable."
                },
                Type::UI,
                role::DANGER,
                true,
            );
        });
    }
    rule(ui, "heading-edge", false);
}

fn modes(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, review: &mut Review) {
    let options = [Mode::History, Mode::Pulls];
    let selected = options
        .iter()
        .position(|mode| *mode == review.mode)
        .unwrap_or_default();
    if let Some(next) = segmented(
        ui,
        styles,
        Id::new("view-mode"),
        &["History", "Pull Requests"],
        selected,
    ) {
        review.mode(options[next]);
    }
    if ghost_icon(
        ui,
        marks,
        Id::new("refresh"),
        "Refresh repository",
        Icon::RefreshCw,
        false,
    ) {
        review.refresh();
    }
}

fn ref_label(name: &str) -> &str {
    if name.is_empty() {
        "HEAD"
    } else {
        name.strip_prefix("refs/heads/")
            .or_else(|| name.strip_prefix("refs/remotes/"))
            .or_else(|| name.strip_prefix("refs/tags/"))
            .unwrap_or(name)
    }
}

pub(super) fn field(ui: &mut Ui, styles: &Styles) -> TextFieldStyle {
    let mut field = TextFieldStyle::from_theme(ui.theme());
    field.text = typed(styles, Type::UI, role::TEXT);
    field.placeholder = typed(styles, Type::UI, role::TEXT_2);
    field.padding = Edges::xy(space::S8, space::S4);
    field.single_line = true;
    field.max_lines = 1;
    field_edge(&mut field);
    field
}

pub(super) fn commit_heading(
    ui: &mut Ui,
    styles: &Styles,
    PreparedCommit {
        meta: commit, by, ..
    }: &PreparedCommit,
    sha_copy: &mut ShaCopy,
    clipboard: &mut FeedClipboard,
) {
    text(
        ui,
        styles,
        "subject",
        &commit.subject,
        Type::TITLE,
        role::TEXT,
        true,
    );
    ui.container(
        Id::new("commit-meta"),
        &Style::row()
            .gap(space::S8)
            .align(Align::Start, Align::Center),
        |ui| {
            commit_shas(ui, styles, sha_copy, clipboard, commit);
            text(ui, styles, "author", by, Type::LABEL, role::TEXT_2, false);
        },
    );
}

fn commit_shas(
    ui: &mut Ui,
    styles: &Styles,
    sha_copy: &mut ShaCopy,
    clipboard: &mut FeedClipboard,
    commit: &Commit,
) {
    ui.container(
        Id::new("commit-shas"),
        &Style::row()
            .gap(space::S4)
            .align(Align::Start, Align::Center),
        |ui| {
            sha_copy.button(ui, styles, clipboard, "Copy full commit SHA", &commit.id);
            let parent_label = match commit.parents.len() {
                0 => "Root commit",
                1 => "Parent",
                _ => "First parent",
            };
            text(
                ui,
                styles,
                "parent",
                parent_label,
                Type::LABEL,
                role::TEXT_2,
                false,
            );
            if let Some(parent) = commit.parents.first() {
                sha_copy.button(ui, styles, clipboard, "Copy full parent SHA", parent);
            }
        },
    );
}

#[allow(clippy::too_many_lines)] // commit list and its inspector share the row selection
fn history(
    ui: &mut Ui,
    styles: &Styles,
    rv: &mut Review,
    width: f32,
    clipboard: &mut FeedClipboard,
    inspector: impl FnOnce(&mut Ui, &mut Review, &mut FeedClipboard, f32) -> Option<OpenCommit>,
) -> Option<super::OpenReview> {
    let wide = width >= WIDE;
    let mut open = None;
    let mut picked = None;
    let side = rv.selected_side();
    let unknown = rv.side_unknown();
    let body = Style::row().size(Sizing::GROW, Sizing::GROW);
    ui.container(Id::new("history-body"), &body, |ui| {
        let list = Style::column().size(Sizing::GROW, Sizing::GROW);
        ui.container(Id::new("commit-list"), &list, |ui| {
            ui.container(Id::new("search-row"), &bar(), |ui| {
                if let Some(repo) = &rv.repo {
                    let mut scope = |line: &str| {
                        text(
                            ui,
                            styles,
                            "history-scope",
                            line,
                            Type::UI,
                            role::TEXT_2,
                            false,
                        );
                    };
                    match (&repo.branch, &repo.head) {
                        (Some(branch), _) => scope(ref_label(branch)),
                        (None, Some(id)) => {
                            written(format_args!("HEAD ({})", short_id(id)), scope);
                        }
                        (None, None) => scope("HEAD"),
                    }
                }
                let field = field(ui, styles);
                let search = ui.text_field(
                    Id::new("search"),
                    &mut rv.search,
                    "Search commit messages…",
                    &field,
                );
                if search.changed || search.submitted {
                    rv.search_changed(ui, search.submitted);
                }
            });
            rule(ui, "search-edge", false);
            if rv.worktree_summary_unavailable {
                let message = if rv.worktree_rows == [0; 3] {
                    "Worktree changes are unavailable."
                } else {
                    "Worktree changes are unavailable. Showing last known counts."
                };
                ui.container(Id::new("worktree-summary-status"), &bar(), |ui| {
                    text(ui, styles, "status", message, Type::UI, role::DANGER, true);
                });
            }
            let searching = !rv.search.text().trim().is_empty();
            let repo = rv.repo.as_ref();
            let id = Id::new("history-list");
            let len = rv.history.commits.len();
            if rv.history_reset_scroll {
                ui.set_scroll_offset(id, 0.0);
                rv.history_reset_scroll = false;
            }
            // Worktree rows and commits share one scroll coordinate space.
            let prefix_rows = if searching {
                0
            } else {
                rv.worktree_rows.iter().filter(|&&count| count != 0).count()
            };
            let visible = visible_rows(ui, id, prefix_rows + len, HISTORY_ROW);
            let rows =
                visible.start.saturating_sub(prefix_rows)..visible.end.saturating_sub(prefix_rows);
            rv.graph.clip = Some(ui.scoped(id));
            ui.scroll(id, &list, |ui| {
                if !searching && rows.start == 0 {
                    let lane = rv.graph.width(if wide { 8 } else { 4 });
                    for (row_side, mark) in WorktreeSide::ALL.into_iter().zip(["○", "◇", "!"]) {
                        let count = rv.worktree_rows[row_side as usize];
                        if count == 0 {
                            continue;
                        }
                        let label = row_side.label();
                        let key = Id::new(label);
                        // the mark stands in the lane of the commit dots below
                        let row = Style::row()
                            .size(Sizing::GROW, Sizing::Fixed(HISTORY_ROW))
                            .padding(Edges::xy(space::S12, 0.0))
                            .gap(space::S12)
                            .align(Align::Start, Align::Center)
                            .radius(radius::CONTROL);
                        let row = selectable(ui, row, ui.scoped(key), side == Some(row_side));
                        if ui
                            .control(key, Role::Button, label, &row, |ui, _| {
                                let cell = Style::row()
                                    .size(lane.map_or(Sizing::FIT, Sizing::Fixed), Sizing::FIT)
                                    .align(Align::Center, Align::Center);
                                ui.container(Id::new("lane"), &cell, |ui| {
                                    text(ui, styles, "mark", mark, Type::MONO, role::BLUE, false);
                                });
                                text(ui, styles, "label", label, Type::UI, role::TEXT, false);
                                spacer(ui);
                                let files = if count == 1 { "file" } else { "files" };
                                written(format_args!("{count} {files}"), |line| {
                                    text(
                                        ui,
                                        styles,
                                        "count",
                                        line,
                                        Type::CAPTION,
                                        role::TEXT_2,
                                        false,
                                    );
                                });
                            })
                            .clicked()
                        {
                            // the first press shows the files beside the list
                            if !wide || side == Some(row_side) {
                                open = Some(super::OpenReview::Worktree(row_side, None));
                            }
                            picked = Some(Picked::Side(row_side));
                        }
                    }
                }
                let skipped = if rows.start == 0 {
                    0
                } else {
                    prefix_rows + rows.start
                };
                skipped_rows(ui, "before", skipped, HISTORY_ROW);
                for index in rows.clone() {
                    let PreparedCommit {
                        meta: commit, by, ..
                    } = &rv.history.commits[index];
                    let head = repo.and_then(|repo| repo.head.as_deref()) == Some(&commit.id);
                    let branch = repo.and_then(|repo| {
                        repo.refs
                            .iter()
                            .find(|r| r.commit == commit.id && r.name.starts_with("refs/heads/"))
                    });
                    let refs = if head {
                        "HEAD"
                    } else {
                        branch.map_or("", |r| ref_label(&r.name))
                    };
                    let row = Style::row()
                        .size(Sizing::GROW, Sizing::Fixed(HISTORY_ROW))
                        .padding(Edges::xy(space::S12, 0.0))
                        .gap(space::S8)
                        .align(Align::Start, Align::Center)
                        .radius(radius::CONTROL);
                    let id = Id::within(Id::new("commit"), Id::new(&commit.id));
                    let pick = Id::new("pick");
                    let pick_id = Id::within(ui.scoped(id), pick);
                    let selected = !unknown && side.is_none() && rv.history.selected == index;
                    let row = selectable(ui, row, pick_id, selected);
                    ui.container(id, &row, |ui| {
                        let nav = Style::row()
                            .grow()
                            .gap(space::S12)
                            .align(Align::Start, Align::Center)
                            .radius(radius::CONTROL);
                        let response =
                            ui.control(pick, Role::Button, &commit.subject, &nav, |ui, _| {
                                if !searching
                                    && let Some(width) = rv.graph.width(if wide { 8 } else { 4 })
                                {
                                    let graph = Id::new("lane");
                                    rv.graph.marks.push((ui.scoped(graph), index));
                                    ui.container(
                                        graph,
                                        &Style::row().size(Sizing::Fixed(width), Sizing::GROW),
                                        |_| {},
                                    );
                                } else {
                                    text(
                                        ui,
                                        styles,
                                        "dot",
                                        "●",
                                        Type::MONO,
                                        if head { role::BLUE } else { role::TEXT_3 },
                                        false,
                                    );
                                }
                                ui.container(
                                    Id::new("summary"),
                                    &Style::column().size(Sizing::GROW, Sizing::FIT),
                                    |ui| {
                                        text(
                                            ui,
                                            styles,
                                            "subject",
                                            &commit.subject,
                                            Type::UI,
                                            role::TEXT,
                                            false,
                                        );
                                        let between = if refs.is_empty() { "" } else { " · " };
                                        written(format_args!("{by}{between}{refs}"), |line| {
                                            text(
                                                ui,
                                                styles,
                                                "meta",
                                                line,
                                                Type::CAPTION,
                                                role::TEXT_2,
                                                false,
                                            );
                                        });
                                    },
                                );
                            });
                        if response.clicked() {
                            picked = Some(Picked::Commit(index));
                            if !wide {
                                open = Some(super::OpenReview::Commit(OpenCommit {
                                    id: commit.id.clone(),
                                    file: None,
                                    split: false,
                                }));
                            }
                        }
                        rv.sha_copy.button(
                            ui,
                            styles,
                            clipboard,
                            "Copy full commit SHA",
                            &commit.id,
                        );
                    });
                }
                skipped_rows(ui, "after", len - rows.end, HISTORY_ROW);
                if rv.history.commits.is_empty() && rv.error.is_none() {
                    state(
                        ui,
                        styles,
                        if !rv.history.loaded {
                            "Loading history…"
                        } else if !searching {
                            "No commits yet."
                        } else {
                            "No commits match."
                        },
                    );
                }
                if rv.history.next.is_some()
                    && button(
                        ui,
                        styles,
                        None,
                        Id::new("older"),
                        Button::new(Kind::Ghost, "Load older commits"),
                    )
                {
                    rv.more = true;
                }
            });
        });
        if wide && (!rv.history.commits.is_empty() || side.is_some()) {
            let grip = Id::new("inspector-divider");
            let max = width - HISTORY_LIST_MIN - HISTORY_GRIP - 1.0;
            let mut style = Style::row()
                .size(Sizing::Fixed(HISTORY_GRIP), Sizing::GROW)
                .cursor(ev_host::Cursor::ResizeHorizontal);
            if rv.inspector_drag.is_some() || ui.hovered() == Some(ui.scoped(grip)) {
                style = style.fill(Paint::indexed(role::FILL_2));
            }
            let drag = ui.drag_handle(grip, &style).drag();
            rule(ui, "inspector-edge", true);
            if let Some(drag) = drag {
                let start = *rv
                    .inspector_drag
                    .get_or_insert(rv.inspector_width.clamp(INSPECTOR_MIN, max));
                rv.inspector_width =
                    (start + drag.start.x - drag.current.x).clamp(INSPECTOR_MIN, max);
                if drag.ended {
                    rv.inspector_drag = None;
                }
            } else {
                rv.inspector_drag = None;
            }
            let panel = rv.inspector_width.clamp(INSPECTOR_MIN, max);
            if let Some(side) = side {
                rv.inspecting = true;
                if let Some(asked) = side_inspector(ui, styles, rv, side, panel) {
                    open = Some(asked);
                }
            } else if unknown {
                let waiting = Style::column().size(Sizing::Fixed(panel), Sizing::GROW);
                ui.container(Id::new("uncommitted"), &waiting, |ui| {
                    state(ui, styles, "Loading changed files…");
                });
            } else if let Some(commit) = inspector(ui, rv, clipboard, panel) {
                open = Some(super::OpenReview::Commit(commit));
            }
        } else {
            rv.inspector_drag = None;
        }
    });
    if let Some(picked) = picked {
        match picked {
            Picked::Commit(index) => {
                rv.history.selected = index;
                rv.history.pick = Pick::Commit;
            }
            Picked::Side(side) => {
                rv.history.pick = Pick::Side(side);
                if wide {
                    // read the files now, not at the next idle poll
                    rv.live_after = None;
                }
            }
        }
        rv.sync_patch();
        ui.request_frame();
    }
    open
}

#[derive(Clone, Copy)]
enum Picked {
    Side(WorktreeSide),
    Commit(usize),
}

/// The files of one uncommitted side, laid out as a commit's are.
fn side_inspector(
    ui: &mut Ui,
    styles: &Styles,
    rv: &mut Review,
    side: WorktreeSide,
    width: f32,
) -> Option<super::OpenReview> {
    let mut open = None;
    let panel = Style::column().size(Sizing::Fixed(width), Sizing::GROW);
    ui.container(Id::new("uncommitted"), &panel, |ui| {
        ui.container(Id::new("selection"), &column(), |ui| {
            text(
                ui,
                styles,
                "subject",
                side.label(),
                Type::TITLE,
                role::TEXT,
                true,
            );
            let about = match side {
                WorktreeSide::Unstaged => "In the working tree, not staged yet",
                WorktreeSide::Staged => "Staged for the next commit",
                WorktreeSide::Conflicted => "Conflicts to resolve before committing",
            };
            text(ui, styles, "meta", about, Type::LABEL, role::TEXT_2, true);
            if button(
                ui,
                styles,
                None,
                Id::new("pin"),
                Button::new(Kind::Primary, "Open as tab"),
            ) {
                open = Some(super::OpenReview::Worktree(side, None));
            }
        });
        if let Some(uncommitted) = &rv.uncommitted {
            let (files, totals) = uncommitted.side(side);
            inspector_file_total(ui, styles, files, *totals);
            let list = Id::new("uncommitted-files").with(side as u64);
            if let Some((index, _)) = file_list(ui, styles, list, files, None, Sizing::GROW) {
                open = Some(super::OpenReview::Worktree(
                    side,
                    Some(files[index].path.clone()),
                ));
            }
        } else {
            rule(ui, "inspector-files-edge", false);
            state(
                ui,
                styles,
                if rv.worktree_summary_unavailable {
                    "Worktree changes are unavailable."
                } else {
                    "Loading changed files…"
                },
            );
        }
    });
    open
}

pub(super) fn inspector_heading(
    ui: &mut Ui,
    styles: &Styles,
    PreparedCommit {
        meta: commit, by, ..
    }: &PreparedCommit,
    sha_copy: &mut ShaCopy,
    clipboard: &mut FeedClipboard,
) -> Option<OpenCommit> {
    text(
        ui,
        styles,
        "subject",
        &commit.subject,
        Type::TITLE,
        role::TEXT,
        true,
    );
    text(ui, styles, "meta", by, Type::LABEL, role::TEXT_2, true);
    commit_shas(ui, styles, sha_copy, clipboard, commit);
    button(
        ui,
        styles,
        None,
        Id::new("pin"),
        Button::new(Kind::Primary, "Open as tab"),
    )
    .then(|| OpenCommit {
        id: commit.id.clone(),
        file: None,
        split: false,
    })
}

pub(super) fn inspector_file_total(
    ui: &mut Ui,
    styles: &Styles,
    files: &[File],
    totals: (u64, u64),
) {
    rule(ui, "inspector-files-edge", false);
    ui.container(Id::new("changed"), &bar(), |ui| {
        file_total(ui, styles, files.len(), totals);
    });
}

pub(super) fn inspector_files(
    ui: &mut Ui,
    styles: &Styles,
    commit: &str,
    files: &[File],
    rows: Range<usize>,
) -> Option<OpenCommit> {
    file_rows(ui, styles, files, None, rows).map(|(index, _)| OpenCommit {
        id: commit.to_owned(),
        file: Some(files[index].path.clone()),
        split: false,
    })
}

pub(super) fn stack_controls(
    ui: &mut Ui,
    styles: &Styles,
    rv: &mut Review,
    can_split: bool,
    picker_width: f32,
) -> Option<(usize, usize)> {
    let files = rv.patch.files.as_ref()?;
    let mut picked = None;
    ui.container(Id::new("stack-actions"), &bar(), |ui| {
        file_total(ui, styles, files.len(), rv.patch.totals);
        let trigger = Id::new("jump-to-file");
        if button(
            ui,
            styles,
            None,
            trigger,
            Button::new(Kind::Ghost, "Jump to file")
                .on(rv.patch.file_picker)
                .enabled(files.len() > 1),
        ) {
            rv.patch.file_picker = !rv.patch.file_picker;
        }
        spacer(ui);
        diff_format(ui, styles, &mut rv.patch.split, can_split);
        if rv.patch.file_picker {
            let panel = Popup::MENU
                .panel()
                .width(Sizing::Fixed(picker_width.min(360.0)));
            let height = height::LIST * f32::from(u8::try_from(files.len().min(5)).unwrap_or(5));
            ui.floating(Id::new("jump-menu"), Anchor::below(trigger), &panel, |ui| {
                picked = file_list(
                    ui,
                    styles,
                    Id::new("jump-files"),
                    files,
                    Some(rv.patch.selected),
                    Sizing::Fixed(height),
                );
            });
        }
    });
    rule(ui, "stack-edge", false);
    picked
}

fn diff_format(ui: &mut Ui, styles: &Styles, split: &mut bool, can_split: bool) {
    if can_split
        && let Some(next) = segmented(
            ui,
            styles,
            Id::new("format"),
            &["Unified", "Split"],
            usize::from(*split),
        )
    {
        *split = next == 1;
    }
}

pub(super) fn split_labels(ui: &mut Ui, styles: &Styles, split: bool) {
    if split {
        ui.container(Id::new("split-labels"), &bar(), |ui| {
            for label in ["Before", "After"] {
                ui.container(Id::new(label), &Style::row().grow(), |ui| {
                    text(
                        ui,
                        styles,
                        "label",
                        label,
                        Type::CAPTION,
                        role::TEXT_2,
                        false,
                    );
                });
            }
        });
        rule(ui, "split-edge", false);
    }
}

fn selectable(ui: &Ui, style: Style, id: Id, selected: bool) -> Style {
    if selected {
        style.fill(Paint::indexed(role::FILL_2))
    } else if ui.hovered() == Some(id) {
        style.fill(Paint::indexed(role::FILL_1))
    } else {
        style
    }
}

fn file_list(
    ui: &mut Ui,
    styles: &Styles,
    id: Id,
    files: &[File],
    selected: Option<usize>,
    h: Sizing,
) -> Option<(usize, usize)> {
    let rows = visible_rows(ui, id, files.len(), height::LIST);
    let list = Style::column().size(Sizing::GROW, h);
    let mut pick = None;
    ui.scroll(id, &list, |ui| {
        pick = file_rows(ui, styles, files, selected, rows);
    });
    pick
}

pub(super) fn file_rows(
    ui: &mut Ui,
    styles: &Styles,
    files: &[File],
    selected: Option<usize>,
    rows: Range<usize>,
) -> Option<(usize, usize)> {
    let mut pick = None;
    skipped_rows(ui, "before", rows.start, height::LIST);
    for index in rows.clone() {
        if file_row(ui, styles, &files[index], index, selected == Some(index))
            && let Some(order) = ui.last_click_order(ui.scoped(file_id(index)))
            && pick.is_none_or(|(_, previous)| order > previous)
        {
            pick = Some((index, order));
        }
    }
    skipped_rows(ui, "after", files.len() - rows.end, height::LIST);
    pick
}

fn file_id(index: usize) -> Id {
    Id::new("file").with(index as u64)
}

fn file_row(ui: &mut Ui, styles: &Styles, file: &File, index: usize, selected: bool) -> bool {
    let (parent, name) = file.path.rsplit_once('/').unwrap_or(("", &file.path));
    let (flag, ink) = match file.status {
        FileStatus::Added => ("+", role::SUCCESS),
        FileStatus::Deleted => ("−", role::DANGER),
        FileStatus::TypeChanged => ("T", role::TEXT_2),
        FileStatus::Modified => ("M", role::TEXT_2),
        FileStatus::Conflicted => ("!", role::DANGER),
    };
    let id = file_id(index);
    let row = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::LIST))
        .padding(Edges::xy(space::S16, 0.0))
        .gap(space::S8)
        .align(Align::Start, Align::Center)
        .radius(radius::CONTROL);
    let row = selectable(ui, row, ui.scoped(id), selected);
    ui.control(id, Role::Button, &file.path, &row, |ui, _| {
        text(ui, styles, "status", flag, Type::MONO, ink, false);
        // one line, as two do not fit the row's height with air around them
        ui.container(
            Id::new("names"),
            &Style::row()
                .size(Sizing::GROW, Sizing::FIT)
                .gap(space::S8)
                .align(Align::Start, Align::Center),
            |ui| {
                text(ui, styles, "name", name, Type::UI, role::TEXT, false);
                if !parent.is_empty() {
                    text(
                        ui,
                        styles,
                        "dir",
                        parent,
                        Type::CAPTION,
                        role::TEXT_2,
                        false,
                    );
                }
            },
        );
        counts(ui, styles, file.added, file.removed);
    })
    .clicked()
}

fn file_total(ui: &mut Ui, styles: &Styles, n: usize, (added, removed): (u64, u64)) {
    let files = if n == 1 { "file" } else { "files" };
    written(format_args!("{n} changed {files}"), |line| {
        text(ui, styles, "total", line, Type::UI, role::TEXT, false);
    });
    counts(ui, styles, added, removed);
}

fn counts(ui: &mut Ui, styles: &Styles, added: u64, removed: u64) {
    if added > 0 {
        written(format_args!("+{added}"), |line| {
            text(ui, styles, "added", line, Type::MONO, role::SUCCESS, false);
        });
    }
    if removed > 0 {
        written(format_args!("−{removed}"), |line| {
            text(ui, styles, "removed", line, Type::MONO, role::DANGER, false);
        });
    }
}
