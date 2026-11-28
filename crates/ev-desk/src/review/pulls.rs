//! The read-only pull request mode of Changes.
use std::{sync::Arc, time::Duration};

use ev_draw::color::Paint;
use ev_live::{
    github_pulls::{PageRequest, Reply, Request, Scope},
    row::{RowBody, document, model::BlockKind},
};
use ev_protocol::github_pulls::{Comment, PullConversation};
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};

use super::page::{column, rule, state, text};
use crate::{
    chrome::controls::{Button, Kind, button},
    theme::{Styles, Type, radius, role, space},
};

/// How long a conversation read stays fresh for a revisit. Every read of a
/// conversation makes GitHub fetch the pull, its comments, its reviews and
/// its threads, so a revisit inside this window must not spend them again.
const FRESH_FOR: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(super) struct Pulls {
    scope: Option<Scope>,
    pages: Vec<Arc<Reply>>,
    detail: Option<Arc<Reply>>,
    /// When the conversation on screen was read from GitHub.
    detail_at: Option<ev_host::Time>,
    /// The conversation on screen came back from the cache older than
    /// `FRESH_FOR`: it shows now, and the next frame reads it again.
    revalidate: bool,
    prose: Vec<Option<document::Document>>,
    recent: Vec<ReadConversation>,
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

struct ReadConversation {
    number: u64,
    reply: Arc<Reply>,
    prose: Vec<Option<document::Document>>,
    /// When the reply was read, so a later revisit can tell its age.
    at: ev_host::Time,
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
        // a conversation already on screen is only read again when the cache
        // it came from had aged: this is not a poll
        let number = self.selected.filter(|_| {
            self.pending_detail.is_none()
                && self.detail_error.is_none()
                && (self.detail.is_none() || self.revalidate)
        })?;
        self.pending_detail = Some(ticket);
        self.revalidate = false;
        Some(Request::Conversation(scope.clone(), number))
    }

    pub(super) fn answer(
        &mut self,
        now: ev_host::Time,
        ticket: u64,
        answer: crate::wiring::PullsAnswer,
    ) {
        let crate::wiring::PullsAnswer { reply, prose } = answer;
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
        match reply {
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
                        self.recent.clear();
                    }
                    self.pages.push(answer);
                }
                Reply::Conversation(conversation)
                    if valid(&conversation.repository)
                        && self.selected == Some(conversation.item.summary.number) =>
                {
                    // the bodies were derived on the worker that decoded the
                    // reply; the ticket, the route and the selection above are
                    // the only fences adoption needs
                    self.prose = prose;
                    self.detail = Some(answer);
                    self.detail_at = Some(now);
                    self.revalidate = false;
                }
                _ => {
                    self.fail(
                        page_lane,
                        "The GitHub repository or selection changed. Refresh to try again.".into(),
                    );
                }
            },
            // a conversation already readable is not replaced by the error
            // of a background read: the next revisit asks again
            Err(_) if !page_lane && self.detail.is_some() => {}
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
                                    |ui| {
                                        discussion(
                                            ui,
                                            styles,
                                            detail,
                                            self.scope.as_ref(),
                                            &self.prose,
                                        )
                                    },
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
            let cached = self
                .recent
                .iter()
                .position(|entry| Some(entry.number) == picked)
                .map(|at| self.recent.remove(at));
            let at = self.detail_at.take();
            if let (Some(number), Some(reply)) = (self.selected, self.detail.take())
                && matches!(reply.as_ref(), Reply::Conversation(detail) if detail.complete)
            {
                // Keep revisits instant without retaining a repository's whole inbox.
                if self.recent.len() == 3 {
                    self.recent.remove(0);
                }
                self.recent.push(ReadConversation {
                    number,
                    reply,
                    prose: std::mem::take(&mut self.prose),
                    at: at.unwrap_or_else(|| ui.now()),
                });
            }
            self.selected = picked;
            if let Some(entry) = cached {
                // the cached conversation shows at once, and is read again
                // only when it has aged
                self.revalidate = ui.now() - entry.at >= FRESH_FOR;
                self.detail = Some(entry.reply);
                self.prose = entry.prose;
                self.detail_at = Some(entry.at);
            } else {
                self.prose.clear();
                self.revalidate = false;
            }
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

pub(crate) fn prepare_prose(detail: &PullConversation) -> Vec<Option<document::Document>> {
    let mut remaining = 128 * 1024;
    std::iter::once(detail.item.body.as_str())
        .chain(
            detail
                .comments
                .iter()
                .chain(&detail.reviews)
                .chain(detail.threads.iter().flat_map(|thread| &thread.comments))
                .map(|entry| entry.body.as_str()),
        )
        .map(|body| {
            if body.is_empty() || body.len() > remaining {
                return None;
            }
            remaining -= body.len();
            document::derive_with_limits(body, document::Limits::default()).ok()
        })
        .collect()
}

fn prose(ui: &mut Ui, styles: &Styles, body: &str, doc: Option<&document::Document>) {
    let Some(doc) = doc.filter(|doc| !doc.pieces.is_empty()) else {
        text(ui, styles, "body", body, Type::UI, role::TEXT, true);
        return;
    };
    for (index, piece) in doc.pieces.iter().enumerate() {
        ui.scope(Id::new("block").with(index as u64), |ui| match piece {
            document::Piece::Row(at) => {
                let Some(row) = doc.rows.get(*at as usize) else {
                    return;
                };
                let RowBody::Text(block) = &*row.body else {
                    return;
                };
                match block.kind {
                    BlockKind::Rule => rule(ui, "separator", false),
                    BlockKind::ListItem {
                        ordered,
                        task,
                        level,
                    } => {
                        let marker = if let Some(checked) = task {
                            if checked { "✓".into() } else { "□".into() }
                        } else if let Some(n) = ordered {
                            format!("{n}.")
                        } else {
                            "•".into()
                        };
                        let row = Style::row()
                            .size(Sizing::GROW, Sizing::FIT)
                            .padding(Edges::xy(f32::from(level) * space::S8, 0.0))
                            .gap(space::S8);
                        ui.container(Id::new("item"), &row, |ui| {
                            text(
                                ui,
                                styles,
                                "marker",
                                &marker,
                                Type::LABEL,
                                role::TEXT_2,
                                false,
                            );
                            text(ui, styles, "body", &block.text, Type::UI, role::TEXT, true);
                        });
                    }
                    BlockKind::TableRow {
                        ref cells, header, ..
                    } => {
                        let row = cells
                            .iter()
                            .filter_map(|cell| {
                                block.text.get(cell.start as usize..cell.end as usize)
                            })
                            .collect::<Vec<_>>()
                            .join(" | ");
                        text(
                            ui,
                            styles,
                            "table",
                            &row,
                            if header { Type::LABEL } else { Type::UI },
                            role::TEXT,
                            true,
                        );
                    }
                    BlockKind::Image { ref url } => {
                        let label = if block.text.is_empty() {
                            "Image"
                        } else {
                            &block.text
                        };
                        text(
                            ui,
                            styles,
                            "image",
                            &format!("{label}: {url}"),
                            Type::UI,
                            role::TEXT_2,
                            true,
                        );
                    }
                    _ => {
                        let (kind, ink) = match block.kind {
                            BlockKind::Heading(_) => (Type::TITLE, role::TEXT),
                            BlockKind::Code { .. } | BlockKind::Diagram { .. } => {
                                (Type::MONO, role::TEXT)
                            }
                            BlockKind::Quote { .. } => (Type::UI, role::TEXT_2),
                            _ => (Type::UI, role::TEXT),
                        };
                        text(ui, styles, "body", &block.text, kind, ink, true);
                    }
                }
            }
            document::Piece::Field(field) => text(
                ui,
                styles,
                "field",
                &format!("{}: {}", field.key, field.value),
                Type::LABEL,
                role::TEXT_2,
                true,
            ),
            document::Piece::Notice(_) => text(
                ui,
                styles,
                "note",
                "Source excerpt. Open the pull request on GitHub for the full text.",
                Type::LABEL,
                role::TEXT_2,
                true,
            ),
        });
    }
}

fn discussion(
    ui: &mut Ui,
    styles: &Styles,
    detail: &PullConversation,
    scope: Option<&Scope>,
    docs: &[Option<document::Document>],
) {
    let mut docs = docs.iter();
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
        prose(
            ui,
            styles,
            if body.is_empty() {
                "No description."
            } else {
                body
            },
            docs.next().and_then(Option::as_ref),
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
            comment(ui, styles, entry, docs.next().and_then(Option::as_ref));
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
                    comment(ui, styles, entry, docs.next().and_then(Option::as_ref));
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

fn comment(ui: &mut Ui, styles: &Styles, entry: &Comment, doc: Option<&document::Document>) {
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
        prose(ui, styles, &entry.body, doc);
    }
}
