//! Server-local project definitions. Network work never owns the UI thread.
#[cfg(test)]
mod tests;

use ev_client::{Client, ConfiguredProject, ProjectDefinition};
use gpui::{
    Context, Div, Entity, EventEmitter, Focusable, FontWeight, IntoElement, ParentElement, Render,
    Styled, Window, div, prelude::*, px,
};

use crate::{cards::clickable, editor::Editor, theme};

#[derive(Debug, Clone)]
pub struct Place {
    pub machine: String,
    pub client: Client,
    pub local: bool,
}

#[derive(Debug, Clone)]
pub struct ProjectChanged {
    pub machine: String,
    pub projects: Vec<ConfiguredProject>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Catalog {
    Loading,
    Unsupported,
    Ready,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Conflict {
    Reload,
    Review,
}

pub struct ProjectManager {
    places: Vec<Place>,
    selected: usize,
    projects: Vec<ConfiguredProject>,
    catalog: Catalog,
    pending: bool,
    error: Option<String>,
    draft: bool,
    original: Option<ConfiguredProject>,
    removing: bool,
    conflict: Option<Conflict>,
    alias: Entity<Editor>,
    repository: Entity<Editor>,
    branch: Entity<Editor>,
    generation: u64,
}

impl EventEmitter<ProjectChanged> for ProjectManager {}

impl ProjectManager {
    pub fn has_draft(&self) -> bool {
        self.draft || self.pending
    }

    pub fn new(places: Vec<Place>, cx: &mut Context<Self>) -> Self {
        let selected = places.iter().position(|p| p.local).unwrap_or(0);
        let mut this = Self {
            places,
            selected,
            projects: Vec::new(),
            catalog: Catalog::Unsupported,
            pending: false,
            error: None,
            draft: false,
            original: None,
            removing: false,
            conflict: None,
            generation: 0,
            alias: cx.new(|cx| Editor::new("e.g. ev", cx).single_line()),
            repository: cx
                .new(|cx| Editor::new("Git URL or absolute repository path", cx).single_line()),
            branch: cx.new(|cx| Editor::new("e.g. main", cx).single_line()),
        };
        this.load(cx);
        this
    }

    fn select_machine(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.draft || self.pending || self.selected == index || index >= self.places.len() {
            return;
        }
        self.selected = index;
        self.projects.clear();
        self.load(cx);
        cx.notify();
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        if self.draft {
            self.conflict = Some(Conflict::Reload);
            self.removing = false;
            self.alias.update(cx, |e, cx| e.set_enabled(false, cx));
        }
        let Some(place) = self.places.get(self.selected).cloned() else {
            return;
        };
        self.generation += 1;
        let generation = self.generation;
        self.catalog = Catalog::Loading;
        self.error = None;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let info = place.client.info().map_err(|e| e.to_string())?;
                    let supported = info.capabilities.iter().any(|c| c == "project-management");
                    let projects = place.client.projects().map_err(|e| e.to_string())?;
                    Ok::<_, String>((supported, projects))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.catalog = Catalog::Unsupported;
                match result {
                    Ok((supported, mut projects)) => {
                        projects.sort_by(|a, b| a.alias.cmp(&b.alias));
                        this.projects = projects;
                        if supported && this.draft {
                            this.conflict = Some(Conflict::Review);
                        }
                        this.catalog = if supported {
                            Catalog::Ready
                        } else {
                            Catalog::Unsupported
                        };
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn edit(&mut self, original: Option<ConfiguredProject>, cx: &mut Context<Self>) {
        if self.pending || self.draft || self.catalog != Catalog::Ready {
            return;
        }
        self.alias.update(cx, |e, cx| {
            e.set_text(original.as_ref().map_or("", |p| p.alias.as_str()), cx);
            e.set_enabled(original.is_none(), cx);
        });
        self.repository.update(cx, |e, cx| {
            e.set_text(original.as_ref().map_or("", |p| p.repository.as_str()), cx);
        });
        self.branch.update(cx, |e, cx| {
            e.set_text(original.as_ref().map_or("", |p| p.base_branch.as_str()), cx);
        });
        self.conflict = None;
        self.original = original;
        self.draft = true;
        self.removing = false;
        self.error = None;
        cx.notify();
    }

    fn enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.alias.update(cx, |e, cx| {
            e.set_enabled(
                enabled && self.original.is_none() && self.conflict.is_none(),
                cx,
            );
        });
        self.repository
            .update(cx, |e, cx| e.set_enabled(enabled, cx));
        self.branch.update(cx, |e, cx| e.set_enabled(enabled, cx));
    }

    fn save(&mut self, delete: bool, cx: &mut Context<Self>) {
        if self.pending || !self.draft || self.catalog != Catalog::Ready || self.conflict.is_some()
        {
            return;
        }
        let Some(place) = self.places.get(self.selected).cloned() else {
            return;
        };
        let alias = self.alias.read(cx).text().trim().to_string();
        let definition = ProjectDefinition {
            repository: self.repository.read(cx).text().trim().into(),
            base_branch: self.branch.read(cx).text().trim().into(),
        };
        if !delete
            && (alias.is_empty()
                || definition.repository.is_empty()
                || definition.base_branch.is_empty())
        {
            self.error = Some("Enter an alias, repository and explicit base branch.".into());
            cx.notify();
            return;
        }
        let previous = self.original.as_ref().map(ProjectDefinition::from);
        if delete && previous.is_none() {
            return;
        }
        self.pending = true;
        self.error = None;
        self.enabled(false, cx);
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let machine = place.machine;
            let result = cx
                .background_executor()
                .spawn(async move {
                    if delete {
                        place
                            .client
                            .remove_project(&alias, previous.as_ref().expect("saved definition"))?;
                        Ok((alias, None))
                    } else {
                        let project =
                            place
                                .client
                                .put_project(&alias, &definition, previous.as_ref())?;
                        Ok::<_, ev_client::Error>((alias, Some(project)))
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.pending = false;
                this.enabled(true, cx);
                match result {
                    Ok((alias, project)) => {
                        this.projects.retain(|p| p.alias != alias);
                        this.projects.extend(project);
                        this.projects.sort_by(|a, b| a.alias.cmp(&b.alias));
                        this.draft = false;
                        this.removing = false;
                        this.original = None;
                        cx.emit(ProjectChanged {
                            machine,
                            projects: this.projects.clone(),
                        });
                    }
                    Err(error) => {
                        if matches!(&error, ev_client::Error::Refused { status: 409, .. }) {
                            this.conflict = Some(Conflict::Reload);
                            this.removing = false;
                            this.alias.update(cx, |e, cx| e.set_enabled(false, cx));
                        }
                        this.error = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn reconcile(&mut self, cx: &mut Context<Self>) {
        if self.pending || self.catalog != Catalog::Ready || self.conflict != Some(Conflict::Review)
        {
            return;
        }
        let alias = self.alias.read(cx).text().trim().to_string();
        self.original = self.projects.iter().find(|p| p.alias == alias).cloned();
        self.conflict = None;
        self.removing = false;
        self.error = None;
        self.enabled(true, cx);
        cx.notify();
    }

    fn conflict_notice(&self, cx: &mut Context<Self>) -> Div {
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .text_size(px(12.))
            .text_color(theme::muted());
        if self.conflict != Some(Conflict::Review) {
            return body.child("The catalog changed. Reload projects to review the latest definition. Your repository and branch inputs are kept.");
        }
        let alias = self.alias.read(cx).text().trim().to_string();
        let latest = self.projects.iter().find(|p| p.alias == alias);
        let message = match latest {
            Some(project) => format!(
                "Latest definition: {} (base branch: {}). Reuse your draft to replace this definition?",
                project.repository, project.base_branch
            ),
            None => "This alias is no longer in the catalog. Reuse your draft to create it?".into(),
        };
        body = body.child(message);
        body.child(
            action("reconcile-project", false)
                .child(if latest.is_some() {
                    "Use draft against latest definition"
                } else {
                    "Use draft to create project"
                })
                .on_click(cx.listener(|this, _, _, cx| this.reconcile(cx))),
        )
    }

    fn project_rows(&self, mut body: Div, locked: bool, cx: &mut Context<Self>) -> Div {
        for (index, project) in self.projects.iter().enumerate() {
            let target = project.clone();
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .py_4()
                    .border_b_1()
                    .border_color(theme::border())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(project.alias.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(theme::muted())
                                    .child(project.repository.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(theme::faint())
                                    .child(format!("Base branch: {}", project.base_branch)),
                            ),
                    )
                    .child(
                        action(gpui::ElementId::from(("edit-project", index)), false)
                            .when(locked || self.catalog != Catalog::Ready, |d| d.opacity(0.4))
                            .child("Edit")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.edit(Some(target.clone()), cx);
                            })),
                    ),
            );
        }
        body
    }

    fn form(&self, cx: &mut Context<Self>) -> Div {
        let mut body = div().flex().flex_col().gap_4().p_5().rounded_lg().bg(theme::raised()).border_1().border_color(theme::border())
            .child(div().font_weight(FontWeight::MEDIUM).child(if self.original.is_some() { "Edit project" } else { "Connect a repository" }))
            .child(field("Alias", self.alias.clone()))
            .child(field("Repository", self.repository.clone()))
            .child(div().text_size(px(12.)).text_color(theme::muted()).child("Use a Git URL or an absolute path on the selected machine. Existing repositories are not moved."))
            .child(field("Base branch", self.branch.clone()));
        if self.conflict.is_some() {
            body = body.child(self.conflict_notice(cx));
        }
        if self.removing {
            body = body.child(div().text_size(px(12.)).text_color(theme::danger()).child("Remove this project definition? Existing sessions, workspaces and repository files are preserved."))
                .child(clickable("confirm-remove").text_color(theme::danger()).child("Remove project").on_click(cx.listener(|this,_,_,cx| this.save(true,cx))));
        }
        body.child(
            div()
                .flex()
                .gap_4()
                .child(
                    action("save-project", true)
                        .when(
                            self.pending
                                || self.conflict.is_some()
                                || self.catalog != Catalog::Ready,
                            |b| b.opacity(0.5),
                        )
                        .child(if self.pending {
                            "Saving..."
                        } else {
                            "Save project"
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.save(false, cx))),
                )
                .child(
                    action("cancel-project", false)
                        .when(self.pending, |b| b.opacity(0.5))
                        .child("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.pending {
                                return;
                            }
                            this.draft = false;
                            this.conflict = None;
                            this.error = None;
                            this.removing = false;
                            cx.notify();
                        })),
                )
                .when(
                    self.original.is_some() && !self.removing && self.conflict.is_none(),
                    |row| {
                        row.child(
                            clickable("remove-project")
                                .ml_auto()
                                .text_color(theme::danger())
                                .child("Remove...")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if !this.pending {
                                        this.removing = true;
                                        cx.notify();
                                    }
                                })),
                        )
                    },
                ),
        )
    }
}

impl Render for ProjectManager {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let locked = self.pending || self.draft;
        let chips = self.places.iter().enumerate().map(|(index, place)| {
            clickable(("project-machine", index))
                .px_3()
                .py_1()
                .rounded_md()
                .bg(if index == self.selected {
                    theme::selected()
                } else {
                    theme::panel()
                })
                .when(locked, |d| d.opacity(0.5))
                .text_size(px(12.5))
                .border_1()
                .border_color(if index == self.selected {
                    theme::selected()
                } else {
                    theme::border()
                })
                .hover(|b| b.bg(theme::hover()))
                .child(if place.local {
                    format!("{} (Local)", place.machine)
                } else {
                    place.machine.clone()
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_machine(index, cx);
                }))
        });
        let mut body = div().flex().flex_col().gap_5().w_full().max_w(px(760.)).p_8().text_size(px(13.)).text_color(theme::text())
            .child(div().text_size(px(20.)).font_weight(FontWeight::MEDIUM).child("Your projects"))
            .child(div().text_size(px(12.)).text_color(theme::muted()).child("Connect repositories for fresh, managed session workspaces. Definitions belong to one machine."))
            .child(div().flex().flex_wrap().gap_2().children(chips));
        if self.places.is_empty() {
            return page(body.child("No machines available. Connect to an ev server first."));
        }
        if locked {
            body = body.child(
                div()
                    .text_size(px(12.))
                    .text_color(theme::muted())
                    .child("Save or cancel this draft before changing machines."),
            );
        }
        if self.catalog == Catalog::Loading {
            body = body.child("Loading projects...");
        }
        if let Some(error) = &self.error {
            body = body.child(
                div()
                    .text_size(px(12.))
                    .text_color(theme::danger())
                    .child(error.clone()),
            );
        }
        if self.catalog != Catalog::Loading && !self.pending {
            body = body.child(
                clickable("reload-projects")
                    .text_color(theme::muted())
                    .child("Reload projects")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.load(cx);
                        cx.notify();
                    })),
            );
        }
        if self.catalog != Catalog::Loading && self.catalog != Catalog::Ready {
            body = body.child(div().text_size(px(12.)).text_color(theme::muted()).child("To add or edit projects, update ev on this machine to a version with project management, then reload."));
        }
        if self.draft {
            body = body.child(self.form(cx));
        }
        if self.catalog == Catalog::Ready && !locked && self.catalog != Catalog::Loading {
            body = body.child(
                action("new-project", true)
                    .child(crate::icons::icon(
                        crate::icons::Icon::Plus,
                        13.,
                        theme::ground(),
                    ))
                    .child("New project")
                    .on_click(cx.listener(|this, _, _, cx| this.edit(None, cx))),
            );
        }
        if self.catalog != Catalog::Loading && self.projects.is_empty() && !self.draft {
            body = body.child(
                div()
                    .py_6()
                    .text_color(theme::muted())
                    .child("No projects yet. Connect an existing repository to get started."),
            );
        }
        page(self.project_rows(body, locked, cx))
    }
}

fn page(body: Div) -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(theme::ground())
        .child(
            crate::cards::drag_region("projects-bar")
                .h(px(theme::BAR))
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .px_6()
                .text_sm()
                .child(crate::icons::icon(
                    crate::icons::Icon::Folder,
                    13.,
                    theme::faint(),
                ))
                .child(div().font_weight(FontWeight::MEDIUM).child("Projects")),
        )
        .child(
            div()
                .id("projects-page")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .border_t_1()
                .border_color(theme::border())
                .flex()
                .flex_col()
                .items_center()
                .child(body),
        )
}

fn field(label: &'static str, editor: Entity<Editor>) -> Div {
    let focus = editor.clone();
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .text_size(px(12.))
                .text_color(theme::muted())
                .child(label),
        )
        .child(
            div()
                .px_3()
                .py_2()
                .rounded_md()
                .border_1()
                .border_color(theme::border())
                .bg(theme::ground())
                .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                    focus.read(cx).focus_handle(cx).focus(window);
                })
                .child(editor),
        )
}

fn action(id: impl Into<gpui::ElementId>, primary: bool) -> gpui::Stateful<Div> {
    clickable(id)
        .h(px(30.))
        .px_3()
        .flex()
        .items_center()
        .gap_1p5()
        .rounded(px(7.))
        .border_1()
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .when(primary, |b| {
            b.bg(theme::text())
                .border_color(theme::text())
                .text_color(theme::ground())
                .hover(|b| b.opacity(0.88))
        })
        .when(!primary, |b| {
            b.border_color(theme::border())
                .text_color(theme::muted())
                .hover(|b| b.bg(theme::hover()).text_color(theme::text()))
        })
}
