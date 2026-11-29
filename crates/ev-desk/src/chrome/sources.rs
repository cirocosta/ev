//! Home's local draft of named, copied session sources.

use ev_draw::color::Paint;
use ev_draw::geom::Point;
use ev_host::{Event, Key, KeyState};
use ev_protocol::VolumeInput;
use ev_ui::{Align, Anchor, Edges, Id, Role, Side, Sizing, Style, Submit, TextFieldState, Ui};

use super::{composer, controls, popup};
use crate::mention::{self, Mention};
use crate::theme::{Styles, radius, role, space};

const PENDING: &str = "Apply or cancel the source edit before starting.";
const FOLDER: Id = Id::new("folder");
const SOURCE_TYPE: Id = Id::new("type");
const URL: Id = Id::new("url");
const BRANCH: Id = Id::new("branch");
const COMMIT: Id = Id::new("commit");
const BATCH: Id = Id::new("source-lines");
const NAME_ERROR: &str = "Invalid folder name. Use 1–64 letters, digits, dots, underscores or hyphens, starting with a letter or digit.";

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Kind {
    #[default]
    Git,
    Pull,
    Jira,
}

impl Kind {
    const ALL: [Self; 3] = [Self::Git, Self::Pull, Self::Jira];

    fn label(self) -> &'static str {
        match self {
            Self::Git => "Git repository",
            Self::Pull => "GitHub pull request",
            Self::Jira => "Jira ticket",
        }
    }

    fn url_label(self) -> &'static str {
        match self {
            Self::Git => "Git URL",
            Self::Pull => "Pull request URL",
            Self::Jira => "Jira ticket URL",
        }
    }

    fn from_input(input: &VolumeInput) -> Self {
        if !input.pull_request.is_empty() {
            Self::Pull
        } else if !input.jira.is_empty() {
            Self::Jira
        } else {
            Self::Git
        }
    }
}

#[derive(Default)]
struct Form {
    name: TextFieldState,
    kind: Kind,
    url: TextFieldState,
    branch: TextFieldState,
    commit: TextFieldState,
    /// The accepted row being replaced, if any.
    row: Option<usize>,
    advanced: bool,
    menu: bool,
}

impl Form {
    fn from_input(row: usize, input: &VolumeInput) -> Self {
        let kind = Kind::from_input(input);
        let mut form = Self {
            kind,
            row: Some(row),
            advanced: !input.commit.is_empty(),
            ..Self::default()
        };
        form.name.set_text(&input.name);
        form.url.set_text(match kind {
            Kind::Git => &input.repository,
            Kind::Pull => &input.pull_request,
            Kind::Jira => &input.jira,
        });
        form.branch.set_text(&input.branch);
        form.commit.set_text(&input.commit);
        form
    }

    fn line(&self) -> Result<String, (&'static str, Id)> {
        let name = self.name.text().trim();
        let url = self.url.text().trim();
        if !ev_protocol::valid_input_name(name, false) {
            return Err((NAME_ERROR, FOLDER));
        }
        if url.is_empty() {
            return Err(("Enter a source URL.", URL));
        }
        let line = match self.kind {
            Kind::Git => {
                if url.contains('#')
                    || (!url.starts_with('/') && url.chars().any(char::is_whitespace))
                {
                    return Err(("Enter a Git URL without a branch or commit suffix.", URL));
                }
                let branch = self.branch.text().trim();
                if branch.is_empty()
                    || branch.contains('#')
                    || branch.chars().any(char::is_whitespace)
                {
                    return Err(("Enter a Git branch without spaces or #.", BRANCH));
                }
                let commit = self.commit.text().trim();
                if commit.is_empty() {
                    format!("{name}=git:{url}#{branch}")
                } else {
                    if !ev_protocol::is_lower_hex(commit, 40) {
                        return Err((
                            "Enter a full 40-character lowercase hexadecimal Git commit.",
                            COMMIT,
                        ));
                    }
                    format!("{name}=git:{url}#{branch}#{commit}")
                }
            }
            Kind::Pull => format!("{name}=github-pr:{url}"),
            Kind::Jira => format!("{name}=jira:{url}"),
        };
        VolumeInput::parse(&line).map_err(|_| match self.kind {
            Kind::Git => ("Enter a Git URL and a branch.", URL),
            Kind::Pull => ("Enter an HTTPS GitHub pull request URL.", URL),
            Kind::Jira => ("Enter an HTTPS Jira browse URL.", URL),
        })?;
        Ok(line)
    }
}

struct Row {
    /// Byte range of the trimmed line in the accepted text.
    line: std::ops::Range<usize>,
    name: String,
    edit: String,
    remove: String,
}

#[derive(Default)]
pub(crate) struct Draft {
    text: String,
    // presentation index; requests always read the accepted text
    rows: Vec<Row>,
    summary: String,
    revision: u64,
    form: Form,
    batch: Option<TextFieldState>,
    pending: bool,
    open: bool,
    error: Option<String>,
    focus: Option<Id>,
}

impl Draft {
    pub fn restore(&mut self, text: &str) {
        *self = Self::default();
        self.accept(text.to_owned());
    }

    fn accept(&mut self, text: String) {
        if self.text != text {
            self.text = text;
            self.revision += 1;
            self.rows.clear();
            let mut offset = 0;
            for raw in self.text.split_inclusive('\n') {
                let trimmed = raw.trim();
                if let Some((name, _)) = trimmed.split_once('=') {
                    let from = offset + raw.len() - raw.trim_start().len();
                    self.rows.push(Row {
                        line: from..from + trimmed.len(),
                        edit: format!("Edit {name}"),
                        remove: format!("Remove {name}"),
                        name: name.to_owned(),
                    });
                }
                offset += raw.len();
            }
            self.summary = format!("Sources ({})", self.rows.len());
        }
        self.cancel();
    }

    fn cancel(&mut self) {
        self.form = Form::default();
        self.batch = None;
        self.pending = false;
        self.error = None;
    }

    pub fn dismiss(&mut self) -> bool {
        let was_open = self.open;
        self.hide();
        was_open
    }

    pub fn hide(&mut self) {
        self.open = false;
        self.form.menu = false;
        self.focus = None;
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn has_lines(&self) -> bool {
        !self.rows.is_empty()
    }

    pub fn pending(&self) -> bool {
        self.pending
    }

    pub fn refuse(&mut self, error: String) {
        self.error = Some(error);
        self.open = true;
        self.focus = Some(if self.batch.is_some() { BATCH } else { FOLDER });
    }

    pub fn inputs(&self, mentions: &[Mention]) -> Result<Vec<VolumeInput>, String> {
        if self.pending {
            return Err(PENDING.to_owned());
        }
        inputs(&self.text, mentions)
    }

    fn apply_form(&mut self, mentions: &[Mention]) -> Result<(), (String, Id)> {
        let line = self
            .form
            .line()
            .map_err(|(error, field)| (error.to_owned(), field))?;
        let mut text = self.text.clone();
        if let Some(row) = self.form.row {
            // Preserve even the edited row's spelling if its inputs did not change.
            let accepted = &self.rows[row];
            if VolumeInput::parse(&line) != VolumeInput::parse(&self.text[accepted.line.clone()]) {
                text.replace_range(accepted.line.clone(), &line);
            }
        } else {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&line);
        }
        inputs(&text, mentions).map_err(|error| (error, FOLDER))?;
        self.accept(text);
        Ok(())
    }

    fn remove(&mut self, row: usize) {
        let line = &self.rows[row].line;
        let start = self.text[..line.start].rfind('\n').map_or(0, |at| at + 1);
        let end = self.text[line.end..]
            .find('\n')
            .map_or(self.text.len(), |at| line.end + at + 1);
        let mut text = self.text.clone();
        text.replace_range(start..end, "");
        self.accept(text);
    }
}

/// The shorthand is first; the rest keep their line order.
fn inputs(text: &str, mentions: &[Mention]) -> Result<Vec<VolumeInput>, String> {
    let mut inputs = Vec::new();
    let mut directory = false;
    for mention in mentions {
        match mention {
            Mention::Repository(spec) => inputs.push(
                mention::repository_input(spec)
                    .ok_or_else(|| "Invalid GitHub repository mention".to_owned())?,
            ),
            Mention::Directory(_) => directory = true,
            _ => {}
        }
    }
    if directory && (!text.trim().is_empty() || !inputs.is_empty()) {
        return Err(if text.trim().is_empty() {
            mention::REPO_OR_DIRECTORY.to_owned()
        } else {
            "Remove the in-place directory or clear Sources before starting.".to_owned()
        });
    }
    for (at, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let row = at + 1;
        let (name, source) = line
            .split_once('=')
            .ok_or_else(|| format!("Line {row}: use NAME=SOURCE."))?;
        if !ev_protocol::valid_input_name(name, false) {
            return Err(format!("Line {row}: {NAME_ERROR}"));
        }
        if inputs.iter().any(|input| input.name == name) {
            return Err(format!("Line {row}: duplicate source name {name}."));
        }
        let expected = if source.starts_with("git:") {
            "git:ENDPOINT#BRANCH[#COMMIT]"
        } else if source.starts_with("github-pr:") {
            "github-pr:https://HOST/OWNER/REPO/pull/NUMBER"
        } else if source.starts_with("jira:") {
            "jira:https://SITE/browse/KEY"
        } else {
            return Err(format!("Line {row}: use git:, github-pr: or jira:."));
        };
        // Protocol parser errors may quote the locator, including credentials.
        let input =
            VolumeInput::parse(line).map_err(|_| format!("Line {row}: expected {expected}."))?;
        inputs.push(input);
    }
    Ok(inputs)
}

/// The source editor stays in Home's scrollable context, above the prompt.
pub(crate) fn show(
    ui: &mut Ui,
    styles: &Styles,
    draft: &mut Draft,
    mentions: &[Mention],
    locked: bool,
    message_focus: &mut bool,
) {
    let id = Id::new("sources");
    // Cap the reading measure before using the previous layout's width.
    let wide = ui.rect(id).is_some_and(|r| r.w >= 560.0);
    let column = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S4);
    ui.container(id, &column, |ui| {
        let toggle = Id::new("toggle");
        let label = if draft.has_lines() {
            draft.summary.as_str()
        } else {
            "Add sources"
        };
        let escaped = draft.open && !locked && escape(ui, toggle);
        if outline(
            ui,
            styles,
            toggle,
            label,
            if draft.open { "▴" } else { "▾" },
            locked,
        ) {
            if draft.open {
                draft.hide();
                *message_focus = true;
            } else {
                draft.open = true;
                draft.focus = Some(if draft.batch.is_some() { BATCH } else { FOLDER });
            }
            ui.request_frame();
        }
        if locked {
            return;
        }
        if !draft.open {
            if draft.pending() {
                ui.label(
                    Id::new("pending"),
                    "Unapplied source edit",
                    &styles.small,
                    true,
                );
            }
            return;
        }
        let panel = column
            .padding(Edges::all(space::S8))
            .gap(space::S8)
            .radius(radius::CONTROL)
            .border(controls::EDGE, Paint::indexed(role::LINE));
        let mut close = escaped;
        ui.container(Id::new("panel"), &panel, |ui| {
            close |= editor(ui, styles, draft, mentions, wide);
        });
        if close {
            draft.hide();
            *message_focus = true;
            ui.request_frame();
        }
    });
}

fn escape(ui: &Ui, id: Id) -> bool {
    key_at(ui, id, Key::Escape)
}

fn key_at(ui: &Ui, id: Id, key: Key) -> bool {
    let id = ui.scoped(id);
    ui.events().any(|e| {
        !e.consumed()
            && e.target == Some(id)
            && matches!(&e.event, Event::Key(k) if k.state == KeyState::Down && k.key == key)
            && {
                e.consume();
                true
            }
    })
}

fn outline(ui: &mut Ui, styles: &Styles, id: Id, label: &str, arrow: &str, locked: bool) -> bool {
    // a quiet word in the card: sources are mostly typed into the box,
    // and this form is for what a reference cannot say
    let style = Style::row()
        .padding(Edges::xy(space::S4, space::S2))
        .gap(space::S4)
        .radius(radius::CONTROL)
        .align(Align::Start, Align::Center);
    let quiet = ev_draw::text::TextStyle {
        paint: Paint::indexed(role::TEXT_3),
        ..styles.small
    };
    let draw = |ui: &mut Ui| {
        ui.label(Id::new("text"), label, &quiet, false);
        ui.label(Id::new("arrow"), arrow, &quiet, false);
    };
    if locked {
        ui.group(id, Role::Button, label, &style, draw);
        false
    } else {
        ui.clickable(id, Role::Button, label, &style, |ui, _| draw(ui))
            .clicked()
    }
}

// Actions are applied after painting the editor; an accepted row edit never
// uses an index from a list that changed during this declaration.
#[allow(clippy::too_many_lines)]
fn editor(
    ui: &mut Ui,
    styles: &Styles,
    draft: &mut Draft,
    mentions: &[Mention],
    wide: bool,
) -> bool {
    let mut escaped = false;
    let mut apply;
    let mut changed;
    let mut cancel = false;
    let actions = Style::row()
        .gap(space::S4)
        .align(Align::Start, Align::Center);
    let mut to_batch = false;
    if let Some(batch) = &mut draft.batch {
        let mut style = field_style(ui, styles);
        style.single_line = false;
        style.min_lines = 2;
        style.max_lines = 4;
        style.submit = Submit::CmdEnter;
        focus(ui, &mut draft.focus, BATCH);
        let out = ui.text_field(BATCH, batch, "One named source per line", &style);
        changed = out.changed;
        escaped |= out.escaped;
        for (id, syntax) in [
            ("git", "NAME=git:URL#BRANCH[#COMMIT]"),
            ("pr", "NAME=github-pr:https://HOST/OWNER/REPO/pull/NUMBER"),
            ("jira", "NAME=jira:https://SITE/browse/KEY"),
        ] {
            ui.label(Id::new(id), syntax, &styles.small, true);
        }
        apply = out.submitted;
        ui.container(Id::new("actions"), &actions, |ui| {
            apply |= action(ui, styles, "apply", "Apply batch", &mut escaped);
            cancel = action(ui, styles, "cancel", "Cancel", &mut escaped);
        });
    } else {
        let out = form_fields(ui, styles, &mut draft.form, &mut draft.focus, wide);
        escaped |= out.escaped;
        changed = out.changed;
        apply = out.submitted;
        let label = if draft.form.row.is_some() {
            "Save source"
        } else {
            "Add source"
        };
        ui.container(Id::new("actions"), &actions, |ui| {
            apply |= action(ui, styles, "apply", label, &mut escaped);
            let advanced = Id::new("advanced");
            escaped |= escape(ui, advanced);
            if outline(
                ui,
                styles,
                advanced,
                "Advanced",
                if draft.form.advanced { "▴" } else { "▾" },
                false,
            ) {
                draft.form.advanced = !draft.form.advanced;
                ui.request_frame();
            }
            if draft.pending || changed || draft.error.is_some() {
                cancel = action(ui, styles, "cancel", "Cancel", &mut escaped);
            }
        });
        if draft.form.advanced {
            if draft.form.kind == Kind::Git {
                let out = field(
                    ui,
                    styles,
                    &mut draft.focus,
                    COMMIT,
                    "Git commit (optional)",
                    &mut draft.form.commit,
                );
                escaped |= out.escaped;
                changed |= out.changed;
                apply |= out.submitted;
            }
            if !draft.pending && !changed {
                to_batch = action(ui, styles, "batch", "Edit batch", &mut escaped);
            }
        }
    }
    if changed {
        draft.pending = true;
        draft.error = None;
        ui.request_frame();
    }
    if let Some(error) = &draft.error {
        ui.label(Id::new("error"), error, &styles.error, true);
    }
    let mut edit = None;
    let mut remove = None;
    for (at, row) in draft.rows.iter().enumerate() {
        let layout = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S4)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("accepted").with(at as u64), &layout, |ui| {
            let name = Style::row().size(Sizing::GROW, Sizing::FIT);
            ui.container(Id::new("name-box"), &name, |ui| {
                ui.label_truncated(Id::new("name"), &row.name, &styles.small);
            });
            if draft.pending || draft.batch.is_some() {
                return;
            }
            for (id, label, name, target) in [
                ("edit", "Edit", row.edit.as_str(), &mut edit),
                ("remove", "Remove", row.remove.as_str(), &mut remove),
            ] {
                let id = Id::new(id);
                escaped |= escape(ui, id);
                let style = Style::row()
                    .padding(Edges::xy(space::S8, space::S4))
                    .radius(radius::CONTROL);
                if ui
                    .clickable(id, Role::Button, name, &style, |ui, _| {
                        ui.label(Id::new("text"), label, &styles.small, false);
                    })
                    .clicked()
                {
                    *target = Some(at);
                }
            }
        });
    }
    if escaped {
        return true;
    }
    if cancel {
        draft.cancel();
        draft.focus = Some(FOLDER);
    } else if apply {
        let result = if let Some(batch) = &draft.batch {
            let text = batch.text();
            match inputs(text, mentions) {
                Ok(_) => {
                    draft.accept(text.to_owned());
                    Ok(())
                }
                Err(error) => Err((error, BATCH)),
            }
        } else {
            draft.apply_form(mentions)
        };
        match result {
            Ok(()) => draft.focus = Some(FOLDER),
            Err((error, field)) => {
                draft.error = Some(error);
                draft.pending = true;
                if field == COMMIT {
                    draft.form.advanced = true;
                }
                draft.focus = Some(field);
            }
        }
    } else if to_batch {
        let mut batch = TextFieldState::default();
        batch.set_text(&draft.text);
        draft.batch = Some(batch);
        draft.focus = Some(BATCH);
    } else if let Some(row) = edit {
        let input =
            VolumeInput::parse(&draft.text[draft.rows[row].line.clone()]).expect("accepted source");
        draft.form = Form::from_input(row, &input);
        draft.pending = true;
        draft.focus = Some(FOLDER);
    } else if let Some(row) = remove {
        draft.remove(row);
        draft.focus = Some(FOLDER);
    } else {
        return false;
    }
    ui.request_frame();
    false
}

fn action(ui: &mut Ui, styles: &Styles, id: &'static str, label: &str, escaped: &mut bool) -> bool {
    let id = Id::new(id);
    *escaped |= escape(ui, id);
    controls::text_button(
        ui,
        id,
        label,
        &styles.small,
        Edges::xy(space::S8, space::S4),
        true,
    )
}

#[derive(Clone, Copy, Default)]
struct FieldOut {
    changed: bool,
    submitted: bool,
    escaped: bool,
}

impl FieldOut {
    fn take(&mut self, other: Self) {
        self.changed |= other.changed;
        self.submitted |= other.submitted;
        self.escaped |= other.escaped;
    }
}

fn form_fields(
    ui: &mut Ui,
    styles: &Styles,
    form: &mut Form,
    pending_focus: &mut Option<Id>,
    wide: bool,
) -> FieldOut {
    let mut out = FieldOut::default();
    let mut layout = if wide { Style::row() } else { Style::column() };
    layout = layout.size(Sizing::GROW, Sizing::FIT).gap(space::S8);
    ui.container(Id::new("fields"), &layout, |ui| {
        out.take(field(
            ui,
            styles,
            pending_focus,
            FOLDER,
            "Folder name",
            &mut form.name,
        ));
        out.take(source_type(ui, styles, form));
        out.take(field(
            ui,
            styles,
            pending_focus,
            URL,
            form.kind.url_label(),
            &mut form.url,
        ));
        if form.kind == Kind::Git {
            out.take(field(
                ui,
                styles,
                pending_focus,
                BRANCH,
                "Branch",
                &mut form.branch,
            ));
        }
    });
    out
}

fn field_style(ui: &Ui, styles: &Styles) -> ev_ui::TextFieldStyle {
    let mut style = composer::field_style(ui);
    style.text = styles.small;
    style.placeholder = styles.small;
    style.radius = radius::CONTROL;
    style.padding = Edges::xy(space::S8, space::S4);
    style.single_line = true;
    style.max_lines = 1;
    style
}

fn focus(ui: &mut Ui, pending: &mut Option<Id>, id: Id) {
    if *pending == Some(id) && ui.focus_requests_allowed() {
        *pending = None;
        ui.focus(id);
    }
}

fn field(
    ui: &mut Ui,
    styles: &Styles,
    pending_focus: &mut Option<Id>,
    id: Id,
    label: &str,
    state: &mut TextFieldState,
) -> FieldOut {
    let mut out = FieldOut::default();
    ui.container(
        id,
        &Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S4),
        |ui| {
            ui.label(Id::new("label"), label, &styles.small, false);
            let field = Id::new("field");
            if *pending_focus == Some(id) && ui.focus_requests_allowed() {
                *pending_focus = None;
                ui.focus(field);
            }
            let edited = ui.text_field(field, state, label, &field_style(ui, styles));
            out = FieldOut {
                changed: edited.changed,
                submitted: edited.submitted,
                escaped: edited.escaped,
            };
        },
    );
    out
}

fn source_type(ui: &mut Ui, styles: &Styles, form: &mut Form) -> FieldOut {
    let mut out = FieldOut::default();
    let layout = Style::column().gap(space::S4);
    ui.container(SOURCE_TYPE, &layout, |ui| {
        ui.label(Id::new("label"), "Source type", &styles.small, false);
        let trigger = Id::new("select");
        out.escaped = escape(ui, trigger);
        let pressed = outline(ui, styles, trigger, form.kind.label(), "▾", false);
        let down = key_at(ui, trigger, Key::Down);
        if pressed || down {
            form.menu = down || !form.menu;
            ui.request_frame();
        } else if form.menu && ui.pressed_outside(trigger) {
            form.menu = false;
            ui.request_frame();
        }
        if !form.menu || out.escaped {
            return;
        }
        let panel = popup::Popup::MENU
            .panel()
            .size(Sizing::fit(180.0, f32::INFINITY), Sizing::FIT);
        let anchor = Anchor::Node {
            id: trigger,
            side: Side::Below,
            align: Align::Start,
            offset: Point::new(0.0, space::S4),
        };
        let mut picked = None;
        let mut menu_focused = false;
        ui.floating(Id::new("menu"), anchor, &panel, |ui| {
            for (at, kind) in Kind::ALL.into_iter().enumerate() {
                let id = Id::new("option").with(at as u64);
                menu_focused |= ui.focused() == Some(ui.scoped(id));
                if (pressed || down) && kind == form.kind {
                    ui.focus(id);
                }
                out.escaped |= escape(ui, id);
                if key_at(ui, id, Key::Down) {
                    ui.focus(Id::new("option").with(((at + 1) % Kind::ALL.len()) as u64));
                } else if key_at(ui, id, Key::Up) {
                    ui.focus(
                        Id::new("option")
                            .with(((at + Kind::ALL.len() - 1) % Kind::ALL.len()) as u64),
                    );
                }
                let mut item = popup::Item::new(kind.label());
                item.checked = kind == form.kind;
                if popup::item(ui, styles, &popup::Popup::MENU, id, item) {
                    picked = Some(kind);
                }
            }
        });
        if let Some(kind) = picked {
            out.changed = form.kind != kind;
            form.kind = kind;
            form.menu = false;
            ui.focus(trigger);
            ui.request_frame();
        } else if !pressed && !down && !menu_focused && ui.focused() != Some(ui.scoped(trigger)) {
            form.menu = false;
            ui.request_frame();
        }
    });
    out
}
