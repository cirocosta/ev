//! A synthetic take on Home's new-session page, for the showcase: one
//! composer card whose `@` tokens are read as they are typed. Real
//! widgets, local state, no requests.
//!
//! The grammar of a token, after `@`:
//!
//! ```text
//! [name=]git:URL[#branch[#commit]]   any Git URL: https, ssh, or a path
//! [name=]gh:OWNER/REPO[#branch]      a GitHub repository (alias repo:)
//! [name=]gh-pr:OWNER/REPO#N          a GitHub pull request, or its URL
//! [name=]jira:KEY-N                  a Jira ticket, or its browse URL
//! dir:PATH  project:NAME  machine:NAME   where the session runs
//! ```
//!
//! While the caret is in a token, a strip under the message says what
//! it means, what it still needs, or why it cannot be read. A finished
//! token (a space after it) that reads leaves the text as a chip.

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, TextFieldState, Ui};

use super::controls::{Button, IconButton, Kind as ButtonKind, button, icon_button};
use super::refs::{self, Kind, Refs, Source, tint};
use crate::icons::{self, Icon, Mark};
use crate::theme::{Styles, Type, height, icon, ink, radius, role, scale, space};

const MODELS: [&str; 3] = ["gpt-6.2-sol", "gpt-6.2-terra", "claude-opus-5-5"];
const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const ACCESS: [&str; 3] = ["Ask first", "Workspace write", "Full access"];
/// One scene's local draft: the message, its pills, and the stand-ins
/// for the settings and places a real Home has.
struct Draft {
    /// Where the session runs: the machine, the project or directory.
    chips: Vec<Source>,
    message: TextFieldState,
    refs: Refs,
    model: usize,
    effort: usize,
    access: usize,
    focus: bool,
    /// What Start would send, once pressed.
    notice: Option<String>,
}

impl Draft {
    fn new(text: &str) -> Self {
        let mut message = TextFieldState::default();
        message.set_text(text);
        message.select(text.len(), text.len());
        let mut draft = Self {
            chips: vec![
                Source::new(Kind::Machine, "local", "this Mac", ""),
                Source::new(Kind::Project, "ev", "~/dev/cirocosta/ev", ""),
            ],
            message,
            refs: Refs::default(),
            model: 0,
            effort: 1,
            access: 2,
            focus: true,
            notice: None,
        };
        draft.refs.reset(&draft.message);
        draft.lift(0..text.len());
        draft
    }

    /// The projects' names, which a source's folder may not take.
    fn projects(&self) -> Vec<String> {
        self.places()
            .into_iter()
            .filter(|c| c.kind == Kind::Project)
            .map(|c| c.name)
            .collect()
    }

    fn lift(&mut self, region: std::ops::Range<usize>) -> bool {
        let projects = self.projects();
        let taken = |name: &str| projects.iter().any(|p| p == name);
        self.refs.lift(&mut self.message, region, &taken)
    }

    /// Where the session runs: the base chips, each replaced by the place
    /// pills of its kind in reading order, so the last one written wins.
    /// Derived from the text alone, undo and paste move it with the words.
    fn places(&self) -> Vec<Source> {
        let mut places = self.chips.clone();
        for pill in self.refs.pills.iter().filter(|p| p.source.kind.is_place()) {
            let kind = pill.source.kind;
            let same = |c: &Source| {
                c.kind == kind
                    || matches!(
                        (c.kind, kind),
                        (Kind::Project, Kind::Directory) | (Kind::Directory, Kind::Project)
                    )
            };
            match places.iter().position(same) {
                Some(at) => places[at] = pill.source.clone(),
                None => places.insert(1.min(places.len()), pill.source.clone()),
            }
        }
        places
    }

    /// Starts a token for a place where the caret is: clicking a chip.
    fn retype(&mut self, prefix: &str) {
        let caret = self.message.selection().1;
        let text = self.message.text();
        let pad = caret > 0 && !text[..caret].ends_with(char::is_whitespace);
        self.message
            .insert(&format!("{}@{prefix}", if pad { " " } else { "" }));
        self.focus = true;
    }

    /// What Start sends: the message with its pills, and the places.
    fn summary(&self) -> String {
        let mut sources: Vec<String> = Vec::new();
        for pill in self.refs.pills.iter().filter(|p| !p.source.kind.is_place()) {
            let line = format!("./{} \u{2190} {}", pill.source.name, pill.source.detail);
            if !sources.contains(&line) {
                sources.push(line);
            }
        }
        let places: Vec<String> = self.places().into_iter().map(|c| c.name).collect();
        format!(
            "on {} with {} source{}: {}",
            places.join(" in "),
            sources.len(),
            if sources.len() == 1 { "" } else { "s" },
            if sources.is_empty() {
                "none".into()
            } else {
                sources.join(", ")
            }
        )
    }
}

/// The scenes the showcase steps through, each with its draft's text.
const SCENES: [(&str, &str); 10] = [
    ("Prefixes", "Fix the flaky desk test from @"),
    ("Typing", "Review @gh-pr:cirocosta/ev#"),
    ("PR", "Review @gh-pr:cirocosta/ev#123"),
    (
        "SSH",
        "Port the glyph cache from @fonts=git:git@github.com:cirocosta/ev-fonts#v2",
    ),
    ("Jira", "Implement @jira:EV-212"),
    ("Mistake", "Review @gh-pr:cirocosta/ev#tip"),
    ("Attached", "Review @gh-pr:cirocosta/ev#123 "),
    (
        "Sentence",
        "In the repository @gh:cirocosta/ev find the issue that @jira:EV-212 describes and \
         fix it the way @gh-pr:cirocosta/ev#4127 started",
    ),
    ("Broken", "Review @gh-pr:cirocosta/ev#tip and ship it"),
    (
        "Editing",
        "Port the cache from @cirocosta/ev-fonts and ship it",
    ),
];

/// The scenes' drafts and which one shows.
pub(crate) struct Lab {
    pub(crate) variant: usize,
    drafts: Vec<Draft>,
}

impl Lab {
    pub(crate) fn new() -> Self {
        let mut drafts: Vec<Draft> = SCENES.iter().map(|(_, text)| Draft::new(text)).collect();
        // the editing scene shows its pill's editor open
        if let Some(draft) = drafts.get_mut(9)
            && let Some(id) = draft.refs.pills.first().map(|p| p.id)
        {
            draft.refs.open_pill(id);
        }
        Self { variant: 0, drafts }
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>) {
        let page = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S16)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("home-lab"), &page, |ui| {
            let labels = SCENES.map(|(name, _)| name);
            if let Some(at) =
                super::controls::segmented(ui, styles, Id::new("scenes"), &labels, self.variant)
            {
                self.variant = at;
                self.drafts[at].focus = true;
            }
            let note = Style::row()
                .size(Sizing::grow_between(0.0, 640.0), Sizing::FIT)
                .align(Align::Center, Align::Center);
            ui.container(Id::new("note"), &note, |ui| {
                ui.label(
                    Id::new("l"),
                    "Type @ then OWNER/REPO, OWNER/REPO#123, jira:KEY or a URL. A space attaches it as a \
                     pill; esc keeps it as text; Cmd+Z undoes. Arrow onto a pill and press Enter \
                     to rename its folder or pick a branch.",
                    &styles.label,
                    true,
                );
            });
            let column = Style::column()
                .size(
                    Sizing::grow_between(0.0, scale::READING_MEASURE),
                    Sizing::FIT,
                )
                .padding(Edges {
                    left: 0.0,
                    right: 0.0,
                    top: space::S24,
                    bottom: space::S48,
                })
                .gap(space::S12);
            let draft = &mut self.drafts[self.variant];
            ui.container(Id::new("scene").with(self.variant as u64), &column, |ui| {
                heading(ui, styles);
                card(ui, styles, marks, draft);
            });
        });
    }
}

fn heading(ui: &mut Ui, styles: &Styles) {
    let style = TextStyle {
        font: styles.fonts.bold,
        size: Type::DISPLAY.size,
        line_height: Type::DISPLAY.line,
        ..styles.body
    };
    let row = Style::row().size(Sizing::GROW, Sizing::FIT).padding(Edges {
        left: space::S4,
        right: 0.0,
        top: 0.0,
        bottom: space::S4,
    });
    ui.container(Id::new("heading"), &row, |ui| {
        ui.label(Id::new("l"), "What would you like to do?", &style, false);
    });
}

/// A context chip: icon, name, a repository's branch in the faint ink.
/// Returns (clicked, remove clicked).
fn chip(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    id: Id,
    source: &Source,
    (on, fresh): (bool, bool),
) -> (bool, bool) {
    let node = ui.scoped(id);
    let mut style = Style::row()
        .size(Sizing::FIT, Sizing::Fixed(height::SMALL))
        .padding(Edges {
            left: space::S8,
            right: if source.removable() {
                space::S2
            } else {
                space::S8
            },
            top: 0.0,
            bottom: 0.0,
        })
        .gap(space::S4)
        .radius(radius::CONTROL)
        .fill(Paint::indexed(if on || ui.hovered() == Some(node) {
            role::FILL_2
        } else {
            role::FILL_1
        }))
        .align(Align::Start, Align::Center);
    if fresh {
        style = style.border(1.0, tint(role::BLUE, 160));
    }
    let mut remove = false;
    let clicked = ui
        .clickable(id, Role::Button, &source.name, &style, |ui, _| {
            icons::declare(
                ui,
                marks,
                Id::new("i"),
                source.kind.icon(),
                icon::SMALL,
                role::TEXT_2,
            );
            ui.label(Id::new("n"), &source.name, &styles.ui_medium, false);
            if source.kind == Kind::Git {
                let branch = if source.branch.is_empty() {
                    "default"
                } else {
                    &source.branch
                };
                ui.label(
                    Id::new("t"),
                    branch,
                    &ink(&styles.label, role::TEXT_3),
                    false,
                );
            }
            if source.removable() {
                remove = icon_button(
                    ui,
                    marks,
                    Id::new("x"),
                    "Remove",
                    Icon::X,
                    IconButton::INLINE,
                );
            }
        })
        .clicked();
    (clicked && !remove, remove)
}

/// A quiet setting with a chevron: the model, the effort, the access.
fn pill(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    id: Id,
    label: &str,
    lead: Option<Icon>,
    slot: u8,
) -> bool {
    let node = ui.scoped(id);
    let mut style = Style::row()
        .size(Sizing::FIT, Sizing::Fixed(height::SMALL))
        .padding(Edges::xy(space::S8, 0.0))
        .gap(space::S4)
        .radius(radius::CONTROL)
        .align(Align::Start, Align::Center);
    if ui.hovered() == Some(node) {
        style = style.fill(Paint::indexed(role::FILL_1));
    }
    ui.clickable(id, Role::Button, label, &style, |ui, _| {
        if let Some(lead) = lead {
            icons::declare(ui, marks, Id::new("lead"), lead, icon::SMALL, slot);
        }
        ui.label(Id::new("l"), label, &ink(&styles.label, slot), false);
        icons::declare(
            ui,
            marks,
            Id::new("c"),
            Icon::ChevronDown,
            icon::SMALL,
            role::TEXT_3,
        );
    })
    .clicked()
}

/// The model, effort and access pills; a click steps each to its next
/// value, standing in for its menu.
fn settings(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, draft: &mut Draft) {
    let row = Style::row()
        .size(Sizing::FIT, Sizing::FIT)
        .gap(space::S2)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("settings"), &row, |ui| {
        if pill(
            ui,
            styles,
            marks,
            Id::new("model"),
            MODELS[draft.model],
            None,
            role::TEXT_2,
        ) {
            draft.model = (draft.model + 1) % MODELS.len();
        }
        if pill(
            ui,
            styles,
            marks,
            Id::new("effort"),
            EFFORTS[draft.effort],
            Some(Icon::Brain),
            role::TEXT_2,
        ) {
            draft.effort = (draft.effort + 1) % EFFORTS.len();
        }
        let full = draft.access == ACCESS.len() - 1;
        let slot = if full { role::DANGER } else { role::TEXT_2 };
        let lead = full.then_some(Icon::CircleAlert);
        if pill(
            ui,
            styles,
            marks,
            Id::new("access"),
            ACCESS[draft.access],
            lead,
            slot,
        ) {
            draft.access = (draft.access + 1) % ACCESS.len();
        }
    });
}

/// The chips in rows of at most six, as the toolkit's rows do not wrap.
fn chips(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, draft: &mut Draft) {
    let per = 6;
    let rows = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S4);
    let mut clicked = None;
    let mut removed = None;
    let mut add = false;
    let shown = draft.places();
    ui.container(Id::new("chips"), &rows, |ui| {
        let count = shown.len() + 1;
        for line in 0..count.div_ceil(per) {
            let row = Style::row()
                .size(Sizing::GROW, Sizing::FIT)
                .gap(space::S4)
                .align(Align::Start, Align::Center);
            ui.container(Id::new("line").with(line as u64), &row, |ui| {
                for at in line * per..((line + 1) * per).min(count) {
                    if at == shown.len() {
                        add = icon_button(
                            ui,
                            marks,
                            Id::new("add"),
                            "Add context",
                            Icon::Plus,
                            IconButton {
                                size: (height::SMALL, height::SMALL),
                                icon: icon::SMALL,
                                ..IconButton::CONTROL
                            },
                        );
                        continue;
                    }
                    let (c, r) = chip(
                        ui,
                        styles,
                        marks,
                        Id::new("chip").with(at as u64),
                        &shown[at],
                        (false, false),
                    );
                    if c {
                        clicked = Some(at);
                    }
                    if r {
                        removed = Some(at);
                    }
                }
            });
        }
    });
    if let Some(at) = removed {
        // a place set in the text goes with its words; a base one leaves
        // the row
        let place = &shown[at];
        match draft
            .refs
            .pills
            .iter()
            .find(|p| p.source == *place)
            .map(|p| p.id)
        {
            Some(id) => {
                draft.refs.open_pill(id);
                draft.refs.remove_open(&mut draft.message);
            }
            None => draft.chips.retain(|c| c != place || !c.removable()),
        }
    } else if let Some(at) = clicked {
        // a place changes the way it was set: by a token, its strip
        // saying what fits
        let prefix = match shown[at].kind {
            Kind::Machine => "machine:",
            Kind::Directory => "dir:",
            _ => "project:",
        };
        draft.retype(prefix);
    }
    if add {
        // the + starts a token where the caret is, as typing @ would
        draft.retype("");
    }
}

#[allow(clippy::too_many_lines)] // one declaration, top to bottom
fn card(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, draft: &mut Draft) {
    let card = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::all(space::S12))
        .gap(space::S8)
        .radius(radius::FLOAT)
        .fill(Paint::indexed(role::BG_RAISED))
        .border(1.0, Paint::indexed(role::LINE_STRONG));
    ui.container(Id::new("card"), &card, |ui| {
        chips(ui, styles, marks, draft);
        let mut style = super::composer::field_style(ui);
        style.fill = None;
        style.border = None;
        style.focus_border = None;
        style.padding = Edges::xy(space::S4, space::S4);
        style.min_lines = 2;
        if ui.focus_requests_allowed() && std::mem::take(&mut draft.focus) {
            ui.focus(Id::new("message"));
        }
        if std::mem::take(&mut draft.refs.refocus) {
            draft.focus = true;
        }
        // pills in a quiet link tint; tokens that do not read in the
        // danger tint, once the caret has left them. edits made outside
        // the field move the pills first
        draft.refs.follow_edits(&draft.message);
        draft.refs.paint_marks(&mut draft.message);
        let mut keys = draft.refs.keys(&draft.message);
        let response = ui.text_field_with_hook(
            Id::new("message"),
            &mut draft.message,
            "Describe the task. Type @ to add a repository, pull request or ticket",
            &style,
            &mut keys,
        );
        let asked = std::mem::take(&mut keys.asked);
        draft.refs.asked(&asked);
        if response.changed || asked.attached {
            draft.notice = None;
            // the chips are declared above: show a new one next frame
            if let Some(region) = draft.refs.follow_edits(&draft.message)
                && draft.lift(region)
            {
                ui.request_frame();
            }
        }
        if response.response.clicked && draft.refs.open_clicked_pill(&mut draft.message) {
            ui.request_frame();
        }
        // Start and Enter check the draft as it is after this frame's edits,
        // every token wherever the caret is
        let blocked_at = draft.refs.unresolved_all(&draft.message);
        let (blocked, first_end) = (blocked_at.len(), blocked_at.first().map(|r| r.end));
        let mut start = false;
        if response.submitted {
            // Enter with nothing to complete: Start, unless a token does not
            // read, which the caret then goes to
            match first_end {
                Some(end) => {
                    draft.message.select(end, end);
                    draft.focus = true;
                }
                None => start = true,
            }
        }
        let projects = draft.projects();
        let taken = |name: &str| projects.iter().any(|p| p == name);
        refs::editor(
            ui,
            styles,
            marks,
            &mut draft.refs,
            &mut draft.message,
            &taken,
        );
        refs::strip(ui, styles, marks, &mut draft.refs, &mut draft.message);
        let footer = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        let empty = draft.message.text().trim().is_empty();
        ui.container(Id::new("footer"), &footer, |ui| {
            let (hint, slot) = match blocked {
                0 => ("@ adds a repository, pull request or ticket", role::TEXT_3),
                1 => ("Fix the red reference, or esc on it", role::DANGER),
                _ => ("Fix the red references, or esc on them", role::DANGER),
            };
            ui.label(Id::new("hint"), hint, &ink(&styles.label, slot), false);
            ui.spacer(Sizing::GROW, Sizing::Fixed(0.0));
            settings(ui, styles, marks, draft);
            let spec = Button::new(ButtonKind::Primary, "Start")
                .icon_after(Icon::ArrowUp)
                .enabled(!empty && blocked == 0);
            start |= button(ui, styles, Some(marks), Id::new("start"), spec);
        });
        if start && !empty && blocked == 0 {
            draft.notice = Some(draft.summary());
        }
        if let Some(notice) = &draft.notice {
            let line = Style::row()
                .size(Sizing::GROW, Sizing::FIT)
                .padding(Edges::xy(space::S4, 0.0));
            ui.container(Id::new("notice"), &line, |ui| {
                ui.label(Id::new("t"), "Would start", &styles.ui_medium, false);
                ui.label(
                    Id::new("l"),
                    notice,
                    &ink(&styles.label, role::TEXT_2),
                    true,
                );
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::refs::*;
    use super::*;

    fn ready(token: &str) -> Source {
        match read(token) {
            Reading::Ready { source, .. } => source,
            other => panic!("{token}: {other:?}"),
        }
    }

    #[test]
    fn git_tokens_say_their_transport_and_folder() {
        let https = read("git:https://github.com/cirocosta/ev");
        let Reading::Ready { facts, source, .. } = https else {
            panic!()
        };
        assert_eq!(facts[0], ("transport", "https".into()));
        assert_eq!(source.name, "ev");
        let ssh = ready("fonts=git:git@github.com:cirocosta/ev-fonts#v2");
        assert_eq!((ssh.name.as_str(), ssh.branch.as_str()), ("fonts", "v2"));
        assert!(matches!(read("git:https://"), Reading::Partial { .. }));
        assert!(matches!(read("git:ftp://x/y"), Reading::Wrong(_)));
        // OWNER/REPO alone is GitHub over https, with or without git:
        let short = ready("git:cirocosta/ev");
        assert_eq!(short.detail, "github.com/cirocosta/ev");
        assert_eq!(ready("cirocosta/ev#main").branch, "main");
        assert!(matches!(read("git:cirocosta/"), Reading::Partial { .. }));
    }

    #[test]
    fn pull_requests_read_by_shorthand_or_url() {
        let pr = ready("gh-pr:cirocosta/ev#123");
        assert_eq!((pr.kind, pr.name.as_str()), (Kind::Pull, "pr-123"));
        assert_eq!(
            ready("gh-pr:https://github.com/cirocosta/ev/pull/7").name,
            "pr-7"
        );
        assert!(matches!(
            read("gh-pr:cirocosta/ev#"),
            Reading::Partial { .. }
        ));
        assert!(matches!(read("gh-pr:cirocosta/ev#tip"), Reading::Wrong(_)));
    }

    #[test]
    fn a_bare_at_lists_the_source_kinds_and_narrows() {
        let sources = (0..PREFIXES.len())
            .filter(|&at| !PREFIXES[at].1.is_place())
            .collect();
        assert_eq!(read(""), Reading::Prefixes(sources));
        assert_eq!(read("gh"), Reading::Prefixes(vec![0, 1]));
        assert_eq!(read("p"), Reading::Prefixes(vec![4]));
        // a plain word is not an error: it may be an owner, or just text
        assert!(matches!(read("alice"), Reading::Partial { .. }));
        assert_eq!(ready("jira:ev-212").name, "EV-212");
        assert_eq!(ready("repo:cirocosta/ev#main").branch, "main");
    }

    #[test]
    fn urls_and_shorthands_say_what_they_are() {
        let pr = ready("https://github.com/cirocosta/ev/pull/7");
        assert_eq!((pr.kind, pr.label.as_str()), (Kind::Pull, "ev#7"));
        assert_eq!(ready("cirocosta/ev#123").kind, Kind::Pull);
        assert_eq!(ready("gh:https://github.com/cirocosta/ev").label, "ev");
        assert_eq!(
            ready("https://acme.atlassian.net/browse/EV-9").kind,
            Kind::Jira
        );
        assert_eq!(
            ready("https://gitlab.com/team/tool.git").detail,
            "gitlab.com/team/tool"
        );
    }

    #[test]
    fn a_finished_token_becomes_a_pill_in_place() {
        let draft = Draft::new("in @gh:cirocosta/ev issue 12");
        assert_eq!(draft.message.text(), "in ev issue 12");
        assert_eq!(draft.refs.pills.len(), 1);
        assert_eq!(draft.refs.pills[0].range, 3..5);
        assert_eq!(draft.refs.pills[0].source.detail, "github.com/cirocosta/ev");
        // a pull request reads as repo#number; its folder stays pr-N
        let draft = Draft::new("fix @cirocosta/ev#4127 now");
        assert_eq!(draft.message.text(), "fix ev#4127 now");
        assert_eq!(draft.refs.pills[0].source.name, "pr-4127");
        // an unfinished or unreadable one stays as typed
        let mut draft = Draft::new("Review @gh-pr:cirocosta/ev#tip and @gh:a/b");
        assert_eq!(draft.refs.pills.len(), 0);
        let broken_token = 7..30;
        assert!(draft.refs.unresolved(&draft.message).eq([&broken_token]));
        // a place is a pill too, and sets where the session runs
        let draft = Draft::new("@project:agi fix it");
        assert_eq!(draft.message.text(), "agi fix it");
        let places = draft.places();
        assert_eq!(places[1].name, "agi");
        assert_eq!(places.len(), 2);
    }

    #[test]
    fn the_launch_target_follows_the_text_through_paste_undo_and_redo() {
        let machine = |d: &Draft| d.places()[0].name.clone();
        let mut draft = Draft::new("go ");
        assert_eq!(machine(&draft), "local");
        // two machines pasted at once: the last one written wins
        draft.message.insert("@machine:a @machine:b ");
        let region = draft.refs.follow_edits(&draft.message).unwrap();
        assert!(draft.lift(region));
        assert_eq!(draft.message.text(), "go a b ");
        assert_eq!(machine(&draft), "b");
        // each pill was its own step: two undos bring both tokens back as
        // words, no pill, the old target
        for _ in 0..2 {
            draft.message.undo_step();
            draft.refs.follow_edits(&draft.message);
        }
        assert_eq!(draft.message.text(), "go @machine:a @machine:b ");
        assert_eq!(draft.refs.pills.len(), 0);
        assert_eq!(machine(&draft), "local");
        // two redos put the pills back, with the target they named
        for _ in 0..2 {
            draft.message.redo_step();
            draft.refs.follow_edits(&draft.message);
        }
        assert_eq!(draft.message.text(), "go a b ");
        assert_eq!(machine(&draft), "b");
    }

    #[test]
    fn start_checks_every_token_wherever_the_caret_is() {
        let mut draft = Draft::new("Review @gh-pr:a/b#tip");
        // the caret is in the broken token: not drawn red, still refused
        assert_eq!(draft.refs.unresolved(&draft.message).count(), 0);
        let broken_token = 7..21;
        assert_eq!(draft.refs.unresolved_all(&draft.message), [broken_token]);
    }

    #[test]
    fn only_a_space_just_typed_attaches() {
        let mut draft = Draft::new("see @gh:a/b");
        // a space typed after the token attaches it
        draft.message.insert(" ");
        let region = draft.refs.follow_edits(&draft.message).unwrap();
        assert!(draft.lift(region));
        assert_eq!(draft.message.text(), "see b ");
        // an undo brings the token back whole, and it stays text
        draft.message.undo_step();
        assert_eq!(draft.message.text(), "see @gh:a/b ");
        let region = draft.refs.follow_edits(&draft.message).unwrap();
        assert!(!draft.lift(region));
        assert_eq!(draft.refs.pills.len(), 0);
        // escape keeps a token as text, a space after it too
        let mut draft = Draft::new("ping @types/node");
        draft.refs.literal.push(5..16);
        draft.message.insert(" ");
        let region = draft.refs.follow_edits(&draft.message).unwrap();
        assert!(!draft.lift(region));
        assert_eq!(draft.refs.unresolved(&draft.message).count(), 0);
    }

    #[test]
    fn the_same_source_twice_shares_a_folder_and_names_do_not_collide() {
        let draft = Draft::new("@gh:a/tool and @gh:a/tool then @gh:b/tool ok");
        let names: Vec<&str> = draft
            .refs
            .pills
            .iter()
            .map(|p| p.source.name.as_str())
            .collect();
        assert_eq!(names, ["tool", "tool", "b-tool"]);
        // the project chip's name is taken too
        let draft = Draft::new("@gh:x/ev ok");
        assert_eq!(draft.refs.pills[0].source.name, "x-ev");
    }

    #[test]
    fn pills_follow_edits_around_them_and_break_inside() {
        let mut draft = Draft::new("see @gh:a/core and @jira:EV-1 now");
        assert_eq!(draft.message.text(), "see core and EV-1 now");
        draft.message.set_text("please see core and EV-1 now");
        draft.refs.follow_edits(&draft.message);
        assert_eq!(draft.refs.pills[0].range, 11..15);
        assert_eq!(draft.refs.pills[1].range, 20..24);
        draft.message.set_text("please see  and EV-1 now");
        draft.refs.follow_edits(&draft.message);
        assert_eq!(draft.refs.pills.len(), 1);
        assert_eq!(draft.refs.pills[0].range, 16..20);
    }

    #[test]
    fn the_editor_renames_the_folder_and_refuses_bad_names() {
        let mut draft = Draft::new("in @gh:cirocosta/core and @jira:EV-2 ok");
        let (core, ticket) = (draft.refs.pills[0].id, draft.refs.pills[1].id);
        draft.refs.open_pill(core);
        draft.refs.name.set_text("bad name");
        assert!(!draft.refs.apply(&|name: &str| name == "ev"));
        assert!(draft.refs.name_error.is_some());
        draft.refs.name.set_text("EV-2");
        assert!(
            !draft.refs.apply(&|name: &str| name == "ev"),
            "the ticket has that folder"
        );
        draft.refs.name.set_text("engine");
        assert!(draft.refs.apply(&|name: &str| name == "ev"));
        // the label in the text stays; the folder changes
        assert_eq!(draft.message.text(), "in core and EV-2 ok");
        assert_eq!(draft.refs.pill(core).unwrap().source.name, "engine");
        draft.refs.open_pill(ticket);
        draft.refs.remove_open(&mut draft.message);
        assert_eq!(draft.message.text(), "in core and ok");
    }

    #[test]
    fn the_caret_finds_its_token() {
        let text = "see @gh:a/b now";
        assert_eq!(token_at(text, 7), Some((4, 11)));
        assert_eq!(token_at(text, 2), None);
    }
}
