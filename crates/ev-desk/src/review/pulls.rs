//! The compact pull request inbox of Changes.
//!
//! The list is only a list. Selecting a row opens one tab per pull request
//! (see [`super::pull`]); this page owns the repository scope and the page
//! reads, never a conversation.

use std::{sync::Arc, time::Duration};

use ev_draw::color::Paint;
use ev_live::github_pulls::{PageRequest, Reply, Request, Scope};
use ev_protocol::github_pulls::PullSummary;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};

use super::page::{state, text};
use super::pull::failure;
use super::summary::{Stamp, StateLook, age, now_ms, state_look};
use crate::{
    chrome::controls::{Button, Kind, button},
    icons::{self, Mark},
    theme::{Styles, Type, icon, radius, role, space},
};

struct Row {
    number: u64,
    title: String,
    /// The row's name, which its tab takes too.
    label: String,
    meta: String,
    look: StateLook,
    stamp: Stamp,
}

impl Row {
    fn new(row: &PullSummary, now: i64) -> Self {
        let look = state_look(&row.state);
        Self {
            number: row.number,
            title: row.title.clone(),
            label: format!("#{} {}", row.number, row.title),
            meta: format!(
                "#{} · {} · {}",
                row.number,
                row.author.login.as_deref().unwrap_or("Unknown author"),
                look.word
            ),
            look,
            stamp: Stamp::new(row.updated_at.as_deref().or(row.created_at.as_deref()), now),
        }
    }
}

#[derive(Default)]
pub(super) struct Pulls {
    scope: Option<Scope>,
    pages: Vec<Arc<Reply>>,
    /// The rows of those pages, spelled when a page arrives.
    rows: Vec<Row>,
    /// When the rows' ages were last written.
    aged: Option<ev_host::Time>,
    pending_page: Option<u64>,
    retry_at: Option<ev_host::Time>,
    retries: u32,
    page_error: Option<String>,
    /// The page the next read asks for. It stays set while that read is in
    /// flight and after it fails, so a retry asks for the same page instead
    /// of deriving one from rows that are still on screen.
    loading_page: Option<PageRequest>,
    /// Whether the read in flight is the repository resolution that comes
    /// before a page.
    resolving: bool,
    /// An explicit refresh asks the checkout for its repository again, so a
    /// changed origin starts a new scope instead of reading old pages.
    revalidate: bool,
}

impl Pulls {
    /// Keeps the list on screen and asks for its first page again. A reply
    /// replaces the rows once it arrives.
    pub(super) fn refresh(&mut self) {
        // a page read still in flight belongs to the old refresh: its answer
        // is no longer the one this list waits for
        self.pending_page = None;
        self.page_error = None;
        self.retries = 0;
        self.retry_at = None;
        self.loading_page = Some(PageRequest::First { revalidate: true });
        self.resolving = false;
        self.revalidate = true;
    }

    pub(super) fn scope(&self) -> Option<&Scope> {
        self.scope.as_ref()
    }

    pub(super) fn request(&mut self, ui: &mut Ui, root: &str, ticket: u64) -> Option<Request> {
        if self
            .scope
            .as_ref()
            .is_some_and(|scope| !scope.route.is_current())
        {
            *self = Self::default();
        }
        if self.pending_page.is_none() && self.page_error.is_none() {
            if let Some(at) = self.retry_at.filter(|at| *at > ui.now()) {
                ui.request_frame_at(at);
            } else {
                self.retry_at = None;
                if std::mem::take(&mut self.revalidate) {
                    self.pending_page = Some(ticket);
                    self.resolving = true;
                    return Some(Request::Resolve(root.to_owned()));
                }
                if self.scope.is_none() {
                    self.pending_page = Some(ticket);
                    self.resolving = true;
                    return Some(Request::Resolve(root.to_owned()));
                }
                if self.loading_page.is_none() && self.pages.is_empty() {
                    self.loading_page = Some(PageRequest::First { revalidate: false });
                }
                let page = self.loading_page.as_ref().map(|page| match page {
                    PageRequest::First { revalidate } => PageRequest::First {
                        revalidate: *revalidate,
                    },
                    PageRequest::More { page, paging } => PageRequest::More {
                        page: *page,
                        paging: paging.clone(),
                    },
                });
                if let Some((page, scope)) = page.zip(self.scope.as_ref()) {
                    self.pending_page = Some(ticket);
                    return Some(Request::Page(scope.clone(), page));
                }
            }
        }
        None
    }

    pub(super) fn answer(
        &mut self,
        now: ev_host::Time,
        ticket: u64,
        answer: crate::wiring::PullsAnswer,
    ) {
        if self.pending_page != Some(ticket) {
            return;
        }
        self.pending_page = None;
        let resolving = std::mem::take(&mut self.resolving);
        let valid = |repository: &str| {
            self.scope.as_ref().is_some_and(|scope| {
                scope.route.is_current()
                    && repository.eq_ignore_ascii_case(&format!(
                        "{}/{}",
                        scope.repository.owner, scope.repository.name
                    ))
            })
        };
        match answer.reply {
            Ok(answer) => match &*answer {
                Reply::Resolved(scope) if scope.route.is_current() => {
                    if self.scope.as_ref().is_some_and(|previous| {
                        !previous
                            .repository
                            .owner
                            .eq_ignore_ascii_case(&scope.repository.owner)
                            || !previous
                                .repository
                                .name
                                .eq_ignore_ascii_case(&scope.repository.name)
                    }) {
                        // the checkout now points at another repository: rows
                        // from the old one are not this refresh's answer
                        self.pages.clear();
                        self.rows.clear();
                    }
                    self.scope = Some(scope.clone());
                }
                Reply::PagingConflict(message) => {
                    self.page_error = Some(message.clone());
                    // the page sequence is no longer the one this list was
                    // reading: the retry starts the list again
                    self.loading_page = Some(PageRequest::First { revalidate: true });
                }
                Reply::Page(page) if valid(&page.repository) => {
                    if page.source.as_deref() == Some("loading") {
                        if self.retries == 3 {
                            self.page_error = Some("GitHub has not answered yet.".into());
                        } else {
                            self.retry_at = Some(now + Duration::from_millis(250 << self.retries));
                            self.retries += 1;
                            if self.loading_page.is_none() {
                                self.loading_page = Some(PageRequest::First { revalidate: false });
                            }
                        }
                        return;
                    }
                    self.retries = 0;
                    self.loading_page = None;
                    if page.page.unwrap_or(1) == 1 {
                        self.pages.clear();
                    }
                    self.pages.push(answer);
                    self.spell_rows();
                }
                _ => {
                    self.page_error =
                        Some("The GitHub repository changed. Refresh to try again.".into());
                    // a page from a repository this list did not ask for is
                    // not part of its sequence: resolve and start over
                    self.revalidate = true;
                    self.loading_page = Some(PageRequest::First { revalidate: true });
                }
            },
            Err(error) => {
                self.page_error = Some(error.to_string());
                if resolving {
                    self.revalidate = true;
                }
                if self.loading_page.is_none() {
                    self.loading_page = Some(PageRequest::First { revalidate: true });
                }
            }
        }
    }

    /// The pages' rows in order, each pull request once.
    fn spell_rows(&mut self) {
        let now = now_ms();
        let mut seen = std::collections::HashSet::new();
        self.rows = self
            .pages
            .iter()
            .filter_map(|reply| match reply.as_ref() {
                Reply::Page(page) => Some(&page.items),
                _ => None,
            })
            .flatten()
            .filter(|row| seen.insert(row.number))
            .map(|row| Row::new(row, now))
            .collect();
    }

    fn age_rows(&mut self, at: ev_host::Time) {
        let Some(last) = self.aged else {
            self.aged = Some(at);
            return;
        };
        if at >= last + Duration::from_secs(60) {
            self.aged = Some(at);
            let now = now_ms();
            for row in &mut self.rows {
                row.stamp.age(now);
            }
        }
    }

    /// Draws the inbox. Returns the selected row, which opens its own tab.
    #[allow(clippy::too_many_lines)] // the list and its error lanes share one frame
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        styles: &Styles,
        marks: &mut Vec<Mark>,
    ) -> Option<(u64, String)> {
        if self.pages.is_empty()
            && let Some(error) = &self.page_error
        {
            if retry(ui, styles, error, "Retry") {
                self.page_error = None;
                if self.loading_page.is_none() {
                    self.loading_page = Some(PageRequest::First { revalidate: true });
                }
                ui.request_frame();
            }
            return None;
        }
        if self
            .scope
            .as_ref()
            .is_some_and(|scope| !scope.route.is_current())
        {
            state(ui, styles, "The machine connection changed…");
            return None;
        }
        let shown = self.pages.last();
        let Some(Reply::Page(page)) = shown.map(AsRef::as_ref) else {
            loading(
                ui,
                styles,
                if self.retries > 0 {
                    "GitHub is loading pull requests…"
                } else {
                    "Loading pull requests…"
                },
            );
            return None;
        };
        // whether there is more, and the page to ask for unless it is the
        // first one again. The request itself is built on the click.
        let (more, next) = match page.has_more {
            Some(more) => (more, None),
            None if page.source.as_deref() == Some("warm") && !page.items.is_empty() => {
                (true, None)
            }
            None => (page.next.is_some(), page.next),
        };
        let paging = &page.paging;
        if self.pages.len() == 1 && page.items.is_empty() && !more {
            state(ui, styles, "No open pull requests.");
            return None;
        }
        self.age_rows(ui.now());
        let mut open = None;
        let list = Style::column()
            .size(Sizing::grow_between(0.0, WIDTH), Sizing::GROW)
            .padding(Edges::xy(space::S8, space::S8))
            .gap(space::S2);
        let page = Style::column()
            .size(Sizing::GROW, Sizing::GROW)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("pull-inbox"), &page, |ui| {
            ui.scroll(Id::new("pull-list"), &list, |ui| {
                for row in &self.rows {
                    let id = Id::new("pull").with(row.number);
                    let style = row_style();
                    let style = if ui.hovered() == Some(ui.scoped(id)) {
                        style.fill(Paint::indexed(role::FILL_1))
                    } else {
                        style
                    };
                    let response = ui.control(id, Role::Button, &row.label, &style, |ui, _| {
                        let mark = Style::row().padding(Edges {
                            left: 0.0,
                            right: 0.0,
                            top: space::S2,
                            bottom: 0.0,
                        });
                        ui.container(Id::new("state"), &mark, |ui| {
                            let look = row.look;
                            icons::declare(ui, marks, Id::new("i"), look.icon, icon::ROW, look.ink);
                        });
                        let words = Style::column()
                            .size(Sizing::GROW, Sizing::FIT)
                            .gap(space::S2);
                        ui.container(Id::new("words"), &words, |ui| {
                            text(ui, styles, "title", &row.title, Type::UI, role::TEXT, false);
                            text(
                                ui,
                                styles,
                                "meta",
                                &row.meta,
                                Type::LABEL,
                                role::TEXT_2,
                                false,
                            );
                        });
                        // the age sits on the title's line
                        let first = Style::row()
                            .size(Sizing::FIT, Sizing::Fixed(Type::UI.line))
                            .align(Align::Start, Align::Center);
                        ui.container(Id::new("when"), &first, |ui| {
                            age(ui, styles, Id::new("age"), &row.stamp);
                        });
                    });
                    if response.clicked() {
                        open = Some((row.number, row.title.clone()));
                    }
                }
                if let Some(error) = &self.page_error {
                    if retry(ui, styles, error, "Retry list") {
                        self.page_error = None;
                        // the failed read stays the next one: a refresh retries
                        // its first page even though older rows still show
                        if self.loading_page.is_none() {
                            self.loading_page = Some(PageRequest::First { revalidate: true });
                        }
                    }
                } else if more
                    && button(
                        ui,
                        styles,
                        None,
                        Id::new("more"),
                        Button::new(Kind::Secondary, "Load More")
                            .enabled(self.pending_page.is_none() && self.loading_page.is_none()),
                    )
                {
                    self.loading_page = Some(next.map_or(
                        PageRequest::First { revalidate: true },
                        |page| PageRequest::More {
                            page,
                            paging: paging.clone(),
                        },
                    ));
                }
            });
        });
        open
    }
}

fn row_style() -> Style {
    Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(space::S12, space::S8))
        .gap(space::S12)
        .radius(radius::CONTROL)
}

/// The list's shape while its first page is out.
fn loading(ui: &mut Ui, styles: &Styles, message: &str) {
    let page = Style::column()
        .size(Sizing::GROW, Sizing::GROW)
        .align(Align::Start, Align::Center);
    let list = Style::column()
        .size(Sizing::grow_between(0.0, 640.0), Sizing::FIT)
        .padding(Edges::xy(space::S8, space::S8));
    ui.container(Id::new("pull-loading"), &page, |ui| {
        ui.container(Id::new("rows"), &list, |ui| {
            ui.container(Id::new("said"), &row_style(), |ui| {
                text(ui, styles, "label", message, Type::UI, role::TEXT_2, true);
            });
            for (index, width) in [62.0, 48.0, 56.0].into_iter().enumerate() {
                ui.container(Id::new("row").with(index as u64), &row_style(), |ui| {
                    let bar = |width, height| {
                        Style::row()
                            .size(width, Sizing::Fixed(height))
                            .radius(radius::SMALL)
                            .fill(Paint::indexed(role::FILL_1))
                    };
                    ui.container(
                        Id::new("icon"),
                        &bar(Sizing::Fixed(icon::ROW), icon::ROW),
                        |_| {},
                    );
                    let words = Style::column()
                        .size(Sizing::GROW, Sizing::FIT)
                        .gap(space::S8);
                    ui.container(Id::new("words"), &words, |ui| {
                        let title = bar(Sizing::Percent(width), space::S12);
                        ui.container(Id::new("title"), &title, |_| {});
                        let meta = bar(Sizing::Percent(width / 2.0), space::S8);
                        ui.container(Id::new("meta"), &meta, |_| {});
                    });
                });
            }
        });
    });
}

/// The list keeps to a readable column on wide windows.
const WIDTH: f32 = 640.0;

fn retry(ui: &mut Ui, styles: &Styles, message: &str, label: &str) -> bool {
    let mut clicked = false;
    // over the list's column, whether or not it shows
    let outer = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(0.0, space::S8))
        .align(Align::Center, Align::Start);
    ui.container(Id::new("pull-error"), &outer, |ui| {
        let column = Style::row()
            .size(Sizing::grow_between(0.0, WIDTH), Sizing::FIT)
            .padding(Edges::xy(space::S8, 0.0));
        ui.container(Id::new("column"), &column, |ui| {
            let again = Button::new(Kind::Secondary, label);
            clicked = failure(ui, styles, message, false, Id::new("retry"), again);
        });
    });
    clicked
}
