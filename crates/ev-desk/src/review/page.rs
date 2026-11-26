//! Native controls and reading surfaces for repository review.

use ev_draw::color::Paint;
use ev_protocol::git_review::{Commit, File, FileStatus};
use ev_ui::{Align, Anchor, Context, Edges, Id, Role, Sizing, Style, TextFieldStyle, Ui};
use std::{ops::Range, time::Duration};

use super::{Mode, OpenCommit, Review, short_id};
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

pub(super) const RAIL: f32 = 252.0;
pub(super) const WIDE: f32 = 820.0;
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
) -> Option<OpenCommit> {
    review.sha_copy.expire(ui);
    review.graph.marks.clear();
    review.graph.clip = None;
    let keys = ui.scoped(super::pinned::KEYS);
    if let Some(reader) = &mut review.reader {
        reader.begin_frame();
    }
    if review.commit.is_some() {
        return with_reader(cx, keys, review, |reader, review| {
            reader.show(ui, styles, marks, review, width, clipboard)
        });
    }
    let mut open = None;
    let page = Style::column().size(Sizing::GROW, Sizing::GROW);
    ui.container(Id::new("page"), &page, |ui| match review.mode {
        Mode::History => {
            if repository_intro(ui, keys, styles, marks, review, width, false, clipboard) {
                open = history(
                    ui,
                    styles,
                    review,
                    width,
                    clipboard,
                    |ui, review, clipboard| {
                        with_reader(cx, keys, review, |reader, review| {
                            reader.show_inspector(ui, styles, review, clipboard)
                        })
                    },
                );
            }
        }
        Mode::Pulls => {
            if repository_intro(ui, keys, styles, marks, review, width, false, clipboard)
                && review.picker.requested.is_none()
            {
                review.pulls.show(ui, styles, width);
            }
        }
        Mode::Compare => {
            with_reader(cx, keys, review, |reader, review| {
                compare(ui, styles, marks, review, width, clipboard, reader);
            });
        }
        Mode::Walk => {
            open = with_reader(cx, keys, review, |reader, review| {
                reader.show(ui, styles, marks, review, width, clipboard)
            });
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
    copy_command: bool,
    clipboard: &mut FeedClipboard,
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
        if matches!(review.mode, Mode::Compare | Mode::Walk) {
            refs(ui, styles, marks, review, width, copy_command, clipboard);
            if generation != review.reader_generation {
                ui.request_frame();
                return;
            }
            if review.trees().is_none() {
                state(ui, styles, "Choose two refs with commits to compare.");
                return;
            }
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
        if rv.commit.is_some() {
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
        if rv.commit.is_none() && width >= COMPACT_HEADING {
            ui.absolute_scope(modes_scope, |ui| modes(ui, styles, marks, rv));
        }
    });
    if rv.commit.is_none() && width < COMPACT_HEADING {
        ui.container(Id::new("compact-modes"), &bar(), |ui| {
            ui.absolute_scope(modes_scope, |ui| modes(ui, styles, marks, rv));
        });
    }
    rule(ui, "heading-edge", false);
}

fn modes(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, review: &mut Review) {
    let options = [Mode::Compare, Mode::History, Mode::Walk, Mode::Pulls];
    let selected = options
        .iter()
        .position(|mode| *mode == review.mode)
        .unwrap_or_default();
    if let Some(next) = segmented(
        ui,
        styles,
        Id::new("view-mode"),
        &["Compare", "History", "Commit walk", "Pull Requests"],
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

fn refs(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    rv: &mut Review,
    width: f32,
    copy_command: bool,
    clipboard: &mut FeedClipboard,
) {
    ui.container(Id::new("refs"), &bar(), |ui| {
        for (base, label, name) in [
            (true, "Base", rv.base.as_deref().unwrap_or("Select ref")),
            (false, "Head", rv.head.as_str()),
        ] {
            ui.scope(Id::new(label), |ui| {
                text(ui, styles, "label", label, Type::UI, role::TEXT_2, false);
                if button(
                    ui,
                    styles,
                    Some(marks),
                    Id::new("ref"),
                    Button::new(Kind::Secondary, ref_label(name))
                        .truncate()
                        .menu()
                        .on(rv.ref_picker == Some(base)),
                ) {
                    rv.ref_picker = (rv.ref_picker != Some(base)).then_some(base);
                    rv.ref_query.set_text("");
                    rv.ref_grab = rv.ref_picker.is_some();
                    ui.request_frame();
                }
            });
        }
        spacer(ui);
        if copy_command
            && let Some(trees) = rv.trees()
            && let Some(base) = trees.base
        {
            if width > WIDE {
                text(
                    ui,
                    styles,
                    "pinned",
                    &format!("{}..{}", short_id(&base), short_id(&trees.head)),
                    Type::MONO,
                    role::TEXT_2,
                    false,
                );
            }
            let copy = Id::new("copy-command");
            if ghost_icon(
                ui,
                marks,
                copy,
                "Copy Git comparison command",
                Icon::Copy,
                false,
            ) && let Some(order) = ui.last_click_order(ui.scoped(copy))
            {
                clipboard.offer(
                    order,
                    FeedCopy::Text(format!(
                        "git diff --no-renames --no-ext-diff --no-textconv {base}..{}",
                        trees.head
                    )),
                );
            }
        }
    });
    if let Some(base) = rv.ref_picker {
        ref_picker(ui, styles, rv, base);
    }
    rule(ui, "ref-edge", false);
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

fn ref_picker(ui: &mut Ui, styles: &Styles, rv: &mut Review, base: bool) {
    let Some(repo) = &rv.repo else { return };
    let mut picked = None;
    ui.container(Id::new("ref-picker"), &column(), |ui| {
        let field = field(ui, styles);
        if std::mem::take(&mut rv.ref_grab) {
            ui.focus(Id::new("ref-search"));
        }
        let response = ui.text_field(
            Id::new("ref-search"),
            &mut rv.ref_query,
            "Find a ref…",
            &field,
        );
        if response.escaped {
            rv.ref_picker = None;
            ui.request_frame();
            return;
        }
        let query = rv.ref_query.text().to_lowercase();
        let choices = std::iter::once(("", "HEAD")).chain(
            repo.refs
                .iter()
                .map(|reference| (reference.name.as_str(), ref_label(&reference.name))),
        );
        ui.scroll(
            Id::new("ref-results"),
            &Style::column().size(Sizing::GROW, Sizing::Fixed(144.0)),
            |ui| {
                for (index, (name, label)) in choices
                    .filter(|(name, label)| {
                        name.to_lowercase().contains(&query)
                            || label.to_lowercase().contains(&query)
                    })
                    .enumerate()
                {
                    let mut display = label.to_owned();
                    if name.starts_with("refs/tags/") {
                        display.push_str(" · tag");
                    }
                    if (index == 0 && response.submitted)
                        || button(
                            ui,
                            styles,
                            None,
                            Id::new("ref-choice").with(index as u64),
                            Button::new(Kind::Ghost, &display),
                        )
                    {
                        picked = Some(name.to_owned());
                    }
                }
            },
        );
    });
    if let Some(name) = picked {
        rv.select_ref(base, name);
        ui.request_frame();
    }
}

pub(super) fn commit_heading(
    ui: &mut Ui,
    styles: &Styles,
    commit: &Commit,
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
            text(
                ui,
                styles,
                "author",
                &commit_line(commit, ""),
                Type::LABEL,
                role::TEXT_2,
                false,
            );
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

fn date(commit: &Commit) -> String {
    chrono::DateTime::parse_from_rfc3339(&commit.date).map_or_else(
        |_| commit.date.clone(),
        |date| date.format("%b %-d, %Y %H:%M").to_string(),
    )
}

pub(super) fn walk_controls(ui: &mut Ui, styles: &Styles, rv: &mut Review) -> Option<OpenCommit> {
    if !rv.walk.loaded {
        state(ui, styles, "Loading commits in this range…");
        return None;
    }
    if rv.walk.commits.is_empty() {
        state(ui, styles, "No commits in this range.");
        return None;
    }
    let mut open = None;
    let len = rv.walk.commits.len();
    let selected = rv.walk.selected;
    ui.container(Id::new("walk"), &bar(), |ui| {
        if button(
            ui,
            styles,
            None,
            Id::new("previous"),
            Button::new(Kind::Ghost, "‹")
                .named("Previous commit")
                .enabled(selected > 0),
        ) {
            rv.walk.selected -= 1;
        }
        let total = rv.walk.total.unwrap_or(len);
        text(
            ui,
            styles,
            "position",
            &format!("{} of {total}", selected + 1),
            Type::LABEL,
            role::TEXT_2,
            false,
        );
        if button(
            ui,
            styles,
            None,
            Id::new("next"),
            Button::new(Kind::Ghost, "›")
                .named("Next commit")
                .enabled(selected + 1 < len),
        ) {
            rv.walk.selected += 1;
        }
        if selected + 1 == len
            && rv.walk.next.is_some()
            && button(
                ui,
                styles,
                None,
                Id::new("more"),
                Button::new(Kind::Ghost, "Load more"),
            )
        {
            rv.more = true;
        }
        spacer(ui);
        if button(
            ui,
            styles,
            None,
            Id::new("open-commit"),
            Button::new(Kind::Primary, "Open as tab"),
        ) {
            open = Some(OpenCommit {
                id: rv.walk.commits[rv.walk.selected].meta.id.clone(),
                file: rv
                    .patch
                    .files
                    .as_ref()
                    .filter(|_| selected == rv.walk.selected)
                    .and_then(|files| files.get(rv.patch.selected))
                    .map(|file| file.path.clone()),
                split: rv.patch.split,
            });
        }
    });
    if rv.walk.selected != selected {
        ui.request_frame();
    }
    rule(ui, "walk-edge", false);
    open
}

#[allow(clippy::too_many_lines)] // commit list and its inspector share the row selection
fn history(
    ui: &mut Ui,
    styles: &Styles,
    rv: &mut Review,
    width: f32,
    clipboard: &mut FeedClipboard,
    inspector: impl FnOnce(&mut Ui, &mut Review, &mut FeedClipboard) -> Option<OpenCommit>,
) -> Option<OpenCommit> {
    let wide = width >= WIDE;
    let mut open = None;
    let mut picked = None;
    let body = Style::row().size(Sizing::GROW, Sizing::GROW);
    ui.container(Id::new("history-body"), &body, |ui| {
        let list = Style::column().size(Sizing::GROW, Sizing::GROW);
        ui.container(Id::new("commit-list"), &list, |ui| {
            ui.container(Id::new("search-row"), &bar(), |ui| {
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
            let searching = !rv.search.text().trim().is_empty();
            let repo = rv.repo.as_ref();
            let id = Id::new("history-list");
            let len = rv.history.commits.len();
            if rv.history_reset_scroll {
                ui.set_scroll_offset(id, 0.0);
                rv.history_reset_scroll = false;
            }
            let rows = visible_rows(ui, id, len, HISTORY_ROW);
            rv.graph.clip = Some(ui.scoped(id));
            ui.scroll(id, &list, |ui| {
                skipped_rows(ui, "before", rows.start, HISTORY_ROW);
                for index in rows.clone() {
                    let commit = &rv.history.commits[index].meta;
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
                    let row = selectable(ui, row, pick_id, rv.history.selected == index);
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
                                        text(
                                            ui,
                                            styles,
                                            "meta",
                                            &commit_line(commit, refs),
                                            Type::CAPTION,
                                            role::TEXT_2,
                                            false,
                                        );
                                    },
                                );
                            });
                        if response.clicked() {
                            picked = Some(index);
                            if !wide {
                                open = Some(OpenCommit {
                                    id: commit.id.clone(),
                                    file: None,
                                    split: false,
                                });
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
        if wide && !rv.history.commits.is_empty() {
            rule(ui, "inspector-edge", true);
            open = inspector(ui, rv, clipboard);
        }
    });
    if let Some(picked) = picked {
        rv.history.selected = picked;
        rv.sync_patch();
        ui.request_frame();
    }
    open
}

pub(super) fn inspector_heading(
    ui: &mut Ui,
    styles: &Styles,
    commit: &Commit,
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
    text(
        ui,
        styles,
        "meta",
        &commit_line(commit, ""),
        Type::LABEL,
        role::TEXT_2,
        true,
    );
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

fn commit_line(commit: &Commit, suffix: &str) -> String {
    let mut line = format!("{} · {}", commit.author, date(commit));
    if !suffix.is_empty() {
        line.push_str(" · ");
        line.push_str(suffix);
    }
    line
}

fn compare(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    rv: &mut Review,
    width: f32,
    clipboard: &mut FeedClipboard,
    reader: &mut super::pinned::Reader,
) {
    let wide = width >= WIDE;
    let show_list = wide || !rv.patch.detail;
    let generation = rv.reader_generation;
    if !wide
        && show_list
        && !repository_intro(ui, reader.keys, styles, marks, rv, width, false, clipboard)
    {
        return;
    }
    let mut picked = None;
    let area = Style::row().size(Sizing::GROW, Sizing::GROW);
    ui.container(Id::new("patch-area"), &area, |ui| {
        if show_list {
            let w = if wide {
                Sizing::Fixed(RAIL)
            } else {
                Sizing::GROW
            };
            ui.container(
                Id::new("files"),
                &Style::column().size(w, Sizing::GROW),
                |ui| {
                    let Some(files) = rv.patch.files.as_deref().filter(|files| !files.is_empty())
                    else {
                        if !wide {
                            comparison_files_state(ui, styles, rv);
                        }
                        return;
                    };
                    ui.container(Id::new("files-title"), &bar(), |ui| {
                        file_total(ui, styles, files.len(), rv.patch.totals);
                    });
                    rule(ui, "list-edge", false);
                    if std::mem::take(&mut rv.patch.focus_file) {
                        let scroll = Id::new("file-list");
                        #[allow(clippy::cast_precision_loss)] // viewport positions are f32
                        let target = rv.patch.selected as f32 * height::LIST;
                        ui.set_scroll_offset(scroll, target);
                        ui.scope(scroll, |ui| ui.focus(file_id(rv.patch.selected)));
                    }
                    if let Some((index, _)) = file_list(
                        ui,
                        styles,
                        "file-list",
                        files,
                        wide.then_some(rv.patch.selected),
                        Sizing::GROW,
                    ) {
                        let row = Id::within(ui.scoped(Id::new("file-list")), file_id(index));
                        picked = Some((index, ui.focused() == Some(row)));
                    }
                },
            );
        }
        if wide {
            rule(ui, "files-edge", true);
        }
        if wide || !show_list {
            reader.show_compare(ui, styles, marks, rv, width, clipboard);
        }
    });
    // a click on the presented rail still belongs to the old ref selection
    if generation == rv.reader_generation
        && let Some((index, row_focused)) = picked
    {
        rv.pick_file(index);
        if !wide && row_focused {
            ui.focus_node(reader.keys);
        }
        ui.request_frame();
    }
}

fn comparison_files_state(ui: &mut Ui, styles: &Styles, rv: &Review) {
    match &rv.patch.files {
        None if rv.error.is_none() => state(ui, styles, "Loading changed files…"),
        Some(files) if files.is_empty() => state(ui, styles, "No files changed."),
        _ => {}
    }
}

pub(super) fn compare_intro(
    ui: &mut Ui,
    styles: &Styles,
    rv: &mut Review,
    can_split: bool,
    wide: bool,
) -> bool {
    let Some(file) = rv
        .patch
        .files
        .as_ref()
        .and_then(|files| files.get(rv.patch.selected))
    else {
        comparison_files_state(ui, styles, rv);
        return false;
    };
    ui.group(
        Id::new("diff-actions"),
        Role::Group,
        &file.path,
        &bar(),
        |ui| {
            let back = Id::new("back");
            if !wide && button(ui, styles, None, back, Button::new(Kind::Ghost, "‹ Files")) {
                rv.patch.detail = false;
                rv.patch.focus_file = ui.focused() == Some(ui.scoped(back));
                ui.request_frame();
            }
            spacer(ui);
            diff_format(ui, styles, &mut rv.patch.split, can_split);
        },
    );
    rule(ui, "actions-edge", false);
    let patch = rv.patch.answer.as_ref();
    let show_code = !file.unreadable_path
        && !file.binary
        && patch.is_some_and(|patch| !patch.unreadable && !patch.empty);
    if !show_code {
        ui.container(Id::new("filename"), &bar(), |ui| {
            text(
                ui,
                styles,
                "path",
                &file.path,
                Type::MONO,
                role::TEXT,
                false,
            );
            spacer(ui);
            counts(ui, styles, file.added, file.removed);
        });
        rule(ui, "filename-edge", false);
    }
    if let Some(mode) = &file.mode {
        state(
            ui,
            styles,
            &format!("File mode {} → {}", mode.before, mode.after),
        );
    }
    if file.unreadable_path {
        state(
            ui,
            styles,
            "The filename is not UTF-8. Preview unavailable.",
        );
    } else if file.binary {
        state(ui, styles, "Binary file changed.");
    } else if let Some(patch) = patch {
        if patch.unreadable {
            state(
                ui,
                styles,
                "The file contents are not UTF-8. Preview unavailable.",
            );
        } else if patch.empty {
            if file.mode.is_none() {
                state(ui, styles, super::diff::empty_message(file));
            }
        } else {
            split_labels(ui, styles, can_split && rv.patch.split);
        }
    } else if rv.error.is_none() {
        state(ui, styles, "Loading diff…");
    }
    show_code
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
                    "jump-files",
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
    id: &str,
    files: &[File],
    selected: Option<usize>,
    h: Sizing,
) -> Option<(usize, usize)> {
    let id = Id::new(id);
    let rows = visible_rows(ui, id, files.len(), height::LIST);
    let list = Style::column().size(Sizing::GROW, h);
    let mut pick = None;
    ui.scroll(id, &list, |ui| {
        pick = file_rows(ui, styles, files, selected, rows);
    });
    pick
}

fn file_rows(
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
    };
    let id = file_id(index);
    let row = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::LIST))
        .padding(Edges::xy(space::S12, 0.0))
        .gap(space::S8)
        .align(Align::Start, Align::Center)
        .radius(radius::CONTROL);
    let row = selectable(ui, row, ui.scoped(id), selected);
    ui.control(id, Role::Button, &file.path, &row, |ui, _| {
        text(ui, styles, "status", flag, Type::MONO, ink, false);
        ui.container(
            Id::new("names"),
            &Style::column().size(Sizing::GROW, Sizing::FIT),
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
    let label = if n == 1 {
        "1 changed file".to_owned()
    } else {
        format!("{n} changed files")
    };
    text(ui, styles, "total", &label, Type::UI, role::TEXT, false);
    counts(ui, styles, added, removed);
}

fn counts(ui: &mut Ui, styles: &Styles, added: u64, removed: u64) {
    if added > 0 {
        text(
            ui,
            styles,
            "added",
            &format!("+{added}"),
            Type::MONO,
            role::SUCCESS,
            false,
        );
    }
    if removed > 0 {
        text(
            ui,
            styles,
            "removed",
            &format!("−{removed}"),
            Type::MONO,
            role::DANGER,
            false,
        );
    }
}
