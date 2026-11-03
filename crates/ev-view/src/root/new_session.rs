use super::{Page, Root, starting::Plan};
use gpui::{AppContext as _, Context};

impl Root {
    pub(super) fn project_receives(&self, key: &str, machine: Option<&str>) -> bool {
        let Some(id) = key.strip_prefix(super::listing::PROJECT_PREFIX) else {
            return true;
        };
        self.machines.as_ref().is_ok_and(|machines| {
            machines
                .iter()
                .filter(|m| {
                    machine.is_none_or(|name| name == m.server.machine)
                        && m.stale.is_none()
                        && m.sessions.is_ok()
                })
                .any(|m| {
                    m.work_projects
                        .as_ref()
                        .is_ok_and(|projects| projects.iter().any(|p| p.id == id && !p.archived))
                })
        })
    }

    pub(super) fn project_label(&self, key: &str) -> String {
        if let Some(id) = key.strip_prefix(super::listing::PROJECT_PREFIX) {
            return self
                .machines
                .as_ref()
                .ok()
                .into_iter()
                .flatten()
                .flat_map(|m| m.work_projects.iter().flatten())
                .find(|p| p.id == id)
                .map_or_else(|| "Project unavailable".into(), |p| p.name.clone());
        }
        super::project_name(key)
    }

    pub(super) fn show_work_projects(&mut self, cx: &mut Context<Self>) {
        let places = self.directory_places();
        let page = self
            .work_project_manager
            .clone()
            .unwrap_or_else(|| cx.new(|cx| crate::work_project_manager::Manager::new(places, cx)));
        self.work_project_manager = Some(page.clone());
        let events = vec![cx.subscribe(
            &page,
            |root, _, changed: &crate::work_project_manager::Changed, cx| {
                if let Ok(machines) = &mut root.machines
                    && let Some(m) = machines
                        .iter_mut()
                        .find(|m| m.server.machine == changed.machine)
                {
                    m.work_projects = Ok(changed.projects.clone());
                }
                root.replace_projects();
                cx.notify();
            },
        )];
        self.show_page(Page::WorkProjects(page), events, cx);
    }

    pub(super) fn draft_for_project(
        &mut self,
        key: &str,
        machine: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let reachable = machine.is_none_or(|name| {
            self.machines.as_ref().is_ok_and(|machines| {
                machines
                    .iter()
                    .any(|m| m.server.machine == name && m.stale.is_none() && m.sessions.is_ok())
            })
        });
        if !reachable || !self.project_receives(key, machine) {
            self.report(
                "failed",
                "Could not start filtered session",
                "The selected project is not available on the selected machine. Change the filters or reconnect; no draft was rerouted.",
                cx,
            );
            return;
        }
        if (key != super::listing::GENERAL_KEY || machine.is_some())
            && self
                .new_session
                .as_ref()
                .is_some_and(|page| page.read(cx).has_draft(cx))
        {
            self.report(
                "info",
                "Existing session draft retained",
                "Finish or discard the existing draft before starting with different filters. Its context was not changed.",
                cx,
            );
            self.show_new_session(cx);
            return;
        }
        if !self.leave_archive_review(cx) {
            return;
        }
        let project = key
            .strip_prefix(super::listing::PROJECT_PREFIX)
            .and_then(|id| {
                self.machines
                    .as_ref()
                    .ok()?
                    .iter()
                    .filter(|m| {
                        machine.is_none_or(|name| name.is_empty() || m.server.machine == name)
                            && m.stale.is_none()
                            && m.sessions.is_ok()
                    })
                    .find_map(|m| {
                        Some((
                            m.server.machine.clone(),
                            m.work_projects
                                .as_ref()
                                .ok()?
                                .iter()
                                .find(|p| p.id == id && !p.archived)?
                                .clone(),
                        ))
                    })
            });
        self.show_new_session(cx);
        if let Some(machine) = machine
            && let Some(page) = &self.new_session
        {
            page.update(cx, |page, cx| page.select_machine(machine, cx));
        }
        if let Some((machine, project)) = project
            && let Some(page) = &self.new_session
        {
            page.update(cx, |page, cx| page.seed_project(&machine, project, cx));
        }
    }

    pub(super) fn show_new_session(&mut self, cx: &mut Context<Self>) {
        if !self.leave_archive_review(cx) {
            return;
        }
        let places = self.directory_places();
        let page = self.new_session.clone().unwrap_or_else(|| {
            cx.new(|cx| crate::new_session::NewSession::new(places.clone(), cx))
        });
        page.update(cx, |page, cx| {
            page.refresh_places(places, cx);
            page.focus_prompt(cx);
        });
        self.new_session = Some(page.clone());
        let events = vec![cx.subscribe(
            &page,
            |root, draft, submit: &crate::new_session::Submit, cx| {
                let plan = if submit.inputs.is_empty() {
                    Plan::Plain(submit.create.clone())
                } else {
                    Plan::Volume {
                        create: submit.create.clone(),
                        inputs: submit.inputs.clone(),
                        request: None,
                    }
                };
                if root.start_setup_with_origin(
                    submit.machine.clone(),
                    submit.client.clone(),
                    plan,
                    Some(submit.first.clone()),
                    Some(crate::session::initial::Origin {
                        view: submit.composer.clone(),
                        images: submit.images.clone(),
                        uploaded: Vec::new(),
                    }),
                    cx,
                ) {
                    draft.update(cx, crate::new_session::NewSession::accepted);
                    root.new_session = None;
                } else {
                    draft.update(cx, crate::new_session::NewSession::rejected);
                }
            },
        )];
        self.show_page(Page::NewSession(page), events, cx);
    }
}
