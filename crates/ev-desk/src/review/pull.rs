//! A pull request conversation, read in its own movable view tab.
//!
//! The tab keeps the pull request's own identity and its own read. Changes
//! only lists pull requests; a row opens one tab per pull request and a
//! repeat selection focuses that tab instead of reading again.

use std::sync::Arc;

use ev_live::{
    github_pulls::{Reply, Request, Scope},
    row::{RowBody, document, model::BlockKind},
};
use ev_protocol::{
    git_review::GitHubRepository,
    github_pulls::{Comment, PullConversation},
};
use ev_ui::{Align, Edges, Id, Sizing, Style, Ui};

use super::{
    PullTarget,
    page::{bar, column, rule, state, text},
    same_repository,
};
use crate::{
    chrome::controls::{Button, Kind, button},
    theme::{Styles, Type, role, space},
    wiring::PullsAnswer,
};

/// Why the tab is waiting for a reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lane {
    /// Ask the machine which repository the root resolves to.
    Resolve,
    /// Read the pull request's conversation.
    Read,
}

/// One pull request's conversation tab. The machine, root and number name
/// it; the scope names the repository the conversation must come from.
pub(super) struct Pull {
    number: u64,
    /// The repository first seen for this tab. A later resolution must keep
    /// it: the same number in another repository is another pull request.
    expected: Option<GitHubRepository>,
    scope: Option<Scope>,
    title: Option<String>,
    detail: Option<Arc<Reply>>,
    prose: Vec<Option<document::Document>>,
    pending: Option<(u64, Lane)>,
    /// The content on screen belongs to an older read, and the next frame
    /// reads it again without hiding it.
    refresh: bool,
    /// An explicit refresh asks the checkout for its repository again, so a
    /// changed origin is refused instead of reading another repository's
    /// pull request.
    revalidate: bool,
    error: Option<String>,
    start: Option<(Scope, u64)>,
}

impl Pull {
    pub(super) fn new(target: PullTarget, scope: Option<Scope>, title: Option<String>) -> Self {
        // opening from the inbox knows the repository the row came from; a
        // restored tab carries the one it was saved with
        let PullTarget { number, repository } = target;
        let expected = repository.or_else(|| scope.as_ref().map(|scope| scope.repository.clone()));
        Self {
            number,
            expected,
            scope,
            title,
            detail: None,
            prose: Vec::new(),
            pending: None,
            refresh: true,
            revalidate: false,
            error: None,
            start: None,
        }
    }

    /// The restorable identity: the number and the repository this tab holds
    /// the checkout to. An unresolved restored tab has no repository yet.
    pub(super) fn target(&self) -> PullTarget {
        PullTarget {
            number: self.number,
            repository: self.expected.clone(),
        }
    }

    /// The words of the tab. The list's title is enough to name the tab
    /// before the conversation arrives; the conversation refines it.
    pub(super) fn label(&self) -> String {
        match self.title.as_deref().filter(|title| !title.is_empty()) {
            Some(title) => format!("#{} {title}", self.number),
            None => format!("#{}", self.number),
        }
    }

    /// Takes the session this tab asked to start, once its button was used.
    pub(super) fn take_start(&mut self) -> Option<(Scope, u64)> {
        self.start.take()
    }

    /// The one request the tab may have in flight. A refresh asks again;
    /// content already on screen stays until the answer replaces it.
    pub(super) fn request(&mut self, root: &str, ticket: u64) -> Option<Request> {
        if self.pending.is_some() || self.error.is_some() {
            return None;
        }
        if self
            .scope
            .as_ref()
            .is_some_and(|scope| !scope.route.is_current())
        {
            self.scope = None;
        }
        let revalidate = std::mem::take(&mut self.revalidate);
        if self.scope.is_none() || revalidate {
            self.pending = Some((ticket, Lane::Resolve));
            return Some(Request::Resolve(root.to_owned()));
        }
        if self.detail.is_some() && !self.refresh {
            return None;
        }
        self.refresh = false;
        self.pending = Some((ticket, Lane::Read));
        Some(Request::Conversation(
            self.scope.as_ref()?.clone(),
            self.number,
        ))
    }

    /// Adopts one reply. The ticket, the target and the route are the fences:
    /// a reply for another read, another pull request or a retired route is
    /// dropped and leaves the readable content alone.
    pub(super) fn answer(&mut self, ticket: u64, answer: PullsAnswer) -> bool {
        let Some((active, lane)) = self.pending else {
            return false;
        };
        if active != ticket {
            return false;
        }
        self.pending = None;
        let PullsAnswer { reply, prose } = answer;
        match lane {
            Lane::Resolve => match reply {
                Ok(reply) => match reply.as_ref() {
                    Reply::Resolved(scope) if scope.route.is_current() => {
                        if let Some(expected) = &self.expected {
                            if !same_repository(expected, &scope.repository) {
                                self.error = Some(
                                    "This checkout now resolves to a different GitHub repository. \
                                     Open the pull request again in Changes."
                                        .to_owned(),
                                );
                                return true;
                            }
                        } else {
                            self.expected = Some(scope.repository.clone());
                        }
                        self.scope = Some(scope.clone());
                        // the resolved route may be the one that already
                        // showed content, or a replacement for a retired one:
                        // read through it either way
                        self.refresh = true;
                    }
                    _ => {
                        self.error = Some(
                            "The server returned a different GitHub result. Refresh to try again."
                                .to_owned(),
                        );
                    }
                },
                Err(error) => self.error = Some(error.to_string()),
            },
            Lane::Read => match reply {
                Ok(reply) => match reply.as_ref() {
                    Reply::Conversation(conversation) if self.valid(conversation) => {
                        self.title = Some(conversation.item.summary.title.clone());
                        self.detail = Some(Arc::clone(&reply));
                        self.prose = prose;
                        self.error = None;
                    }
                    Reply::Conversation(_) => {
                        self.error = Some(
                            "The pull request or repository changed. Refresh to try again."
                                .to_owned(),
                        );
                    }
                    _ => {
                        self.error = Some(
                            "The server returned a different GitHub result. Refresh to try again."
                                .to_owned(),
                        );
                    }
                },
                // content that already reads is not replaced by an error
                Err(error) => self.error = Some(error.to_string()),
            },
        }
        true
    }

    /// The conversation is from this tab's pull request, its repository and
    /// a route that is still the machine's current one.
    fn valid(&self, conversation: &PullConversation) -> bool {
        let Some(scope) = self.scope.as_ref() else {
            return false;
        };
        scope.route.is_current()
            && conversation.item.summary.number == self.number
            && repository_matches(&conversation.repository, &scope.repository)
            && self
                .expected
                .as_ref()
                .is_none_or(|expected| same_repository(expected, &scope.repository))
    }

    /// Keeps the readable conversation on screen while the next read runs.
    fn request_refresh(&mut self) {
        if self.pending.is_none() {
            self.error = None;
            self.refresh = true;
            self.revalidate = true;
        }
    }

    fn begin_start(&mut self) {
        if let Some(scope) = self.scope.as_ref().filter(|scope| scope.route.is_current()) {
            self.start = Some((scope.clone(), self.number));
        }
    }
}

/// The server names the repository as `owner/name` in a conversation.
fn repository_matches(raw: &str, repository: &GitHubRepository) -> bool {
    raw.eq_ignore_ascii_case(&format!("{}/{}", repository.owner, repository.name))
}

pub(super) fn state_label(state: &str) -> &str {
    match state {
        "draft" => "Draft",
        "open" => "Open",
        "closed" => "Closed",
        "merged" => "Merged",
        _ => state,
    }
}

/// The conversation page of a pull request tab. The actions row stays above
/// the reading surface, so a refresh is available at any reading position.
pub(super) fn show(ui: &mut Ui, styles: &Styles, pull: &mut Pull) {
    let measure = crate::theme::page::MEASURE;
    let page = Style::column()
        .size(Sizing::GROW, Sizing::GROW)
        .padding(Edges::xy(space::S16, space::S8))
        .align(Align::Start, Align::Center);
    ui.container(Id::new("pull-page"), &page, |ui| {
        let toolbar = Style::row()
            .size(Sizing::grow_between(0.0, measure), Sizing::FIT)
            .align(Align::Start, Align::Center)
            .gap(space::S8);
        ui.container(Id::new("actions"), &toolbar, |ui| {
            let ready = pull.pending.is_none();
            if button(
                ui,
                styles,
                None,
                Id::new("refresh-pull"),
                Button::new(Kind::Ghost, "Refresh").enabled(ready),
            ) {
                pull.request_refresh();
            }
            ui.container(Id::new("spacer"), &Style::row().grow(), |_| {});
            if pull.detail.is_some()
                && button(
                    ui,
                    styles,
                    None,
                    Id::new("start"),
                    Button::new(Kind::Primary, "Start session"),
                )
            {
                pull.begin_start();
            }
        });
        if let Some(error) = pull.error.clone() {
            ui.container(Id::new("pull-error"), &bar(), |ui| {
                text(ui, styles, "message", &error, Type::UI, role::DANGER, true);
                if button(
                    ui,
                    styles,
                    None,
                    Id::new("retry-pull"),
                    Button::new(Kind::Secondary, "Retry").enabled(pull.pending.is_none()),
                ) {
                    pull.request_refresh();
                }
            });
        }
        let scroll = Style::column()
            .size(Sizing::grow_between(0.0, measure), Sizing::GROW)
            .padding(Edges::xy(0.0, space::S4));
        match pull.detail.as_deref() {
            Some(Reply::Conversation(detail)) => {
                ui.scroll(Id::new("discussion").with(pull.number), &scroll, |ui| {
                    discussion(ui, styles, detail, pull.scope.as_ref(), &pull.prose);
                });
            }
            _ if pull.error.is_none() => state(ui, styles, "Loading conversation…"),
            _ => {}
        }
    });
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

#[allow(clippy::too_many_lines)] // one arm per block kind the reader shows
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
        let mut meta = format!(
            "{} · {}",
            summary.author.login.as_deref().unwrap_or("Unknown author"),
            state_label(&summary.state)
        );
        if let Some(scope) = scope {
            meta = format!(
                "{meta} · {}/{}",
                scope.repository.owner, scope.repository.name
            );
        }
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
