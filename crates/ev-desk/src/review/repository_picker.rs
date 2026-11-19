//! Select a checkout on the same machine as the current review.

use std::path::Path;

use ev_host::{Event, Key, KeyState};
use ev_protocol::git_review::{Checkouts, Operation, Query};
use ev_ui::{Id, Sizing, Style, TextFieldState, Truncate, Ui};

use super::Review;
use super::page::{bar, column, field, text};
use crate::{
    chrome::controls::{Button, Kind, button},
    chrome::page_shell::typed,
    theme::{Styles, Type, role},
};

pub(super) struct RepositoryPicker {
    pub workspace: String,
    pub checkouts: Option<Result<Checkouts, ()>>,
    pub pending: Option<u64>,
    pub requested: Option<String>,
    pub error: Option<String>,
    pub open: bool,
    pub auto_prompt: bool,
    pub focus: Focus,
    path: TextFieldState,
}

#[derive(Default, PartialEq)]
pub(super) enum Focus {
    #[default]
    Keep,
    Path,
    Trigger,
}

impl RepositoryPicker {
    pub fn new(workspace: String) -> Self {
        Self {
            workspace,
            checkouts: None,
            pending: None,
            requested: None,
            error: None,
            open: false,
            auto_prompt: true,
            focus: Focus::Keep,
            path: TextFieldState::new(),
        }
    }

    pub fn open(&mut self) {
        self.open = true;
        self.auto_prompt = false;
        self.focus = Focus::Path;
        self.path.set_text("");
        self.checkouts = None;
        self.error = None;
    }

    pub fn next(&self) -> Option<Query> {
        if !self.open || self.pending.is_some() {
            None
        } else if let Some(root) = &self.requested {
            Some(Query {
                root: root.clone(),
                operation: Operation::Discover,
            })
        } else if self.checkouts.is_none() {
            Some(Query {
                root: self.workspace.clone(),
                operation: Operation::Checkouts,
            })
        } else {
            None
        }
    }
}

impl Review {
    pub(super) fn toggle_repository_picker(&mut self, ui: &mut Ui) {
        if self.picker.open {
            self.picker.requested = None;
            self.picker.pending = None;
            self.picker.open = false;
        } else {
            self.picker.open();
            self.ref_picker = None;
        }
        ui.request_frame();
    }
}

pub(super) fn escaped(ui: &Ui, id: Id) -> bool {
    let target = Some(ui.scoped(id));
    ui.events().any(|event| {
        let escape = !event.consumed()
            && event.target == target
            && matches!(&event.event, Event::Key(key)
                if key.state == KeyState::Down && key.key == Key::Escape);
        if escape {
            event.consume();
        }
        escape
    })
}

pub(super) fn show(ui: &mut Ui, styles: &Styles, review: &mut Review) {
    let picker = &mut review.picker;
    let mut chosen = None;
    let mut close = false;
    let ready = picker.requested.is_none();
    ui.container(Id::new("repository-scope"), &bar(), |ui| {
        ui.container(
            Id::new("workspace"),
            &Style::row().size(Sizing::GROW, Sizing::FIT),
            |ui| {
                ui.label_truncating(
                    Id::new("path"),
                    &picker.workspace,
                    &typed(styles, Type::MONO, role::TEXT_2),
                    Truncate::Middle,
                );
            },
        );
        let machine = if review.machine.is_empty() {
            "Local"
        } else {
            &review.machine
        };
        text(
            ui,
            styles,
            "machine",
            machine,
            Type::LABEL,
            role::TEXT_2,
            false,
        );
    });
    ui.container(Id::new("repository-directory"), &bar(), |ui| {
        let field = field(ui, styles);
        let id = Id::new("directory");
        if picker.focus == Focus::Path {
            picker.focus = Focus::Keep;
            ui.focus(id);
        }
        let input = ui.text_field(
            id,
            &mut picker.path,
            "Relative or absolute directory",
            &field,
        );
        close = input.escaped;
        let path = picker.path.text();
        let open = Id::new("use-directory");
        close |= escaped(ui, open);
        let clicked = button(
            ui,
            styles,
            None,
            open,
            Button::new(Kind::Secondary, "Open").enabled(ready && !path.is_empty()),
        );
        if ready && !path.is_empty() && (input.submitted || clicked) {
            let directory = Path::new(&picker.workspace).join(path);
            chosen = directory.into_os_string().into_string().ok();
        }
    });
    if let Some(error) = &picker.error {
        ui.container(Id::new("directory-error"), &column(), |ui| {
            text(ui, styles, "error", error, Type::UI, role::DANGER, true);
        });
    }
    let (suggestion, escaped) = suggestions(ui, styles, picker, &review.root);
    if close || escaped {
        review.toggle_repository_picker(ui);
        review.picker.focus = Focus::Trigger;
    } else if let Some(directory) = chosen.or(suggestion) {
        picker.requested = Some(directory);
        picker.error = None;
        picker.pending = None;
        ui.request_frame();
    }
}

fn suggestions(
    ui: &mut Ui,
    styles: &Styles,
    picker: &RepositoryPicker,
    root: &str,
) -> (Option<String>, bool) {
    let mut chosen = None;
    let mut close = false;
    let ready = picker.requested.is_none();
    ui.container(Id::new("checkout-suggestions"), &column(), |ui| {
        let detail = match (ready, &picker.checkouts) {
            (false, _) => "Opening Git repository…",
            (_, Some(Ok(choices))) if choices.truncated => {
                "Showing some repositories in the workspace"
            }
            (_, Some(Ok(choices))) if choices.directories.is_empty() => {
                "No repositories found at this level"
            }
            (_, Some(Ok(_))) => "Repositories in the workspace",
            (_, Some(Err(()))) => "Repository suggestions unavailable",
            (_, None) => "Finding repositories…",
        };
        text(
            ui,
            styles,
            "suggestions-label",
            detail,
            Type::LABEL,
            role::TEXT_2,
            true,
        );
        if let Some(Ok(choices)) = &picker.checkouts
            && !choices.directories.is_empty()
        {
            let height = if choices.directories.len() <= 4 {
                Sizing::FIT
            } else {
                Sizing::Fixed(144.0)
            };
            ui.scroll(
                Id::new("checkouts"),
                &Style::column().size(Sizing::GROW, height),
                |ui| {
                    for (index, directory) in choices.directories.iter().enumerate() {
                        let name = Path::new(directory)
                            .strip_prefix(&picker.workspace)
                            .ok()
                            .and_then(Path::to_str)
                            .unwrap_or(directory);
                        let label = if name.is_empty() {
                            "Workspace root"
                        } else {
                            name
                        };
                        let checkout = Id::new("checkout").with(index as u64);
                        close |= escaped(ui, checkout);
                        if button(
                            ui,
                            styles,
                            None,
                            checkout,
                            Button::new(Kind::Ghost, label)
                                .truncate()
                                .enabled(ready)
                                .on(directory == root),
                        ) {
                            chosen = Some(directory.clone());
                        }
                    }
                },
            );
        }
    });
    (chosen, close)
}
