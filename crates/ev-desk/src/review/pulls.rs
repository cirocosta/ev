//! The read-only pull request mode of Changes.
use std::{sync::Arc, time::Duration};

use ev_draw::color::Paint;
use ev_live::{
    RequestError,
    github_pulls::{PageRequest, Reply, Request, Scope},
};
use ev_protocol::github_pulls::{Comment, PullConversation};
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};

use super::page::{column, rule, state, text};
use crate::{
    chrome::controls::{Button, Kind, button},
    theme::{Styles, Type, radius, role, space},
};

#[derive(Default)]
pub(super) struct Pulls {
    scope: Option<Scope>,
    pages: Vec<Arc<Reply>>,
    detail: Option<Arc<Reply>>,
    selected: Option<u64>,
    pending_page: Option<u64>,
    pending_detail: Option<u64>,
    retry_at: Option<ev_host::Time>,
    retries: u32,
    page_error: Option<String>,
    paging_conflict: bool,
    detail_error: Option<String>,
    loading_page: Option<PageRequest>,
    pub(super) start: Option<(Scope, u64)>,
}

impl Pulls {
    pub(super) fn refresh(&mut self) {
        *self = Self {
            loading_page: Some(PageRequest::First { revalidate: true }),
            ..Self::default()
        };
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
                let request = match &self.scope {
                    None => Some(Request::Resolve(root.to_owned())),
                    Some(scope) => self
                        .loading_page
                        .take()
                        .or_else(|| {
                            self.pages
                                .is_empty()
                                .then_some(PageRequest::First { revalidate: false })
                        })
                        .map(|page| Request::Page(scope.clone(), page)),
                };
                if let Some(request) = request {
                    self.pending_page = Some(ticket);
                    return Some(request);
                }
            }
        }
        let scope = self.scope.as_ref()?;
        let number = self.selected.filter(|_| {
            self.pending_detail.is_none() && self.detail.is_none() && self.detail_error.is_none()
        })?;
        self.pending_detail = Some(ticket);
        Some(Request::Conversation(scope.clone(), number))
    }

    pub(super) fn answer(
        &mut self,
        now: ev_host::Time,
        ticket: u64,
        answer: Result<Arc<Reply>, RequestError>,
    ) {
        let page_lane = self.pending_page == Some(ticket);
        if page_lane {
            self.pending_page = None;
        } else if self.pending_detail == Some(ticket) {
            self.pending_detail = None;
        } else {
            return;
        }
        let valid = |repository: &str| {
            self.scope.as_ref().is_some_and(|scope| {
                scope.route.is_current()
                    && repository.eq_ignore_ascii_case(&format!(
                        "{}/{}",
                        scope.repository.owner, scope.repository.name
                    ))
            })
        };
        match answer {
            Ok(answer) => match &*answer {
                Reply::Resolved(scope) if scope.route.is_current() => {
                    self.scope = Some(scope.clone());
                }
                Reply::PagingConflict(message) if page_lane => {
                    self.page_error = Some(message.clone());
                    self.paging_conflict = true;
                }
                Reply::Page(page) if valid(&page.repository) => {
                    if page.source.as_deref() == Some("loading") {
                        if self.retries == 3 {
                            self.page_error = Some("GitHub has not answered yet.".into());
                        } else {
                            self.retry_at = Some(now + Duration::from_millis(250 << self.retries));
                            self.retries += 1;
                            self.loading_page = Some(PageRequest::First { revalidate: false });
                        }
                        return;
                    }
                    self.retries = 0;
                    if page.page.unwrap_or(1) == 1 {
                        self.pages.clear();
                    }
                    self.pages.push(answer);
                }
                Reply::Conversation(conversation)
                    if valid(&conversation.repository)
                        && self.selected == Some(conversation.item.summary.number) =>
                {
                    self.detail = Some(answer);
                }
                _ => {
                    self.fail(
                        page_lane,
                        "The GitHub repository or selection changed. Refresh to try again.".into(),
                    );
                }
            },
            Err(error) => self.fail(page_lane, error.to_string()),
        }
    }

    fn fail(&mut self, page_lane: bool, message: String) {
        if page_lane {
            self.page_error = Some(message);
        } else {
            self.detail_error = Some(message);
        }
    }

    #[allow(clippy::too_many_lines)] // list and detail share one selection for this frame
    pub(super) fn show(&mut self, ui: &mut Ui, styles: &Styles, width: f32) {
        if self.pages.is_empty()
            && let Some(error) = &self.page_error
        {
            if retry(ui, styles, error, "Retry") {
                *self = Self::default();
                ui.request_frame();
            }
            return;
        }
        if self
            .scope
            .as_ref()
            .is_some_and(|scope| !scope.route.is_current())
        {
            state(ui, styles, "The machine connection changed…");
            return;
        }
        let shown = self.pages.last();
        let Some(Reply::Page(page)) = shown.map(AsRef::as_ref) else {
            state(
                ui,
                styles,
                if self.retries > 0 {
                    "GitHub is loading pull requests…"
                } else {
                    "Loading pull requests…"
                },
            );
            return;
        };
        let more = match page.has_more {
            Some(true) => Some(PageRequest::First { revalidate: true }),
            Some(false) => None,
            None if page.source.as_deref() == Some("warm") && !page.items.is_empty() => {
                Some(PageRequest::First { revalidate: true })
            }
            None => page.next.map(|page_number| PageRequest::More {
                page: page_number,
                paging: page.paging.clone(),
            }),
        };
        if self.pages.len() == 1 && page.items.is_empty() && more.is_none() {
            state(ui, styles, "No open pull requests.");
            return;
        }
        let wide = width >= 960.0;
        let expand = Style::column().size(Sizing::GROW, Sizing::GROW);
        let mut picked = self.selected;
        ui.container(
            Id::new("pull-body"),
            &Style::row().size(Sizing::GROW, Sizing::GROW),
            |ui| {
                if wide || picked.is_none() {
                    let list = expand
                        .size(
                            if wide {
                                Sizing::Fixed(300.0)
                            } else {
                                Sizing::GROW
                            },
                            Sizing::GROW,
                        )
                        .padding(Edges::xy(space::S8, space::S8));
                    ui.scroll(Id::new("pull-list"), &list, |ui| {
                        let mut seen = std::collections::HashSet::new();
                        for row in self
                            .pages
                            .iter()
                            .filter_map(|reply| match reply.as_ref() {
                                Reply::Page(page) => Some(&page.items),
                                _ => None,
                            })
                            .flatten()
                            .filter(|row| seen.insert(row.number))
                        {
                            let label = format!("#{} {}", row.number, row.title);
                            let id = Id::new("pull").with(row.number);
                            let style = Style::column()
                                .size(Sizing::GROW, Sizing::FIT)
                                .padding(Edges::xy(space::S12, space::S8))
                                .gap(space::S2)
                                .radius(radius::CONTROL);
                            let style = if picked == Some(row.number) {
                                style.fill(Paint::indexed(role::FILL_2))
                            } else if ui.hovered() == Some(ui.scoped(id)) {
                                style.fill(Paint::indexed(role::FILL_1))
                            } else {
                                style
                            };
                            let response = ui.control(id, Role::Button, &label, &style, |ui, _| {
                                text(ui, styles, "title", &label, Type::UI, role::TEXT, false);
                                let meta = format!(
                                    "{} · {}",
                                    row.author.login.as_deref().unwrap_or("Unknown author"),
                                    pull_state(&row.state)
                                );
                                text(ui, styles, "meta", &meta, Type::LABEL, role::TEXT_2, false);
                            });
                            if response.clicked() {
                                picked = Some(row.number);
                            }
                        }
                        if let Some(error) = &self.page_error {
                            if retry(ui, styles, error, "Retry list") {
                                self.page_error = None;
                                let restart = PageRequest::First { revalidate: true };
                                self.loading_page =
                                    Some(if std::mem::take(&mut self.paging_conflict) {
                                        restart
                                    } else {
                                        more.unwrap_or(restart)
                                    });
                            }
                        } else if let Some(next) = more
                            && button(
                                ui,
                                styles,
                                None,
                                Id::new("more"),
                                Button::new(Kind::Secondary, "Load More").enabled(
                                    self.pending_page.is_none() && self.loading_page.is_none(),
                                ),
                            )
                        {
                            self.loading_page = Some(next);
                        }
                    });
                }
                if wide {
                    rule(ui, "pull-divider", true);
                }
                if wide || self.selected.is_some() {
                    let reader = expand
                        .padding(Edges::xy(space::S16, space::S8))
                        .align(Align::Start, Align::Center);
                    ui.container(Id::new("conversation"), &reader, |ui| {
                        let measure = crate::theme::page::MEASURE;
                        let toolbar = Style::row()
                            .size(Sizing::grow_between(0.0, measure), Sizing::FIT)
                            .align(Align::Start, Align::Center)
                            .gap(space::S8);
                        ui.container(Id::new("actions"), &toolbar, |ui| {
                            if !wide
                                && button(
                                    ui,
                                    styles,
                                    None,
                                    Id::new("back"),
                                    Button::new(Kind::Ghost, "Back to pull requests").truncate(),
                                )
                            {
                                picked = None;
                            }
                            if picked != self.selected {
                                return;
                            }
                            if let Some(Reply::Conversation(detail)) = self.detail.as_deref() {
                                if button(
                                    ui,
                                    styles,
                                    None,
                                    Id::new("start"),
                                    Button::new(Kind::Primary, "Start session"),
                                ) && let Some(scope) =
                                    self.scope.as_ref().filter(|scope| scope.route.is_current())
                                {
                                    self.start = Some((scope.clone(), detail.item.summary.number));
                                }
                            }
                        });
                        if picked != self.selected {
                            return;
                        }
                        if let Some(error) = &self.detail_error {
                            if retry(ui, styles, error, "Retry conversation") {
                                self.detail_error = None;
                            }
                            return;
                        }
                        match self.detail.as_deref() {
                            Some(Reply::Conversation(detail)) => {
                                let scroll =
                                    expand.size(Sizing::grow_between(0.0, measure), Sizing::GROW);
                                ui.scroll(
                                    Id::new("discussion").with(detail.item.summary.number),
                                    &scroll,
                                    |ui| discussion(ui, styles, detail, self.scope.as_ref()),
                                );
                            }
                            _ if self.selected.is_some() => {
                                state(ui, styles, "Loading conversation…");
                            }
                            _ => state(
                                ui,
                                styles,
                                "Select a pull request to read its conversation.",
                            ),
                        }
                    });
                }
            },
        );
        if picked != self.selected {
            self.selected = picked;
            self.detail = None;
            self.pending_detail = None;
            self.detail_error = None;
            ui.request_frame();
        }
    }
}

fn pull_state(state: &str) -> &str {
    match state {
        "draft" => "Draft",
        "open" => "Open",
        "closed" => "Closed",
        "merged" => "Merged",
        _ => state,
    }
}

fn retry(ui: &mut Ui, styles: &Styles, message: &str, label: &str) -> bool {
    let mut clicked = false;
    ui.container(Id::new("pull-error"), &column(), |ui| {
        text(ui, styles, "message", message, Type::UI, role::DANGER, true);
        clicked = button(
            ui,
            styles,
            None,
            Id::new("retry"),
            Button::new(Kind::Secondary, label),
        );
    });
    clicked
}

fn discussion(ui: &mut Ui, styles: &Styles, detail: &PullConversation, scope: Option<&Scope>) {
    let expected = scope.map(|scope| {
        let repo = &scope.repository;
        format!(
            "{}/{}/{}/pull/{}",
            repo.web_url, repo.owner, repo.name, detail.item.summary.number
        )
    });
    ui.container(Id::new("description"), &column(), |ui| {
        let title = format!(
            "#{} {}",
            detail.item.summary.number, detail.item.summary.title
        );
        text(ui, styles, "title", &title, Type::TITLE, role::TEXT, true);
        let summary = &detail.item.summary;
        let meta = format!(
            "{} · {}",
            summary.author.login.as_deref().unwrap_or("Unknown author"),
            pull_state(&summary.state)
        );
        text(ui, styles, "meta", &meta, Type::LABEL, role::TEXT_2, false);
        let body = &detail.item.body;
        text(
            ui,
            styles,
            "body",
            if body.is_empty() {
                "No description."
            } else {
                body
            },
            Type::UI,
            role::TEXT,
            true,
        );
    });
    if !detail.complete {
        state(
            ui,
            styles,
            "The server returned only part of this conversation.",
        );
    }
    for (index, entry) in detail.comments.iter().chain(&detail.reviews).enumerate() {
        ui.container(Id::new("entry").with(index as u64), &column(), |ui| {
            comment(ui, styles, entry);
        });
    }
    for (index, thread) in detail.threads.iter().enumerate() {
        ui.container(Id::new("thread").with(index as u64), &column(), |ui| {
            let status = match thread.resolved {
                Some(true) => "Resolved",
                Some(false) => "Unresolved",
                None => "Resolution unknown",
            };
            let anchor = thread.line.or(thread.original_line).map_or_else(
                || thread.path.clone(),
                |line| format!("{}:{line}", thread.path),
            );
            let label = format!(
                "{anchor} · {status}{}",
                if thread.outdated { " · Outdated" } else { "" }
            );
            text(ui, styles, "anchor", &label, Type::LABEL, role::TEXT, true);
            if let Some(url) = &thread.html_url
                && expected
                    .as_deref()
                    .is_some_and(|expected| source_matches(url, expected))
                && button(
                    ui,
                    styles,
                    None,
                    Id::new("source"),
                    Button::new(Kind::Ghost, "Open on GitHub"),
                )
            {
                crate::app::open_url(url);
            }
            for (index, entry) in thread.comments.iter().enumerate() {
                ui.scope(Id::new("reply").with(index as u64), |ui| {
                    comment(ui, styles, entry);
                });
            }
        });
    }
}

fn source_matches(raw: &str, expected: &str) -> bool {
    let Some((mut url, _, _, _)) = ev_protocol::github_pull_url(raw) else {
        return false;
    };
    url.set_fragment(None);
    url.set_query(None);
    url.username().is_empty()
        && url.password().is_none()
        && url.as_str().eq_ignore_ascii_case(expected)
}

fn comment(ui: &mut Ui, styles: &Styles, entry: &Comment) {
    let header = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .align(Align::Start, Align::Center)
        .gap(space::S8);
    ui.container(Id::new("comment-header"), &header, |ui| {
        text(
            ui,
            styles,
            "author",
            entry.author.login.as_deref().unwrap_or("Unknown author"),
            Type::LABEL,
            role::TEXT_2,
            false,
        );
        if let Some(state) = &entry.state {
            text(
                ui,
                styles,
                "review-state",
                match state.as_str() {
                    "APPROVED" => "Approved",
                    "CHANGES_REQUESTED" => "Requested changes",
                    "COMMENTED" => "Reviewed",
                    "DISMISSED" => "Dismissed",
                    _ => state,
                },
                Type::LABEL,
                role::TEXT_2,
                false,
            );
        }
    });
    if !entry.body.is_empty() {
        text(ui, styles, "body", &entry.body, Type::UI, role::TEXT, true);
    }
}
