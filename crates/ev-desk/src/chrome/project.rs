//! A project's page: the memory every session of the project starts
//! with, as a full-window page on the page shell ([`super::page_shell`]),
//! the project's name as its title. The server keeps a project's facts by
//! repository, so the page holds one Memory section per repository of
//! the project's sessions (the old viewer's project memory page, one
//! repository each: `144c5067:crates/ev-view/src/memory.rs`,
//! `ProjectMemory`), each the panel of the session's Details in that
//! repository's scope.

use std::sync::Arc;

use ev_live::ProjectRepo;
use ev_ui::{Id, Ui};

use super::memory::{Panel, Place, Send};
use super::page_shell::{self, Shell};
use crate::icons::Mark;
use crate::theme::{Styles, Type, bleed, role};

/// What the page says when no session of the project has a repository.
pub const NO_REPOSITORY: &str =
    "Project memory needs a repository: no session of this project works in one.";

/// The page's state while it is open.
pub struct ProjectPage {
    /// The project's catalog id.
    pub id: Arc<str>,
    pub name: Arc<str>,
    /// The ask of the project's repositories that the page waits for: an
    /// answer with another ticket is dropped.
    pub ticket: u64,
    /// The repositories, once the data plane answered, each with its
    /// panel and the words of its section.
    pub repos: Option<Vec<Repo>>,
    /// The generation of the catalog the name was read from.
    pub catalog: u64,
    /// The page was scrolled in its last frame. Layout only.
    pub scrolled: bool,
}

/// A repository of the project and its memory.
pub struct Repo {
    pub repo: ProjectRepo,
    pub memory: Panel,
    title: String,
    help: String,
}

impl Repo {
    /// The section of `repo`, among `count` of the project.
    pub fn new(repo: ProjectRepo, count: usize) -> Self {
        let title = if count > 1 {
            format!("Memory \u{b7} {}", repo.repository)
        } else {
            "Memory".to_owned()
        };
        let help = format!(
            "Facts every session in {} starts with, on every machine.",
            repo.repository
        );
        Self {
            repo,
            memory: Panel::default(),
            title,
            help,
        }
    }
}

/// What the reader did in the page in one frame.
#[derive(Default)]
pub struct Out {
    pub back: bool,
    /// A change of a repository's memory to send: its index and the
    /// change.
    pub memory: Option<(usize, Send)>,
    /// The first palette mark the page declared and the node that clips
    /// the marks.
    pub marks: Option<(usize, Id)>,
    pub scrolled: bool,
}

type Cx<'a> = (&'a mut Vec<Mark>, &'a mut ProjectPage, &'a mut Out);

/// Declares the page for one frame, `width` wide.
pub fn declare(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    page: &mut ProjectPage,
    width: f32,
) -> Out {
    let mut out = Out::default();
    let first = marks.len();
    let name = Arc::clone(&page.name);
    let shell = Shell {
        title: &name,
        description: None,
        bleed: bleed::CHROME,
        side: None,
        key: 0,
        scroll_to: None,
        footed: false,
        width,
        action: None,
        secondary_action: None,
        notice: None,
        back: true,
    };
    let shown = page_shell::page(
        ui,
        styles,
        &shell,
        &mut (marks, page, &mut out),
        (
            |_: &mut Ui, _: &mut Cx| {},
            |ui: &mut Ui, (marks, page, out): &mut Cx| body(ui, styles, marks, page, out),
            |_: &mut Ui, _: &mut Cx| {},
        ),
    );
    out.back = shown.back;
    out.scrolled = shown.scrolled;
    out.marks = shown.scroll.map(|clip| (first, clip));
    out
}

/// One Memory section per repository, or the line that says there is
/// none.
fn body(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    page: &mut ProjectPage,
    out: &mut Out,
) {
    let Some(repos) = page.repos.as_mut() else {
        return;
    };
    let edge = (bleed::CHROME, true);
    if repos.is_empty() {
        page_shell::words(
            ui,
            Id::new("no-repository"),
            NO_REPOSITORY,
            &page_shell::typed(styles, Type::UI, role::TEXT_3),
            edge,
        );
        return;
    }
    let help = page_shell::typed(styles, Type::LABEL, role::TEXT_2);
    let place = Place {
        session: false,
        scope: "this project",
    };
    for (at, repo) in repos.iter_mut().enumerate() {
        ui.scope(Id::new("repo").with(at as u64), |ui| {
            page_shell::section(ui, styles, ("memory", bleed::CHROME), &repo.title, |ui| {
                page_shell::words(ui, Id::new("help"), &repo.help, &help, edge);
                let shown = super::memory::show(ui, styles, marks, &mut repo.memory, &place);
                if let Some(send) = shown.send {
                    out.memory = Some((at, send));
                }
            });
        });
    }
}
