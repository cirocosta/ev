//! Home's local draft of named, copied session sources.

use ev_protocol::VolumeInput;
use ev_ui::{Align, Edges, Id, Sizing, Style, Submit, TextFieldState, Ui};

use super::{composer, controls};
use crate::mention::{self, Mention};
use crate::theme::{Styles, space};

#[derive(Default)]
pub(crate) struct Draft {
    pub open: bool,
    pub error: Option<String>,
    pub field: TextFieldState,
    focus: bool,
    count: Option<String>,
}

impl Draft {
    pub fn restore(&mut self, text: &str) {
        if !text.is_empty() {
            self.field.set_text(text);
            self.update_count();
        }
    }

    pub fn has_lines(&self) -> bool {
        self.count.is_some()
    }

    fn update_count(&mut self) {
        let count = self
            .field
            .text()
            .lines()
            .filter(|line| !line.trim().is_empty())
            .count();
        self.count = (count != 0).then(|| format!("Sources ({count})"));
    }

    pub fn refuse(&mut self, error: String) {
        self.error = Some(error);
        self.open = true;
        self.focus = true;
    }

    /// The shorthand is first; the rest keep their line order.
    pub fn inputs(&self, mentions: &[Mention]) -> Result<Vec<VolumeInput>, String> {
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
        if directory && (self.has_lines() || !inputs.is_empty()) {
            return Err(if self.has_lines() {
                "Remove the in-place directory or clear Sources before starting.".to_owned()
            } else {
                mention::REPO_OR_DIRECTORY.to_owned()
            });
        }
        for (at, line) in self.field.text().lines().enumerate() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let row = at + 1;
            let (name, source) = line
                .split_once('=')
                .ok_or_else(|| format!("Line {row}: use NAME=SOURCE."))?;
            if !ev_protocol::valid_input_name(name, false) {
                return Err(format!(
                    "Line {row}: invalid source name. Use 1–64 letters, digits, dots, underscores or hyphens, starting with a letter or digit."
                ));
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
            // Parser errors can quote the locator, including credentials.
            let input = VolumeInput::parse(line)
                .map_err(|_| format!("Line {row}: expected {expected}."))?;
            inputs.push(input);
        }
        Ok(inputs)
    }
}

/// Returns whether to stage. Closing the editor never discards the draft.
pub(crate) fn show(
    ui: &mut Ui,
    styles: &Styles,
    draft: &mut Draft,
    locked: bool,
    message_focus: &mut bool,
) -> bool {
    let mut stage = false;
    let column = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S4)
        .align(Align::Start, Align::Start);
    ui.container(Id::new("sources"), &column, |ui| {
        if controls::text_button(
            ui,
            Id::new("toggle"),
            draft.count.as_deref().unwrap_or("Sources"),
            &styles.small,
            Edges::xy(space::S12, space::S4),
            !locked,
        ) {
            draft.open = !draft.open;
            draft.focus = draft.open;
            *message_focus = !draft.open;
            ui.request_frame();
        }
        if !draft.open || locked {
            return;
        }
        let mut field = composer::field_style(ui);
        field.text = styles.small;
        field.min_lines = 2;
        field.max_lines = 4;
        field.submit = Submit::CmdEnter;
        let id = Id::new("source-lines");
        if ui.focus_requests_allowed() && std::mem::take(&mut draft.focus) {
            ui.focus(id);
        }
        let edited = ui.text_field(id, &mut draft.field, "One named source per line", &field);
        if edited.changed {
            draft.update_count();
            draft.error = None;
            ui.request_frame();
        }
        if edited.escaped {
            draft.open = false;
            *message_focus = true;
            ui.request_frame();
            return;
        }
        // Wrap examples as labels so narrow Home panes can still show them.
        for (id, text) in [
            ("git", "Git: code=git:https://example.com/app#main"),
            (
                "pr",
                "GitHub PR: pr=github-pr:https://github.com/a/b/pull/42",
            ),
            (
                "jira",
                "Jira ticket: t=jira:https://jira.test/browse/APP-42",
            ),
        ] {
            ui.container(
                Id::new(id),
                &Style::row().size(Sizing::GROW, Sizing::FIT),
                |ui| {
                    ui.label(Id::new("example"), text, &styles.small, true);
                },
            );
        }
        if let Some(error) = &draft.error {
            ui.label(Id::new("error"), error, &styles.error, true);
        }
        stage = controls::text_button(
            ui,
            Id::new("stage"),
            "Stage sources",
            &styles.small,
            Edges::xy(space::S12, space::S4),
            true,
        ) || edited.submitted;
    });
    stage
}
