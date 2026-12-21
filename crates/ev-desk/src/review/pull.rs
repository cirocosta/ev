//! A pull request conversation, read in its own movable view tab.
//!
//! The tab keeps the pull request's own identity and its own read. Changes
//! only lists pull requests; a row opens one tab per pull request and a
//! repeat selection focuses that tab instead of reading again.

use std::sync::Arc;

use ev_draw::color::Paint;
use ev_live::{
    github_pulls::{ConversationFailure, Reply, Request, Scope},
    row::{
        RowBody, document,
        model::{BlockKind, TextBlock},
    },
};
use ev_protocol::{
    git_review::GitHubRepository,
    github_pulls::{Comment, PullConversation, PullFile, PullFiles, Thread},
};
use ev_ui::{Align, Edges, Id, Sizing, Style, Ui};

pub(crate) use super::diff::PullPatch;
use super::{
    PullTarget,
    diff::Diff,
    page::{bar, column, rule, state, text},
    same_repository,
};
use crate::{
    chrome::{
        controls::{Button, Kind, button},
        page_shell::typed,
    },
    feed::{
        copy::{FeedClipboard, FeedCopy},
        paint::text::span_style,
    },
    theme::{Styles, Type, radius, role, space},
    wiring::PullsAnswer,
};

/// Why the tab is waiting for a reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lane {
    /// Ask the machine which repository the root resolves to.
    Resolve,
    /// Read the pull request's conversation.
    Read,
    /// Read a single page of the pull request's diff.
    Files(u32),
}

/// The comment shown over a conversation whose refresh did not finish.
const STALE_HINT: &str = "Stale: showing the last read.";

/// The refusal of a checkout that resolves somewhere else, as the inbox
/// words it: there is a Changes page to open the pull request again from.
const OTHER_REPOSITORY: &str = "This checkout now resolves to a different GitHub \
     repository. Open the pull request again in Changes.";

/// The same refusal in a monitoring window, which has no inbox behind it.
const OTHER_REPOSITORY_MONITOR: &str = "This checkout resolves to a different GitHub \
     repository than this window's pull request.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Refresh {
    Idle,
    Read,
    Resolve,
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
    prose: Vec<PreparedBody>,
    view: PullView,
    files: Option<Arc<Reply>>,
    patches: Vec<Option<PullPatch>>,
    files_request: Option<u32>,
    files_error: Option<String>,
    /// What the tab says when the checkout resolves to another repository.
    /// A monitoring window has no inbox to go back to, so its words differ.
    other_repository: &'static str,
    pending: Option<(u64, Lane)>,
    /// Whether to read again or resolve the checkout before reading.
    refresh: Refresh,
    error: Option<String>,
    /// The comment above the conversation is a stale hint, not a fatal error:
    /// the rows and their scroll stay readable behind it.
    stale: bool,
    target_confirmed: bool,
    start: bool,
}

/// The controls and content shown together in one frame.
#[derive(Clone, Copy, Default)]
struct PullView {
    changes: bool,
    description_closed: bool,
    selected_file: usize,
    patch_scroll_reset: bool,
}

impl Pull {
    pub(super) fn new(
        target: PullTarget,
        scope: Option<Scope>,
        title: Option<String>,
        monitor: bool,
    ) -> Self {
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
            view: PullView::default(),
            files: None,
            patches: Vec::new(),
            files_request: None,
            files_error: None,
            other_repository: if monitor {
                OTHER_REPOSITORY_MONITOR
            } else {
                OTHER_REPOSITORY
            },
            pending: None,
            refresh: Refresh::Read,
            error: None,
            stale: false,
            target_confirmed: false,
            start: false,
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
        if !std::mem::take(&mut self.start) {
            return None;
        }
        Some((self.start_scope()?.clone(), self.number))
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
            self.target_confirmed = false;
            self.reset_files();
        }
        if self.scope.is_none() || self.refresh == Refresh::Resolve {
            self.refresh = Refresh::Read;
            self.pending = Some((ticket, Lane::Resolve));
            return Some(Request::Resolve(root.to_owned()));
        }
        if self.detail.is_some() && self.refresh == Refresh::Idle {
            if self.view.changes
                && let Some(scope) = self.start_scope().cloned()
                && let Some(page) = self.files_request.take()
            {
                self.pending = Some((ticket, Lane::Files(page)));
                return Some(Request::Files(scope, self.number, page));
            }
            return None;
        }
        self.refresh = Refresh::Idle;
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
        let PullsAnswer {
            reply,
            prose,
            files,
        } = answer;
        match lane {
            Lane::Resolve => match reply {
                Ok(reply) => match reply.as_ref() {
                    Reply::Resolved(scope) if scope.route.is_current() => {
                        if let Some(expected) = &self.expected {
                            if !same_repository(expected, &scope.repository) {
                                self.target_confirmed = false;
                                self.scope = None;
                                self.error = Some(self.other_repository.to_owned());
                                self.stale = false;
                                return true;
                            }
                        } else {
                            self.expected = Some(scope.repository.clone());
                        }
                        self.scope = Some(scope.clone());
                        // the resolved route may be the one that already
                        // showed content, or a replacement for a retired one:
                        // read through it either way
                        self.refresh = Refresh::Read;
                    }
                    _ => {
                        self.error = Some(
                            "The server returned a different GitHub result. Refresh to try again."
                                .to_owned(),
                        );
                        self.stale = false;
                    }
                },
                Err(error) => self.keep_last_read(error.to_string()),
            },
            Lane::Read => match reply {
                Ok(reply) => match reply.as_ref() {
                    Reply::Conversation(conversation) if self.valid(conversation) => {
                        self.title = Some(conversation.item.summary.title.clone());
                        self.detail = Some(Arc::clone(&reply));
                        self.prose = prose;
                        self.target_confirmed = true;
                        self.error = None;
                        self.stale = false;
                    }
                    Reply::Conversation(_) => {
                        self.target_confirmed = false;
                        self.error = Some(
                            "The pull request or repository changed. Refresh to try again."
                                .to_owned(),
                        );
                        self.stale = false;
                    }
                    Reply::ConversationFailed(failure) => self.read_failed(failure),
                    _ => {
                        self.error = Some(
                            "The server returned a different GitHub result. Refresh to try again."
                                .to_owned(),
                        );
                        self.stale = false;
                    }
                },
                // a background read that did not finish keeps what reads and
                // says that it is the last read, instead of hiding the failure
                Err(error) => self.keep_last_read(error.to_string()),
            },
            Lane::Files(page) => match answer_file_page(self, page, reply) {
                Ok(reply) => {
                    self.files = Some(reply);
                    self.patches = files;
                    self.files_error = None;
                    self.view.selected_file = 0;
                    self.view.patch_scroll_reset = true;
                }
                Err(message) => {
                    self.files = None;
                    self.patches.clear();
                    self.files_error = Some(message);
                }
            },
        }
        true
    }

    /// Keeps a readable conversation and says that it is the last read.
    fn keep_last_read(&mut self, message: impl Into<String>) {
        self.stale = self.detail.is_some();
        let message = message.into();
        self.error = Some(if self.stale {
            format!("{STALE_HINT} {message}")
        } else {
            message
        });
    }

    /// Adopts a conversation read that produced no conversation. A confirmed
    /// denial clears only this tab's readable detail and its session action;
    /// a timeout or rate limit keeps both and marks the content stale.
    fn read_failed(&mut self, failure: &ConversationFailure) {
        if failure.is_final() && self.target_is_current() {
            let matching = self.detail.as_deref().is_some_and(|reply| {
                matches!(reply, Reply::Conversation(conversation) if self.valid(conversation))
            });
            if matching {
                self.detail = None;
                self.prose.clear();
            }
            self.target_confirmed = false;
            self.reset_files();
            self.stale = false;
            self.error = Some(failure.message.clone());
            return;
        }
        self.keep_last_read(failure.message.clone());
    }

    /// The conversation is from this tab's pull request, its repository and
    /// a route that is still the machine's current one.
    fn valid(&self, conversation: &PullConversation) -> bool {
        let Some(scope) = self.scope.as_ref() else {
            return false;
        };
        self.target_is_current()
            && conversation.item.summary.number == self.number
            && repository_matches(&conversation.repository, &scope.repository)
    }

    /// Whether this tab still holds the repository and route a reply was read
    /// through, so a confirmed denial may clear its cached detail.
    fn target_is_current(&self) -> bool {
        self.scope.as_ref().is_some_and(|scope| {
            scope.route.is_current()
                && self
                    .expected
                    .as_ref()
                    .is_none_or(|expected| same_repository(expected, &scope.repository))
        })
    }

    /// Keeps the readable conversation on screen while the next read runs.
    fn request_refresh(&mut self) {
        if self.pending.is_none() {
            self.error = None;
            self.stale = false;
            self.reset_files();
            self.refresh = Refresh::Resolve;
        }
    }

    fn reset_files(&mut self) {
        self.files = None;
        self.patches.clear();
        self.files_error = None;
        self.files_request = self.view.changes.then_some(1);
        self.view.selected_file = 0;
        self.view.patch_scroll_reset = true;
    }

    fn files(&self) -> Option<&PullFiles> {
        match self.files.as_deref() {
            Some(Reply::Files(files)) => Some(files),
            _ => None,
        }
    }

    fn start_scope(&self) -> Option<&Scope> {
        self.scope
            .as_ref()
            .filter(|scope| self.target_confirmed && scope.route.is_current())
    }
}

fn answer_file_page(
    pull: &Pull,
    page: u32,
    answer: Result<Arc<Reply>, ev_live::RequestError>,
) -> Result<Arc<Reply>, String> {
    let answer = answer.map_err(|error| error.to_string())?;
    let Some(scope) = pull.start_scope() else {
        return Err("The repository connection changed. Refresh the pull request.".into());
    };
    let Reply::Files(files) = answer.as_ref() else {
        return Err("The server did not return a file page.".into());
    };
    if files.number != pull.number
        || files.page != page
        || !repository_matches(&files.repository, &scope.repository)
        || !ev_protocol::git_review::valid_commit(&files.head_sha)
        || !ev_protocol::git_review::valid_commit(&files.base_sha)
        || files.items.len() > 20
    {
        return Err("The server returned a different pull request file page.".into());
    }
    let Some((head, base)) = pull.detail.as_deref().and_then(|reply| match reply {
        Reply::Conversation(detail) => detail.head_sha.as_deref().zip(detail.base_sha.as_deref()),
        _ => None,
    }) else {
        return Err("Could not verify the pull request revision.".into());
    };
    let summary_changed = head != files.head_sha || base != files.base_sha;
    let page_changed = pull
        .files()
        .is_some_and(|prior| prior.head_sha != files.head_sha || prior.base_sha != files.base_sha);
    if summary_changed || page_changed {
        return Err("The pull request changed. Refresh to read the latest revision.".into());
    }
    Ok(answer)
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
pub(super) fn show(
    ui: &mut Ui,
    styles: &Styles,
    pull: &mut Pull,
    diff: &mut Diff,
    width: f32,
    clipboard: &mut FeedClipboard,
) {
    let measure = crate::theme::page::MEASURE;
    let page = Style::column()
        .size(Sizing::GROW, Sizing::GROW)
        .padding(Edges::xy(space::S16, space::S8))
        .gap(space::S8)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("pull-page"), &page, |ui| {
        let view = pull.view;
        let toolbar = Style::row()
            .size(Sizing::grow_between(0.0, measure), Sizing::FIT)
            .align(Align::Start, Align::Center)
            .gap(space::S8);
        ui.container(Id::new("tabs"), &toolbar, |ui| {
            ui.container(Id::new("view-picker"), &pill(), |ui| {
                for (label, changes) in [("Summary", false), ("Changes", true)] {
                    if button(
                        ui,
                        styles,
                        None,
                        Id::new(label),
                        Button::new(Kind::Ghost, label).on(view.changes == changes),
                    ) {
                        pull.view.changes = changes;
                        ui.request_frame();
                        if changes
                            && pull.files.is_none()
                            && pull.files_error.is_none()
                            && !matches!(pull.pending, Some((_, Lane::Files(_))))
                        {
                            pull.files_request = Some(1);
                        }
                    }
                }
                if pull.start_scope().is_some()
                    && let Some(files) = pull.files()
                {
                    totals(ui, styles, files.additions, files.deletions);
                }
            });
        });
        ui.container(Id::new("actions"), &toolbar, |ui| {
            actions(ui, styles, pull, width, clipboard);
        });
        rule(ui, "toolbar-edge", false);
        if let Some(error) = pull.error.clone() {
            ui.container(Id::new("pull-error"), &bar(), |ui| {
                let ink = if pull.stale {
                    role::TEXT_2
                } else {
                    role::DANGER
                };
                text(ui, styles, "message", &error, Type::UI, ink, true);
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
        if view.changes {
            changes(ui, styles, pull, view, diff, clipboard);
        } else {
            match pull.detail.as_deref() {
                Some(Reply::Conversation(detail)) => {
                    ui.scroll(Id::new("discussion").with(pull.number), &scroll, |ui| {
                        discussion(
                            ui,
                            styles,
                            detail,
                            pull.scope.as_ref(),
                            &pull.prose,
                            &mut pull.view.description_closed,
                        );
                    });
                }
                _ if pull.error.is_none() => state(ui, styles, "Loading conversation…"),
                _ => {}
            }
        }
    });
}

fn actions(
    ui: &mut Ui,
    styles: &Styles,
    pull: &mut Pull,
    width: f32,
    clipboard: &mut FeedClipboard,
) {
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
    if let Some(url) = pull_url(pull) {
        let id = Id::new("copy-pull");
        if button(
            ui,
            styles,
            None,
            id,
            Button::new(Kind::Ghost, "Copy GitHub link"),
        ) && let Some(order) = ui.last_click_order(ui.scoped(id))
        {
            clipboard.offer(order, FeedCopy::Text(url.clone()));
        }
        if width >= 780.0
            && button(
                ui,
                styles,
                None,
                Id::new("open-pull"),
                Button::new(Kind::Ghost, "Open pull request on GitHub"),
            )
        {
            crate::app::open_url(&url);
        }
    }
    if pull.start_scope().is_some()
        && button(
            ui,
            styles,
            None,
            Id::new("start"),
            Button::new(Kind::Primary, "Start session"),
        )
    {
        pull.start = true;
    }
}

fn pull_url(pull: &Pull) -> Option<String> {
    let repo = &pull.start_scope()?.repository;
    let url = format!(
        "{}/{}/{}/pull/{}",
        repo.web_url.trim_end_matches('/'),
        repo.owner,
        repo.name,
        pull.number
    );
    source_matches(&url, &url).then_some(url)
}

fn pill() -> Style {
    Style::row()
        .gap(space::S4)
        .padding(Edges::all(space::S4))
        .radius(18.0)
        .border(1.0, Paint::indexed(role::LINE))
        .align(Align::Start, Align::Center)
}

fn card() -> Style {
    column()
        .padding(Edges::all(space::S16))
        .gap(space::S8)
        .radius(radius::CONTROL)
        .border(1.0, Paint::indexed(role::LINE))
}

fn totals(ui: &mut Ui, styles: &Styles, added: Option<u64>, removed: Option<u64>) {
    if let Some(added) = added {
        text(
            ui,
            styles,
            "additions",
            &format!("+{added}"),
            Type::MONO,
            role::SUCCESS,
            false,
        );
    }
    if let Some(removed) = removed {
        text(
            ui,
            styles,
            "deletions",
            &format!("−{removed}"),
            Type::MONO,
            role::DANGER,
            false,
        );
    }
}

fn changes(
    ui: &mut Ui,
    styles: &Styles,
    pull: &mut Pull,
    view: PullView,
    diff: &mut Diff,
    clipboard: &mut FeedClipboard,
) {
    if let Some(error) = &pull.files_error {
        state(ui, styles, error);
        ui.container(Id::new("file-controls"), &bar(), |ui| {
            if button(
                ui,
                styles,
                None,
                Id::new("reload-files"),
                Button::new(Kind::Secondary, "Reload changes").enabled(pull.pending.is_none()),
            ) {
                pull.request_refresh();
            }
            open_files_on_github(ui, styles, pull);
        });
        return;
    }
    // Keep the reply alive locally while the controls change the selection.
    let Some(reply) = pull.files.clone().filter(|_| pull.start_scope().is_some()) else {
        if pull.error.is_none() {
            state(ui, styles, "Loading changes…");
        }
        return;
    };
    let Reply::Files(files) = reply.as_ref() else {
        return;
    };
    ui.container(Id::new("file-controls"), &bar(), |ui| {
        let ready = pull.pending.is_none() && pull.files_request.is_none();
        if files.page > 1
            && button(
                ui,
                styles,
                None,
                Id::new("previous-files"),
                Button::new(Kind::Ghost, "Previous files").enabled(ready),
            )
        {
            pull.files_request = Some(files.page - 1);
        }
        if let Some(next) = files
            .next
            .filter(|next| *next == files.page.saturating_add(1))
            && button(
                ui,
                styles,
                None,
                Id::new("next-files"),
                Button::new(Kind::Ghost, "Next files").enabled(ready),
            )
        {
            pull.files_request = Some(next);
        }
        open_files_on_github(ui, styles, pull);
    });
    if files.items.is_empty() {
        state(ui, styles, "No changed files on this page.");
        return;
    }
    let list = Style::column().size(Sizing::GROW, Sizing::Fixed(96.0));
    // Consume this frame's reset before a click can queue another one.
    pull.view.patch_scroll_reset = false;
    ui.scroll(
        Id::new("file-list").with(u64::from(files.page)),
        &list,
        |ui| {
            for (index, file) in files.items.iter().enumerate() {
                if button(
                    ui,
                    styles,
                    None,
                    Id::new("file").with(index as u64),
                    Button::new(Kind::Ghost, &file.path).on(view.selected_file == index),
                ) {
                    pull.view.selected_file = index;
                    pull.view.patch_scroll_reset = true;
                    ui.request_frame();
                }
            }
        },
    );
    if let Some(file) = files.items.get(view.selected_file) {
        let patch = pull
            .patches
            .get(view.selected_file)
            .and_then(Option::as_ref);
        selected_patch(
            ui,
            styles,
            file,
            patch,
            view.patch_scroll_reset,
            diff,
            clipboard,
        );
    }
}

fn selected_patch(
    ui: &mut Ui,
    styles: &Styles,
    file: &PullFile,
    patch: Option<&PullPatch>,
    reset_scroll: bool,
    diff: &mut Diff,
    clipboard: &mut FeedClipboard,
) {
    ui.container(Id::new("file-heading"), &card(), |ui| {
        text(
            ui,
            styles,
            "path",
            &file.path,
            Type::UI.weight(600),
            role::TEXT,
            true,
        );
        if let Some(previous) = &file.previous_path {
            text(
                ui,
                styles,
                "previous-path",
                previous,
                Type::LABEL,
                role::TEXT_2,
                true,
            );
        }
        ui.container(Id::new("file-metadata"), &bar(), |ui| {
            text(
                ui,
                styles,
                "status",
                &file.status,
                Type::LABEL,
                role::TEXT_2,
                false,
            );
            totals(ui, styles, Some(file.additions), Some(file.deletions));
        });
    });
    if reset_scroll {
        diff.show_pull_patch(patch);
    }
    let Some(patch) = patch else {
        state(
            ui,
            styles,
            "Patch unavailable here. Open Files on GitHub for the full change.",
        );
        return;
    };
    if patch.clipped {
        state(
            ui,
            styles,
            "Showing the first 240 patch lines. Open Files on GitHub for the rest.",
        );
    }
    let response = diff.view.declare(ui);
    if let Some((order, text)) = response.selection_copy {
        clipboard.offer(order, FeedCopy::Text(text));
    }
}

fn open_files_on_github(ui: &mut Ui, styles: &Styles, pull: &Pull) {
    if let Some(url) = pull_url(pull)
        && button(
            ui,
            styles,
            None,
            Id::new("open-files"),
            Button::new(Kind::Ghost, "Files on GitHub"),
        )
    {
        crate::app::open_url(&format!("{url}/files"));
    }
}

/// One display slot per body, including a skipped review wrapper.
pub struct PreparedBody {
    doc: Option<document::Document>,
    time: Option<String>,
}

pub(crate) fn prepare_prose(detail: &PullConversation) -> Vec<PreparedBody> {
    let mut remaining = 128 * 1024;
    std::iter::once((detail.item.body.as_str(), None))
        .chain(
            detail
                .comments
                .iter()
                .chain(&detail.reviews)
                .chain(detail.threads.iter().flat_map(|thread| &thread.comments))
                .map(|entry| (entry.body.as_str(), when_in(entry, &chrono::Local))),
        )
        .map(|(body, time)| {
            let doc = if body.is_empty() || body.len() > remaining {
                None
            } else {
                remaining -= body.len();
                document::derive_review_body(body).ok()
            };
            PreparedBody { doc, time }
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
                            words(ui, styles, block, Type::UI, role::TEXT);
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
                        words(ui, styles, block, kind, ink);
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

/// One block's words, in the styles of the inline Markdown the document
/// parser marked: code in the mono face, emphasis in its weight, links
/// underlined in the link ink. A block with no usable mark is the plain
/// label it would have been.
fn words(ui: &mut Ui, styles: &Styles, block: &TextBlock, kind: Type, ink: u8) {
    let base = typed(styles, kind, ink);
    let mut ranges = Vec::with_capacity(block.spans.len());
    let mut runs = Vec::with_capacity(block.spans.len());
    for span in block.spans.iter() {
        let range = span.range.start as usize..span.range.end as usize;
        if range.start >= range.end || block.text.get(range.clone()).is_none() {
            continue;
        }
        ranges.push(range);
        runs.push(span_style(styles, base, span.style));
    }
    if ranges.is_empty() {
        text(ui, styles, "body", &block.text, kind, ink, true);
    } else {
        ui.label_styled(Id::new("body"), &block.text, &base, (&ranges, &runs), true);
    }
}

fn description_card(
    ui: &mut Ui,
    styles: &Styles,
    body: &str,
    description: Option<&document::Document>,
    description_closed: &mut bool,
) {
    ui.container(Id::new("description"), &card(), |ui| {
        let closed = *description_closed;
        let label = if closed {
            "Show description"
        } else {
            "Hide description"
        };
        if button(
            ui,
            styles,
            None,
            Id::new("description-disclosure"),
            Button::new(Kind::Ghost, label),
        ) {
            *description_closed = !closed;
            ui.request_frame();
        }
        if !closed {
            prose(
                ui,
                styles,
                if body.is_empty() {
                    "No description."
                } else {
                    body
                },
                description,
            );
        }
    });
}

/// The conversation's groups: the pull request's own description, the
/// written discussion, and the threads anchored to files. A group's
/// heading shows only when the group has something to show.
fn discussion(
    ui: &mut Ui,
    styles: &Styles,
    detail: &PullConversation,
    scope: Option<&Scope>,
    docs: &[PreparedBody],
    description_closed: &mut bool,
) {
    let mut docs = docs.iter();
    let expected = scope.map(|scope| {
        let repo = &scope.repository;
        format!(
            "{}/{}/{}/pull/{}",
            repo.web_url, repo.owner, repo.name, detail.item.summary.number
        )
    });
    ui.container(Id::new("identity"), &column(), |ui| {
        let summary = &detail.item.summary;
        ui.container(Id::new("identity-line"), &bar(), |ui| {
            ui.container(Id::new("state-chip"), &pill(), |ui| {
                text(
                    ui,
                    styles,
                    "status",
                    state_label(&summary.state),
                    Type::LABEL.weight(600),
                    role::TEXT,
                    false,
                );
            });
            let name = scope.map_or("", |scope| scope.repository.name.as_str());
            text(
                ui,
                styles,
                "number",
                &format!("{name} #{}", summary.number),
                Type::LABEL,
                role::TEXT_2,
                false,
            );
        });
        text(
            ui,
            styles,
            "title",
            &summary.title,
            Type::TITLE.weight(650),
            role::TEXT,
            true,
        );
        text(
            ui,
            styles,
            "meta",
            summary.author.login.as_deref().unwrap_or("Unknown author"),
            Type::UI,
            role::TEXT_2,
            false,
        );
    });
    let description = docs.next().and_then(|body| body.doc.as_ref());
    description_card(
        ui,
        styles,
        &detail.item.body,
        description,
        description_closed,
    );
    if !detail.complete {
        state(
            ui,
            styles,
            "The server returned only part of this conversation.",
        );
    }
    let mut shown = 0usize;
    for (index, entry) in detail.comments.iter().chain(&detail.reviews).enumerate() {
        // the bodies were derived for every entry, wrapped or not
        let doc = docs.next();
        if !substantive(entry) {
            continue;
        }
        if shown == 0 {
            heading(ui, styles, "discussion-heading", "Discussion");
        }
        shown += 1;
        ui.container(Id::new("entry").with(index as u64), &card(), |ui| {
            comment(ui, styles, entry, doc);
        });
    }
    for (index, entry) in detail.threads.iter().enumerate() {
        if index == 0 {
            heading(ui, styles, "threads-heading", "File threads");
        }
        ui.container(Id::new("thread").with(index as u64), &card(), |ui| {
            thread(ui, styles, expected.as_deref(), entry, &mut docs);
        });
    }
}

/// One thread anchored to a file: its anchor and source link, the comment
/// that opened it, and every reply indented under that comment.
fn thread(
    ui: &mut Ui,
    styles: &Styles,
    expected: Option<&str>,
    thread: &Thread,
    docs: &mut std::slice::Iter<'_, PreparedBody>,
) {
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
        && expected.is_some_and(|expected| source_matches(url, expected))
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
        let doc = docs.next();
        if index == 0 {
            comment(ui, styles, entry, doc);
        } else {
            ui.container(Id::new("reply").with(index as u64), &reply(), |ui| {
                comment(ui, styles, entry, doc);
            });
        }
    }
}

/// A group's heading: one quiet strong line above its entries, set on the
/// same edge as the column's words.
fn heading(ui: &mut Ui, styles: &Styles, id: &str, label: &str) {
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .align(Align::Start, Align::Center)
        .padding(Edges {
            top: space::S16,
            bottom: space::S4,
            left: space::S16,
            right: space::S16,
        });
    ui.container(Id::new(id), &row, |ui| {
        text(
            ui,
            styles,
            "title",
            label,
            Type::UI.weight(600),
            role::TEXT,
            false,
        );
    });
}

/// A follow-up in a file thread, one indent step inside the comment it
/// answers.
fn reply() -> Style {
    Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(space::S16, 0.0))
        .gap(space::S8)
}

/// Whether a review says something of its own. GitHub writes a review with
/// no body and the state `COMMENTED` for a batch of inline comments: its
/// words are the file threads, which the reader shows under their own
/// heading. An approval, a request for changes, a dismissal or any written
/// body is an event the conversation shows.
fn substantive(entry: &Comment) -> bool {
    !entry.body.trim().is_empty() || entry.state.as_deref() != Some("COMMENTED")
}

/// When an entry was written, in the reader's zone, as the product writes
/// times; a payload with no time, or one GitHub wrote in another shape,
/// shows none.
fn when_in<Z>(entry: &Comment, zone: &Z) -> Option<String>
where
    Z: chrono::TimeZone,
    Z::Offset: std::fmt::Display,
{
    let at = chrono::DateTime::parse_from_rfc3339(entry.time()?).ok()?;
    Some(crate::zone::text_in(at, zone, "%b %-d, %H:%M"))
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

fn comment(ui: &mut Ui, styles: &Styles, entry: &Comment, body: Option<&PreparedBody>) {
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
        if let Some(time) = body.and_then(|body| body.time.as_deref()) {
            text(ui, styles, "time", time, Type::LABEL, role::TEXT_3, false);
        }
    });
    if !entry.body.trim().is_empty() {
        prose(
            ui,
            styles,
            &entry.body,
            body.and_then(|body| body.doc.as_ref()),
        );
    }
}

#[cfg(test)]
mod tests {
    use ev_protocol::github_pulls::Author;

    use super::*;

    fn entry(body: &str, state: Option<&str>) -> Comment {
        Comment {
            author: Author {
                login: Some("maya".into()),
            },
            body: body.into(),
            state: state.map(str::to_owned),
            created_at: None,
            submitted_at: None,
        }
    }

    fn conversation_value() -> serde_json::Value {
        serde_json::json!({
            "repository": "example/ev",
            "item": {
                "number": 42,
                "title": "Keep the route",
                "state": "open",
                "author": {"login": "maya"},
                "body": "The description.",
            },
            "comments": [
                {"author": {"login": "eli"}, "body": "A note."},
            ],
            "reviews": [
                {"author": {"login": "riley"}, "state": "COMMENTED", "body": ""},
                {"author": {"login": "sam"}, "state": "CHANGES_REQUESTED", "body": "Cover the narrow layout."},
            ],
            "threads": [{
                "path": "src/review.rs",
                "line": 42,
                "outdated": false,
                "resolved": false,
                "comments": [
                    {"author": {"login": "riley"}, "body": "Keep this check."},
                    {"author": {"login": "eli"}, "body": "Covered by the fence."},
                ],
            }],
            "complete": true,
        })
    }

    #[test]
    fn a_bodyless_comment_wrapper_is_not_discussion_but_every_other_event_is() {
        assert!(substantive(&entry("", None)));
        assert!(!substantive(&entry("", Some("COMMENTED"))));
        assert!(
            !substantive(&entry(" \n", Some("COMMENTED"))),
            "whitespace is no written body"
        );
        assert!(substantive(&entry("words", Some("COMMENTED"))));
        assert!(substantive(&entry("", Some("APPROVED"))));
        assert!(substantive(&entry("", Some("CHANGES_REQUESTED"))));
        assert!(substantive(&entry("", Some("DISMISSED"))));
        // a state the reader does not know is still an event of its own
        assert!(substantive(&entry("", Some("REVIEWED"))));
    }

    #[test]
    fn a_time_uses_the_field_the_entry_carries_and_the_readers_zone() {
        let zone = chrono::FixedOffset::east_opt(2 * 3600).expect("a zone");
        let mut comment = entry("", None);
        comment.created_at = Some("2026-10-18T14:03:00Z".into());
        assert_eq!(when_in(&comment, &zone).as_deref(), Some("Oct 18, 16:03"));
        let mut review = entry("", Some("APPROVED"));
        review.submitted_at = Some("2026-10-19T08:30:00Z".into());
        assert_eq!(when_in(&review, &zone).as_deref(), Some("Oct 19, 10:30"));
        review.created_at = Some("2026-10-18T14:03:00Z".into());
        assert_eq!(
            when_in(&review, &zone).as_deref(),
            Some("Oct 18, 16:03"),
            "a comment's time wins when a payload carries both"
        );
        assert_eq!(when_in(&entry("", None), &zone), None);
        comment.created_at = Some("yesterday".into());
        assert_eq!(
            when_in(&comment, &zone),
            None,
            "an unreadable time shows none"
        );
    }

    #[test]
    fn bodies_keep_a_slot_for_every_entry_a_wrapper_included() {
        let conversation: PullConversation =
            serde_json::from_value(conversation_value()).expect("a conversation");
        let docs = prepare_prose(&conversation);
        assert_eq!(
            docs.len(),
            1 + conversation.comments.len()
                + conversation.reviews.len()
                + conversation.threads[0].comments.len()
        );
        assert!(docs[0].doc.is_some(), "the description");
        assert!(docs[1].doc.is_some(), "the comment");
        assert!(docs[2].doc.is_none(), "the wrapper has no body to derive");
        assert!(docs[3].doc.is_some(), "the request for changes");
        assert!(docs[4].doc.is_some(), "the thread's first comment");
        assert!(docs[5].doc.is_some(), "the thread's reply");
    }

    fn pull() -> Pull {
        let (route, _retire) = ev_live::DirectoryRoute::staged();
        let repository = GitHubRepository {
            web_url: "https://github.com".into(),
            owner: "example".into(),
            name: "ev".into(),
        };
        Pull::new(
            PullTarget {
                number: 42,
                repository: Some(repository.clone()),
            },
            Some(Scope {
                repository,
                machine: Arc::from("alpha"),
                route,
            }),
            None,
            false,
        )
    }

    fn loaded() -> Pull {
        let mut pull = pull();
        let conversation: PullConversation =
            serde_json::from_value(conversation_value()).expect("a conversation");
        assert!(pull.request("root", 1).is_some(), "the first read asks");
        assert!(pull.answer(
            1,
            PullsAnswer {
                reply: Ok(Arc::new(Reply::Conversation(conversation))),
                prose: Vec::new(),
                files: Vec::new(),
            }
        ));
        pull
    }

    fn failure(kind: ev_live::github_pulls::ConversationFailureKind, message: &str) -> PullsAnswer {
        PullsAnswer {
            reply: Ok(Arc::new(Reply::ConversationFailed(ConversationFailure {
                kind,
                message: message.into(),
            }))),
            prose: Vec::new(),
            files: Vec::new(),
        }
    }

    #[test]
    fn a_transient_refresh_failure_keeps_the_conversation_and_its_action() {
        use ev_live::github_pulls::ConversationFailureKind::Transient;

        let mut pull = loaded();
        pull.refresh = Refresh::Read;
        assert!(pull.request("root", 2).is_some());
        assert!(pull.answer(2, failure(Transient, "slow down")));
        assert!(pull.detail.is_some(), "the last read stays readable");
        assert!(pull.stale, "the reader says the content is stale");
        assert_eq!(
            pull.error.as_deref(),
            Some("Stale: showing the last read. slow down")
        );
        assert!(pull.start_scope().is_some(), "the action stays available");
    }

    #[test]
    fn a_confirmed_denial_clears_only_this_tabs_detail_and_action() {
        use ev_live::github_pulls::ConversationFailureKind::{Forbidden, Missing};

        for kind in [Missing, Forbidden] {
            let mut pull = loaded();
            pull.refresh = Refresh::Read;
            assert!(pull.request("root", 2).is_some());
            assert!(pull.answer(2, failure(kind, "gone")));
            assert!(pull.detail.is_none(), "{kind:?}: the detail is cleared");
            assert!(pull.prose.is_empty(), "{kind:?}: the prose is cleared");
            assert!(!pull.stale, "{kind:?}: a denial is not a stale hint");
            assert!(pull.start_scope().is_none(), "{kind:?}: no session action");
            assert_eq!(pull.error.as_deref(), Some("gone"));
        }
    }

    #[test]
    fn a_refusal_for_another_ticket_does_not_clear_the_conversation() {
        use ev_live::github_pulls::ConversationFailureKind::Missing;

        let mut pull = loaded();
        pull.refresh = Refresh::Read;
        assert!(pull.request("root", 2).is_some());
        assert!(!pull.answer(1, failure(Missing, "gone")), "a late ticket");
        assert!(pull.detail.is_some());
        assert!(pull.start_scope().is_some());
        assert!(pull.error.is_none());
    }

    #[test]
    fn a_styled_block_keeps_the_text_the_parser_marks() {
        let doc = document::derive("The `select` check reads [the route](https://example.com).");
        let Some(document::Piece::Row(at)) = doc.pieces.last() else {
            panic!("a paragraph");
        };
        let row = doc.rows.get(*at as usize).expect("the paragraph's row");
        let RowBody::Text(block) = &*row.body else {
            panic!("a text row");
        };
        assert_eq!(
            &*block.text, "The select check reads the route.",
            "markers are not words"
        );
        assert!(
            block
                .spans
                .iter()
                .any(|span| span.style.has(ev_live::row::SpanStyle::CODE)),
            "the code span survives"
        );
        assert!(
            block
                .spans
                .iter()
                .any(|span| span.style.has(ev_live::row::SpanStyle::LINK)),
            "the link span survives"
        );
    }
}
