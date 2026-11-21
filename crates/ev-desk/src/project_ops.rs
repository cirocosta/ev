//! A project's page in the window: it opens from the project filter's
//! "Project page", asks the data plane for the repositories of the
//! project's sessions, watches the memory of each while it shows, and
//! closes with "Back to app" or when another page takes the window.

use std::sync::Arc;

use ev_live::{MemoryScope, ProjectRepo};
use ev_ui::Ui;

use crate::app::Desk;
use crate::chrome::project::{self, ProjectPage, Repo};
use crate::memory_ops::Owner;
use crate::wiring::Mail;

impl Desk {
    /// Opens the page of project `id` in place of the session area. The
    /// machine page and the Archives page close.
    pub fn open_project_page(&mut self, id: &str) {
        if self.project_page.as_ref().is_some_and(|p| *p.id == *id) {
            return;
        }
        self.close_archives();
        self.close_machine_page();
        self.set_settings_open(false);
        let name: Arc<str> = id.into();
        self.project_asks += 1;
        let ticket = self.project_asks;
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        self.wiring.hub().project_repositories(id, move |repos| {
            inbox.push(Mail::ProjectRepos(ticket, repos), &waker);
        });
        self.project_page = Some(ProjectPage {
            id: id.into(),
            name,
            ticket,
            repos: None,
            catalog: 0,
            scrolled: false,
        });
        self.again = true;
    }

    /// Opens a project page named `name` over `repos` without asking
    /// for them: a screenshot's pose.
    pub fn pose_project_page(&mut self, name: &str, repos: &[ProjectRepo]) {
        self.close_archives();
        self.close_machine_page();
        self.set_settings_open(false);
        self.project_asks += 1;
        let count = repos.len();
        self.project_page = Some(ProjectPage {
            id: name.into(),
            name: name.into(),
            ticket: self.project_asks,
            repos: Some(repos.iter().map(|r| Repo::new(r.clone(), count)).collect()),
            catalog: u64::MAX,
            scrolled: false,
        });
        self.again = true;
    }

    /// Closes the project page: its watches end.
    pub fn close_project_page(&mut self) {
        if self.project_page.take().is_some() {
            self.again = true;
        }
    }

    /// The project whose page shows, by id.
    pub fn project_page(&self) -> Option<&str> {
        self.project_page.as_ref().map(|p| &*p.id)
    }

    /// The repositories the project page shows a panel for, once known.
    pub fn project_page_repositories(&self) -> Option<Vec<Arc<str>>> {
        let repos = self.project_page.as_ref()?.repos.as_ref()?;
        Some(
            repos
                .iter()
                .map(|r| Arc::clone(&r.repo.repository))
                .collect(),
        )
    }

    /// The data plane's answer: the repositories of the page that asked.
    pub(crate) fn project_repositories(&mut self, ticket: u64, repos: &Arc<[ProjectRepo]>) {
        let Some(page) = self.project_page.as_mut().filter(|p| p.ticket == ticket) else {
            return;
        };
        let count = repos.len();
        page.repos = Some(repos.iter().map(|r| Repo::new(r.clone(), count)).collect());
        self.again = true;
    }

    /// Keeps the page's memory up to date while it shows; another page
    /// that took the window closes it.
    pub(crate) fn sync_project_page(&mut self) {
        if self.project_page.is_none() {
            return;
        }
        let taken = self.settings_open
            || self.start.is_some()
            || self.archives.is_some()
            || self.machine_page.is_some();
        if taken {
            self.close_project_page();
            return;
        }
        let hub = self.wiring.hub();
        // the name follows the catalog, which may answer after the page
        // opened
        let catalog = hub.projects();
        if let Some(page) = self.project_page.as_mut()
            && page.catalog != catalog.generation()
        {
            let (projects, generation) = catalog.load_with_generation();
            page.catalog = generation;
            if let Some(name) = projects.name_of(&page.id)
                && *name != *page.name
            {
                page.name = name.into();
            }
        }
        let mut notices = Vec::new();
        let repos = self.project_page.as_mut().and_then(|p| p.repos.as_mut());
        for repo in repos.into_iter().flatten() {
            repo.memory.show_scope(hub, &scope_of(&repo.repo));
            repo.memory.sync();
            notices.extend(repo.memory.take_answers());
        }
        for notice in notices {
            self.notify_at(crate::app::NoticeHost::Window, notice);
        }
    }

    /// Whether a panel of the page has rows it has not shown.
    pub(crate) fn project_page_wants_frame(&self) -> bool {
        self.project_page
            .as_ref()
            .and_then(|p| p.repos.as_ref())
            .is_some_and(|repos| repos.iter().any(|r| r.memory.stale()))
    }

    /// Declares the page in the main column.
    pub(crate) fn declare_project_page(&mut self, ui: &mut Ui) {
        let width = self.page_width(ui);
        let Some(page) = self.project_page.as_mut() else {
            return;
        };
        let mut out = project::declare(ui, &self.styles, &mut self.marks, page, width);
        if out.scrolled != page.scrolled {
            page.scrolled = out.scrolled;
            self.again = true;
        }
        if let Some((from, area)) = out.marks {
            self.mark_clips.push((from, usize::MAX, area));
        }
        let owner = out
            .memory
            .as_ref()
            .and_then(|(at, _)| page.repos.as_ref()?.get(*at))
            .map(|repo| Owner::Project(scope_of(&repo.repo)));
        if let (Some(owner), Some((_, send))) = (owner, out.memory.take()) {
            self.memory_send(&owner, send);
        }
        if out.back {
            self.close_project_page();
        }
    }
}

/// The memory scope of a repository of a project.
pub(crate) fn scope_of(repo: &ProjectRepo) -> MemoryScope {
    MemoryScope::Project {
        machine: Arc::clone(&repo.machine),
        key: Arc::clone(&repo.repository),
    }
}
