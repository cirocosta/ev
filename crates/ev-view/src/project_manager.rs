//! The page that edits a machine's project catalog. Network work runs
//! off the window's thread; a change replaces exactly the definition read.
#[cfg(test)]
mod tests;

use ev_client::{Client, ConfiguredProject, ProjectDefinition};
use gpui::{
    App, Context, Div, Entity, EventEmitter, IntoElement, ParentElement, Render, Styled, Window,
    div, prelude::*, px,
};

use crate::cards::{button, link_button, window_bar};
use crate::editor::Editor;
use crate::icons::{self, Icon};
use crate::{projects, routines, theme};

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
    Failed,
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
impl EventEmitter<crate::root::ConnectRequest> for ProjectManager {}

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
                    Err(error) => {
                        this.catalog = Catalog::Failed;
                        this.error = Some(error);
                    }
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
        if self.conflict != Some(Conflict::Review) {
            return faint(
                "The catalog changed. Reload repositories to see the latest definition; your \
                 repository and branch stay here.",
            );
        }
        let alias = self.alias.read(cx).text().trim().to_string();
        let latest = self.projects.iter().find(|p| p.alias == alias);
        let (message, label) = match latest {
            Some(project) => (
                format!(
                    "Now {} on {}. Save your draft over it?",
                    project.repository, project.base_branch
                ),
                "Use my draft",
            ),
            None => (
                "This alias is no longer in the catalog. Create it from your draft?".into(),
                "Create from my draft",
            ),
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(faint(&message))
            .child(
                div().flex().child(
                    link_button("reconcile-project")
                        .text_sm()
                        .child(label)
                        .on_click(cx.listener(|this, _, _, cx| this.reconcile(cx))),
                ),
            )
    }

    /// The catalog as the machine page draws its tables.
    fn table(&self, locked: bool, cx: &mut Context<Self>) -> Div {
        let editable = !locked && self.catalog == Catalog::Ready;
        let mut rows = div()
            .debug_selector(|| "catalog-rows".into())
            .flex()
            .flex_col()
            .child(
                projects::header_row()
                    .child(projects::cell(160., "Alias"))
                    .child(projects::cell_flex("Repository"))
                    .child(projects::cell(140., "Base branch"))
                    .child(projects::cell(40., "")),
            );
        for (index, project) in self.projects.iter().enumerate() {
            let target = project.clone();
            rows = rows.child(
                projects::table_row()
                    .child(projects::cell(160., project.alias.clone()))
                    .child(
                        projects::cell_flex(project.repository.clone()).text_color(theme::muted()),
                    )
                    .child(
                        projects::cell(140., project.base_branch.clone())
                            .text_color(theme::muted()),
                    )
                    .child(div().w(px(40.)).flex_none().flex().justify_end().when(
                        editable,
                        |cell| {
                            cell.child(
                                link_button(("edit-project", index))
                                    .text_sm()
                                    .child("Edit")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.edit(Some(target.clone()), cx);
                                    })),
                            )
                        },
                    )),
            );
        }
        rows
    }

    fn catalog_notice(&self) -> Div {
        match self.catalog {
            Catalog::Loading => projects::note("Loading repositories...")
                .debug_selector(|| "catalog-loading".into()),
            Catalog::Failed => {
                let message = if self.projects.is_empty() {
                    "Could not load repositories. Check the server connection, then reload."
                } else {
                    "Could not reload repositories. These are previously loaded repositories, not the \
                     current catalog. Check the server connection, then reload."
                };
                projects::note(message)
                    .debug_selector(|| "catalog-load-failed".into())
                    .when(!self.projects.is_empty(), |note| {
                        note.child(
                            div()
                                .debug_selector(|| "catalog-previous".into())
                                .child("Editing is unavailable until reload succeeds."),
                        )
                    })
            }
            Catalog::Unsupported => faint(
                "This server does not support repository management. To add or edit repositories, \
                 update ev on this machine, then reload.",
            )
            .debug_selector(|| "catalog-unsupported".into()),
            Catalog::Ready if self.projects.is_empty() => projects::note(
                "No repositories on this machine yet. Add a repository and base branch, \
                 then mention it as an input in a new session prompt.",
            )
            .debug_selector(|| "catalog-empty".into()),
            Catalog::Ready => div(),
        }
    }

    fn form(&self, cx: &mut Context<Self>) -> Div {
        let title = if self.original.is_some() {
            "Edit repository"
        } else {
            "New repository"
        };
        let mut body = div()
            .capture_action(cx.listener(|this, _: &crate::editor::Send, _, cx| {
                if this.removing {
                    cx.propagate();
                } else {
                    this.save(false, cx);
                }
            }))
            .flex()
            .flex_col()
            .gap_4()
            .child(projects::heading(title, String::new()))
            .child(routines::field("Alias", routines::input(&self.alias, 32.)))
            .child(
                routines::field("Repository", routines::input(&self.repository, 32.)).child(faint(
                    "A Git URL, or the absolute path of a repository on the selected \
                         machine. The repository is not moved.",
                )),
            )
            .child(routines::field(
                "Base branch",
                routines::input(&self.branch, 32.),
            ));
        if self.conflict.is_some() {
            body = body.child(self.conflict_notice(cx));
        }
        let busy = self.pending || self.conflict.is_some() || self.catalog != Catalog::Ready;
        let mut actions = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                button("save-project", true)
                    .when(busy, |b| b.opacity(0.5))
                    .child(if self.pending {
                        "Saving"
                    } else {
                        "Save repository"
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.save(false, cx))),
            )
            .child(
                button("cancel-project", false)
                    .when(self.pending, |b| b.opacity(0.5))
                    .child("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
            );
        if self.original.is_some() && self.conflict.is_none() {
            actions = actions.child(div().flex_1()).child(if self.removing {
                link_button("confirm-remove")
                    .text_sm()
                    .text_color(theme::danger())
                    .child("Remove; sessions and files stay")
                    .on_click(cx.listener(|this, _, _, cx| this.save(true, cx)))
            } else {
                link_button("remove-project")
                    .text_sm()
                    .text_color(theme::danger())
                    .child("Remove")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !this.pending {
                            this.removing = true;
                            cx.notify();
                        }
                    }))
            });
        }
        body.child(actions)
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        self.draft = false;
        self.conflict = None;
        self.error = None;
        self.removing = false;
        cx.notify();
    }

    pub(crate) fn refresh_places(&mut self, places: Vec<Place>, cx: &mut Context<Self>) {
        if self.has_draft() {
            return;
        }
        let previous = self.places.get(self.selected).cloned();
        let selected = previous.as_ref().map(|p| p.machine.clone());
        self.selected = selected
            .as_ref()
            .and_then(|name| places.iter().position(|p| &p.machine == name))
            .unwrap_or(0);
        let current = places.get(self.selected);
        let changed = previous.as_ref().map(|p| (&p.machine, p.client.endpoint()))
            != current.map(|p| (&p.machine, p.client.endpoint()));
        self.places = places;
        if changed {
            self.generation += 1;
            self.projects.clear();
            self.error = None;
            self.catalog = Catalog::Unsupported;
            self.load(cx);
        }
        cx.notify();
    }

    fn connection_controls(cx: &mut Context<Self>) -> Div {
        crate::root::connect::controls(cx, |_, scan, _, cx| {
            cx.emit(crate::root::ConnectRequest(scan));
        })
    }

    fn machines(&self, locked: bool, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_wrap()
            .gap_1p5()
            .children(self.places.iter().enumerate().map(|(index, place)| {
                let label = if place.local {
                    format!("{} (this Mac)", place.machine)
                } else {
                    place.machine.clone()
                };
                routines::chip(
                    format!("project-machine/{index}"),
                    &label,
                    index == self.selected,
                )
                .when(locked && index != self.selected, |c| c.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| this.select_machine(index, cx)))
            }))
    }
}

impl Render for ProjectManager {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let locked = self.pending || self.draft;
        let mut body = div()
            .w_full()
            .max_w(px(theme::MEASURE))
            .flex()
            .flex_col()
            .gap_8()
            .text_sm()
            .text_color(theme::text());
        if self.places.is_empty() {
            return page(
                ["projects-bar", "projects-page"],
                "Repositories",
                body.child(projects::note(
                    "No ev server is reachable. Connect a machine over SSH, or start ev serve locally.",
                )).child(Self::connection_controls(cx)),
                cx,
            );
        }
        let mut catalog = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(projects::heading("Machine", String::new()))
                    .child(Self::connection_controls(cx)),
            )
            .child(self.machines(locked, cx))
            .child(faint(if locked {
                "Save or cancel the draft before changing machines."
            } else {
                "Each machine keeps its own repositories; selected inputs become copied \
                 workspaces of them."
            }));
        if let Some(error) = &self.error {
            catalog = catalog.child(
                div()
                    .text_sm()
                    .text_color(theme::danger())
                    .child(error.clone()),
            );
        }
        body = body.child(catalog);
        if self.draft {
            body = body.child(self.form(cx));
        }
        let mut list = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(projects::heading("Repositories", String::new()))
            .child(self.catalog_notice());
        if self.catalog != Catalog::Loading && !self.projects.is_empty() {
            list = list.child(self.table(locked, cx));
        }
        let mut actions = div().flex().items_center().gap_2();
        if self.catalog == Catalog::Ready && !locked {
            actions = actions.child(
                button("new-project", true)
                    .debug_selector(|| "catalog-create".into())
                    .child(icons::icon(Icon::Plus, 13., theme::ground()))
                    .child("New repository")
                    .on_click(cx.listener(|this, _, _, cx| this.edit(None, cx))),
            );
        }
        if self.catalog != Catalog::Loading && !self.pending {
            actions = actions.child(
                button("reload-projects", false)
                    .debug_selector(|| "catalog-reload".into())
                    .child("Reload")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.load(cx);
                        cx.notify();
                    })),
            );
        }
        page(
            ["projects-bar", "projects-page"],
            "Repositories",
            body.child(list.child(actions)),
            cx,
        )
    }
}

/// A settings-like page: a quiet title in the window bar over a scrolling
/// body centered at the reading measure.
pub(crate) fn page(
    [bar, scroll]: [&'static str; 2],
    title: &'static str,
    body: Div,
    cx: &App,
) -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(theme::ground())
        .child(
            window_bar(bar, cx)
                .text_sm()
                .text_color(theme::muted())
                .child(div().debug_selector(|| "page-title".into()).child(title)),
        )
        .child(
            div()
                .id(scroll)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .border_t_1()
                .border_color(theme::border())
                .px_8()
                .pt_8()
                .pb_12()
                .flex()
                .flex_col()
                .items_center()
                .child(body),
        )
}

pub(crate) fn faint(text: &str) -> Div {
    div()
        .text_xs()
        .text_color(theme::faint())
        .child(text.to_string())
}
