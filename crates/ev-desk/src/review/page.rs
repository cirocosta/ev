//! Native controls and reading surfaces for repository review.

use ev_draw::color::Paint;
use ev_protocol::git_review::{Commit, File, FileStatus};
use ev_ui::{Align, Anchor, Edges, Id, Role, Sizing, Style, TextFieldStyle, Ui};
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

const RAIL: f32 = 252.0;
const WIDE: f32 = 820.0;
pub(super) const SPLIT: f32 = 540.0;
const COMPACT_HEADING: f32 = 560.0;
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
    styles: &Styles,
    marks: &mut Vec<Mark>,
    review: &mut Review,
    width: f32,
    clipboard: &mut FeedClipboard,
) -> Option<OpenCommit> {
    review.sha_copy.expire(ui);
    review.graph.marks.clear();
    review.graph.clip = None;
    if let Some(mut reader) = review.pinned_reader.take() {
        reader.show(ui, styles, marks, review, width, clipboard);
        review.pinned_reader = Some(reader);
        return None;
    }
    let mut open = None;
    let page = Style::column().size(Sizing::GROW, Sizing::GROW);
    ui.container(Id::new("page"), &page, |ui| {
        heading(ui, styles, marks, review, width);
        if review.picker.open {
            super::repository_picker::show(ui, styles, review);
            rule(ui, "repository-picker-edge", false);
        }
        error(ui, styles, review);
        if review.commit.is_none() && review.repo.is_none() {
            if review.error.is_none() && !review.picker.open {
                state(ui, styles, "Opening Git repository…");
            }
            return;
        }
        match review.mode {
            Mode::History => {
                open = history(ui, styles, review, width, clipboard);
            }
            Mode::Compare | Mode::Walk => {
                refs(ui, styles, marks, review, width);
                if review.trees().is_none() {
                    state(ui, styles, "Choose two refs with commits to compare.");
                } else if review.mode == Mode::Walk {
                    open = walk(ui, styles, marks, review, clipboard);
                    if review.context().is_some() {
                        patch(ui, styles, review, width, false, clipboard);
                    }
                } else {
                    patch(ui, styles, review, width, true, clipboard);
                }
            }
        }
    });
    open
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
            modes(ui, styles, marks, rv);
        }
    });
    if rv.commit.is_none() && width < COMPACT_HEADING {
        ui.container(Id::new("compact-modes"), &bar(), |ui| {
            modes(ui, styles, marks, rv);
        });
    }
    rule(ui, "heading-edge", false);
}

fn modes(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, review: &mut Review) {
    let options = [Mode::Compare, Mode::History, Mode::Walk];
    let selected = options
        .iter()
        .position(|mode| *mode == review.mode)
        .unwrap_or_default();
    if let Some(next) = segmented(
        ui,
        styles,
        Id::new("view-mode"),
        &["Compare", "History", "Commit walk"],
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

fn refs(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, rv: &mut Review, width: f32) {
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
        if rv.mode == Mode::Compare
            && width > WIDE
            && let Some(trees) = rv.trees()
            && let Some(base) = trees.base
        {
            text(
                ui,
                styles,
                "pinned",
                &format!("{}..{}", short_id(&base), short_id(&trees.head)),
                Type::MONO,
                role::TEXT_2,
                false,
            );
            if ghost_icon(
                ui,
                marks,
                Id::new("copy-command"),
                "Copy Git comparison command",
                Icon::Copy,
                false,
            ) {
                ui.clipboard_set(&format!(
                    "git diff --no-renames --no-ext-diff --no-textconv {base}..{}",
                    trees.head
                ));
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

fn metadata(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    commit: &Commit,
    message_open: &mut bool,
    sha_copy: &mut ShaCopy,
    clipboard: &mut FeedClipboard,
) {
    ui.container(Id::new("commit-info"), &column(), |ui| {
        commit_heading(ui, styles, commit, sha_copy, clipboard);
        let message = commit.message.trim();
        if !message.is_empty() {
            if message.len() <= 140 && !message.contains('\n') {
                text(ui, styles, "message", message, Type::UI, role::TEXT_2, true);
            } else {
                if button(
                    ui,
                    styles,
                    Some(marks),
                    Id::new("message-open"),
                    Button::new(Kind::Ghost, "Commit message")
                        .on(*message_open)
                        .menu(),
                ) {
                    *message_open = !*message_open;
                }
                if *message_open {
                    ui.scroll(
                        Id::new("message"),
                        &Style::column().size(Sizing::GROW, Sizing::Fixed(84.0)),
                        |ui| text(ui, styles, "body", message, Type::UI, role::TEXT_2, true),
                    );
                }
            }
        }
    });
    rule(ui, "metadata-edge", false);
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

fn walk(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    rv: &mut Review,
    clipboard: &mut FeedClipboard,
) -> Option<OpenCommit> {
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
                id: rv.walk.commits[rv.walk.selected].id.clone(),
                file: rv
                    .patch
                    .files
                    .as_ref()
                    .and_then(|files| files.get(rv.patch.selected))
                    .map(|file| file.path.clone()),
                split: rv.patch.split,
            });
        }
    });
    rule(ui, "walk-edge", false);
    rv.sync_patch();
    if let Some(commit) = rv.walk.commits.get(rv.walk.selected) {
        metadata(
            ui,
            styles,
            marks,
            commit,
            &mut rv.message_open,
            &mut rv.sha_copy,
            clipboard,
        );
    }
    open
}

#[allow(clippy::too_many_lines)] // commit list and its inspector share the row selection
fn history(
    ui: &mut Ui,
    styles: &Styles,
    rv: &mut Review,
    width: f32,
    clipboard: &mut FeedClipboard,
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
                    let commit = &rv.history.commits[index];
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
        if wide && let Some(commit) = rv.history.commits.get(rv.history.selected) {
            rule(ui, "inspector-edge", true);
            let side = Style::column().size(Sizing::Fixed(304.0), Sizing::GROW);
            ui.container(Id::new("inspector"), &side, |ui| {
                let group = column();
                ui.container(Id::new("selection"), &group, |ui| {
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
                    commit_shas(ui, styles, &mut rv.sha_copy, clipboard, commit);
                    let message = commit.message.trim();
                    if !message.is_empty() {
                        if message.len() > 160 || message.contains('\n') {
                            ui.scroll(
                                Id::new("message-scroll"),
                                &Style::column().size(Sizing::GROW, Sizing::Fixed(96.0)),
                                |ui| {
                                    text(
                                        ui,
                                        styles,
                                        "message",
                                        message,
                                        Type::UI,
                                        role::TEXT_2,
                                        true,
                                    );
                                },
                            );
                        } else {
                            text(ui, styles, "message", message, Type::UI, role::TEXT_2, true);
                        }
                    }
                    if button(
                        ui,
                        styles,
                        None,
                        Id::new("pin"),
                        Button::new(Kind::Primary, "Open as tab"),
                    ) {
                        open = Some(OpenCommit {
                            id: commit.id.clone(),
                            file: None,
                            split: false,
                        });
                    }
                });
                rule(ui, "inspector-files-edge", false);
                if let Some(files) = &rv.patch.files {
                    ui.container(Id::new("changed"), &bar(), |ui| {
                        file_total(ui, styles, files.len(), rv.patch.totals);
                    });
                    if let Some((index, _)) =
                        file_list(ui, styles, "inspector-files", files, None, Sizing::GROW)
                    {
                        open = Some(OpenCommit {
                            id: commit.id.clone(),
                            file: Some(files[index].path.clone()),
                            split: false,
                        });
                    }
                }
            });
        }
    });
    if let Some(picked) = picked {
        rv.history.selected = picked;
        rv.sync_patch();
        ui.request_frame();
    }
    open
}

fn commit_line(commit: &Commit, suffix: &str) -> String {
    let mut line = format!("{} · {}", commit.author, date(commit));
    if !suffix.is_empty() {
        line.push_str(" · ");
        line.push_str(suffix);
    }
    line
}

#[allow(clippy::too_many_lines)] // one responsive declaration for the file rail and patch
fn patch(
    ui: &mut Ui,
    styles: &Styles,
    rv: &mut Review,
    width: f32,
    rail: bool,
    clipboard: &mut FeedClipboard,
) {
    let Some(files) = &rv.patch.files else {
        if rv.error.is_none() {
            state(ui, styles, "Loading changed files…");
        }
        return;
    };
    if files.is_empty() {
        state(ui, styles, "No files changed.");
        return;
    }
    if !rail {
        stack(ui, styles, rv, width, clipboard);
        return;
    }
    let wide = width >= WIDE;
    let show_list = wide || !rv.patch.detail;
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
                    ui.container(Id::new("files-title"), &bar(), |ui| {
                        file_total(ui, styles, files.len(), rv.patch.totals);
                    });
                    rule(ui, "list-edge", false);
                    if let Some((index, _)) = file_list(
                        ui,
                        styles,
                        "file-list",
                        files,
                        wide.then_some(rv.patch.selected),
                        Sizing::GROW,
                    ) {
                        picked = Some(index);
                    }
                },
            );
        }
        if wide {
            rule(ui, "files-edge", true);
        }
        if wide || !show_list {
            let can_split = width - if wide { RAIL } else { 0.0 } >= SPLIT;
            let mut back = false;
            let file = &files[rv.patch.selected];
            ui.container(
                Id::new("diff-area"),
                &Style::column().size(Sizing::GROW, Sizing::GROW),
                |ui| {
                    ui.container(Id::new("diff-actions"), &bar(), |ui| {
                        if !wide {
                            back = button(
                                ui,
                                styles,
                                None,
                                Id::new("back"),
                                Button::new(Kind::Ghost, "‹ Files"),
                            );
                        }
                        spacer(ui);
                        diff_format(ui, styles, &mut rv.patch.split, can_split);
                    });
                    rule(ui, "actions-edge", false);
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
                    } else if let Some(patch) = rv.patch.answer.as_ref() {
                        if patch.unreadable {
                            state(
                                ui,
                                styles,
                                "The file contents are not UTF-8. Preview unavailable.",
                            );
                        } else if patch.empty {
                            if file.mode.is_none() {
                                let message = super::diff::empty_message(file);
                                state(ui, styles, message);
                            }
                        } else {
                            let split = can_split && rv.patch.split;
                            if rv.diff_dirty || rv.drawn_split != split {
                                rv.diff.show(ui, patch, split);
                                rv.diff_dirty = false;
                                rv.drawn_split = split;
                            }
                            diff_body(ui, styles, &mut rv.diff, split, clipboard);
                        }
                    } else if rv.error.is_none() {
                        state(ui, styles, "Loading diff…");
                    }
                },
            );
            if back {
                rv.patch.detail = false;
                ui.request_frame();
            }
        }
    });
    if let Some(index) = picked {
        rv.pick_file(index);
        ui.request_frame();
    }
}

fn stack(ui: &mut Ui, styles: &Styles, rv: &mut Review, width: f32, clipboard: &mut FeedClipboard) {
    let can_split = width >= SPLIT;
    let picked = stack_controls(ui, styles, rv, can_split, None);
    let Some(files) = &rv.patch.files else { return };
    let split = can_split && rv.patch.split;
    if rv.diff_dirty || rv.drawn_split != split {
        let reset = std::mem::take(&mut rv.reset_diff);
        let changed_format = rv.drawn_split != split;
        if changed_format && !reset && rv.patch.jump.is_none() {
            rv.patch.jump = rv.diff.leading_file();
        }
        rv.diff
            .show_stack(files, &rv.patch.patches, split, reset || changed_format);
        if reset || changed_format {
            ui.request_frame();
        }
        rv.diff_dirty = false;
        rv.drawn_split = split;
    }
    if let Some((index, _)) = picked {
        rv.patch.file_picker = false;
        rv.pick_file(index);
        ui.request_frame();
    }
    if let Some(index) = rv.patch.jump
        && rv.diff.reveal(ui, index)
    {
        rv.patch.jump = None;
    }
    diff_body(ui, styles, &mut rv.diff, split, clipboard);
}

pub(super) fn stack_controls(
    ui: &mut Ui,
    styles: &Styles,
    rv: &mut Review,
    can_split: bool,
    picker_width: Option<f32>,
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
        if let Some(width) = picker_width
            && rv.patch.file_picker
        {
            let panel = Popup::MENU.panel().width(Sizing::Fixed(width.min(360.0)));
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
    if picker_width.is_none() && rv.patch.file_picker {
        picked = file_list(
            ui,
            styles,
            "jump-files",
            files,
            Some(rv.patch.selected),
            Sizing::Fixed(132.0),
        );
        rule(ui, "jump-edge", false);
    }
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

fn diff_body(
    ui: &mut Ui,
    styles: &Styles,
    diff: &mut super::diff::Diff,
    split: bool,
    clipboard: &mut FeedClipboard,
) {
    split_labels(ui, styles, split);
    let response = diff.view.declare(ui);
    if let Some((order, text)) = response.selection_copy {
        clipboard.offer(order, FeedCopy::Text(text));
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
        skipped_rows(ui, "before", rows.start, height::LIST);
        for index in rows.clone() {
            if file_row(ui, styles, &files[index], index, selected == Some(index))
                && let Some(order) = ui.last_click_order(ui.scoped(file_id(index)))
            {
                pick = Some((index, order));
            }
        }
        skipped_rows(ui, "after", files.len() - rows.end, height::LIST);
    });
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
