//! Organizational project catalog: name and description, independent of repositories.
use crate::{editor::Editor, project_manager::Place, theme};
use ev_client::WorkProject;
use gpui::{App, Context, Entity, EventEmitter, Window, div, prelude::*};

#[derive(Clone)]
pub struct Changed {
    pub machine: String,
    pub projects: Vec<WorkProject>,
}
pub struct Repositories;
pub struct Manager {
    places: Vec<Place>,
    selected: usize,
    projects: Vec<WorkProject>,
    original: Option<WorkProject>,
    draft_id: Option<String>,
    name: Entity<Editor>,
    description: Entity<Editor>,
    pending: bool,
    generation: u64,
    error: Option<String>,
    removing: bool,
}
impl EventEmitter<Changed> for Manager {}
impl EventEmitter<Repositories> for Manager {}
impl Manager {
    pub fn new(places: Vec<Place>, cx: &mut Context<Self>) -> Self {
        let selected = places.iter().position(|p| p.local).unwrap_or(0);
        let mut this = Self {
            places,
            selected,
            projects: Vec::new(),
            original: None,
            draft_id: None,
            name: cx.new(|cx| Editor::new("Project name", cx).single_line()),
            description: cx.new(|cx| Editor::new("Description (optional)", cx)),
            pending: false,
            generation: 0,
            error: None,
            removing: false,
        };
        this.load(cx);
        this
    }
    pub fn has_draft(&self, _: &App) -> bool {
        self.draft_id.is_some() || self.pending
    }
    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(place) = self.places.get(self.selected).cloned() else {
            return;
        };
        self.generation += 1;
        let generation = self.generation;
        self.pending = true;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { place.client.work_projects().map_err(|e| e.to_string()) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if generation != this.generation {
                    return;
                }
                this.pending = false;
                match result {
                    Ok(projects) => {
                        this.projects = projects;
                        this.error = None;
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn edit(&mut self, project: Option<WorkProject>, cx: &mut Context<Self>) {
        self.draft_id = Some(
            project
                .as_ref()
                .map_or_else(ev_client::new_input_id, |p| p.id.clone()),
        );
        self.name.update(cx, |e, cx| {
            e.set_text(project.as_ref().map_or("", |p| p.name.as_str()), cx);
        });
        self.description.update(cx, |e, cx| {
            e.set_text(
                project
                    .as_ref()
                    .and_then(|p| p.description.as_deref())
                    .unwrap_or_default(),
                cx,
            );
        });
        self.original = project;
        self.removing = false;
        self.error = None;
        cx.notify();
    }
    fn restore(&mut self, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        let Some(previous) = self.original.clone().filter(|p| p.archived) else {
            return;
        };
        let Some(place) = self.places.get(self.selected).cloned() else {
            return;
        };
        self.pending = true;
        let desired = WorkProject {
            archived: false,
            ..previous.clone()
        };
        cx.spawn(async move |this, cx| {
            let machine = place.machine;
            let result = cx.background_executor().spawn(async move {
                match place.client.put_work_project(&desired, Some(&previous)) {
                    Ok(_) => {},
                    Err(error) => {
                        let records = place.client.work_projects().map_err(|e| e.to_string())?;
                        if !records.iter().any(|p| p == &desired) { return Err(format!("{error}. Reload and confirm the changed record; no concurrent edit was overwritten.")); }
                    }
                }
                place.client.work_projects().map_err(|e| e.to_string())
            }).await;
            let _ = this.update(cx, |this, cx| {
                this.pending = false;
                match result {
                    Ok(projects) => {
                        this.projects.clone_from(&projects); this.original = None; this.draft_id = None;
                        cx.emit(Changed { machine, projects });
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        }).detach();
    }

    fn save(&mut self, remove: bool, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        let Some(place) = self.places.get(self.selected).cloned() else {
            return;
        };
        let Some(id) = self.draft_id.clone() else {
            return;
        };
        let name = self.name.read(cx).text().trim().to_owned();
        if name.is_empty() {
            self.error = Some("Enter a project name.".into());
            cx.notify();
            return;
        }
        let description = self.description.read(cx).text().trim().to_owned();
        let definition = WorkProject {
            archived: self.original.as_ref().is_some_and(|p| p.archived),
            id,
            name,
            description: (!description.is_empty()).then_some(description),
        };
        let original = self.original.clone();
        let generation = self.generation;
        self.pending = true;
        self.name.update(cx, |e, cx| e.set_enabled(false, cx));
        self.description
            .update(cx, |e, cx| e.set_enabled(false, cx));
        cx.spawn(async move |this, cx| {
            let machine = place.machine;
            let result = cx.background_executor().spawn(async move {
                if remove { place.client.remove_work_project(original.as_ref().ok_or("No project selected")?).map_err(|e| e.to_string())?; }
                else { place.client.put_work_project(&definition, original.as_ref()).map_err(|e| e.to_string())?; }
                place.client.work_projects().map_err(|e| e.to_string())
            }).await;
            let _ = this.update(cx, |this, cx| {
                if generation != this.generation { return; }
                this.pending = false;
                this.name.update(cx, |e, cx| e.set_enabled(true, cx));
                this.description.update(cx, |e, cx| e.set_enabled(true, cx));
                match result {
                    Ok(projects) => { this.projects.clone_from(&projects); this.draft_id = None; this.original = None; this.removing = false; this.error = None; cx.emit(Changed { machine, projects }); }
                    Err(error) => this.error = Some(format!("{error}. Your draft is retained. Cancel and reopen to review the current catalog before retrying.")),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }
}
impl Render for Manager {
    #[allow(clippy::too_many_lines)] // keep the catalog and its small editing form together.
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div()
            .w_full()
            .max_w(gpui::px(520.))
            .flex()
            .flex_col()
            .gap_4();
        let mut machines = div().flex().gap_2();
        for (index, place) in self.places.iter().enumerate() {
            machines = machines.child(
                button(("project-machine", index), place.machine.clone())
                    .when(index == self.selected, |d| d.bg(theme::selected()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.has_draft(cx) && index != this.selected {
                            this.selected = index;
                            this.projects.clear();
                            this.error = None;
                            this.load(cx);
                            cx.notify();
                        }
                    })),
            );
        }
        body = body.child(machines);
        for (index, project) in self.projects.iter().enumerate() {
            let project = project.clone();
            body = body.child(
                button(
                    ("work-project", index),
                    if project.archived {
                        format!("{} (archived)", project.name)
                    } else {
                        project.name.clone()
                    },
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.pending && this.draft_id.is_none() {
                        this.edit(Some(project.clone()), cx);
                    }
                })),
            );
        }
        if self.draft_id.is_some() {
            body = body
                .child(div().text_sm().child("Name"))
                .child(crate::routines::input(&self.name, 36.))
                .child(div().text_sm().child("Description (optional)"))
                .child(crate::routines::input(&self.description, 76.))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            button(
                                "project-save",
                                if self.pending { "Saving..." } else { "Save" },
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.save(false, cx))),
                        )
                        .child(button("project-cancel", "Cancel").on_click(cx.listener(
                            |this, _, _, cx| {
                                if !this.pending {
                                    this.draft_id = None;
                                    this.original = None;
                                    this.removing = false;
                                    this.load(cx);
                                    cx.notify();
                                }
                            },
                        )))
                        .when(self.original.as_ref().is_some_and(|p| p.archived), |d| {
                            d.child(
                                button("project-restore", "Restore project")
                                    .on_click(cx.listener(|this, _, _, cx| this.restore(cx))),
                            )
                        })
                        .when(self.original.is_some(), |d| {
                            d.child(
                                button(
                                    "project-delete",
                                    if self.removing {
                                        "Confirm delete"
                                    } else {
                                        "Delete"
                                    },
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        if this.removing {
                                            this.save(true, cx);
                                        } else {
                                            this.removing = true;
                                            cx.notify();
                                        }
                                    },
                                )),
                            )
                        }),
                );
        } else {
            body = body.child(
                button("project-create", "New project").on_click(cx.listener(|this, _, _, cx| {
                    if !this.pending {
                        this.edit(None, cx);
                    }
                })),
            );
        }
        div().size_full().bg(theme::ground()).p_8().flex().flex_col().items_start().gap_4().text_color(theme::text())
            .child(div().text_2xl().child("Projects"))
            .child(div().text_sm().text_color(theme::muted()).child("Organize sessions. Repositories and folders are optional working-copy inputs, selected when writing a prompt."))
            .child(body)
            .children(self.error.as_ref().map(|e| div().text_color(theme::danger()).child(e.clone())))
            .child(button("manage-repositories", "Repositories").on_click(cx.listener(|_, _, _, cx| cx.emit(Repositories))))
    }
}

fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<gpui::SharedString>,
) -> gpui::Stateful<gpui::Div> {
    crate::cards::button(id, false).child(label.into())
}
