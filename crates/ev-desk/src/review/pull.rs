//! A pull request conversation, read in its own movable view tab.
//!
//! The tab keeps the pull request's own identity and its own read. Changes
//! only lists pull requests; a row opens one tab per pull request and a
//! repeat selection focuses that tab instead of reading again.

use std::sync::Arc;

use ev_draw::color::Paint;
use ev_live::github_pulls::{ConversationFailure, Reply, Request, Scope};
use ev_protocol::{
    git_review::{File, FileStatus, GitHubRepository},
    github_pulls::{PullConversation, PullFile, PullFiles},
};
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};

pub(crate) use super::diff::PullPatch;
use super::{
    PullTarget,
    act::{self, Act, Offer},
    diff::Diff,
    page::{bar, file_rows, rule, state, text},
    same_repository,
    summary::{self, Folds, Overview},
};
use crate::{
    chrome::controls::{Button, IconButton, Kind, button, icon_button},
    feed::copy::{FeedClipboard, FeedCopy},
    icons::{Icon, Mark},
    theme::{Styles, Type, height, radius, role, space},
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
#[allow(clippy::struct_excessive_bools)] // each is a fact of its own
pub(super) struct Pull {
    number: u64,
    /// The repository first seen for this tab. A later resolution must keep
    /// it: the same number in another repository is another pull request.
    expected: Option<GitHubRepository>,
    scope: Option<Scope>,
    title: Option<String>,
    detail: Option<Arc<Reply>>,
    overview: Option<Box<Overview>>,
    /// The pull request's address on GitHub, spelled when it is adopted.
    url: Option<String>,
    view: PullView,
    files: Option<Arc<Reply>>,
    patches: Vec<Option<PullPatch>>,
    /// The file page as the diff reader's list shows it.
    roster: Vec<File>,
    /// The selected path while its replacement roster is being read.
    reselect_file: Option<String>,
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
    /// The comment being written, and the write on its way.
    act: Act,
    /// A write changed the pull request while a read was out, whose answer
    /// may be from before it.
    reread: bool,
}

/// The controls and content shown together in one frame.
#[derive(Clone, Copy, Default)]
struct PullView {
    changes: bool,
    folds: Folds,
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
            overview: None,
            url: None,
            view: PullView::default(),
            files: None,
            patches: Vec::new(),
            roster: Vec::new(),
            reselect_file: None,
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
            act: Act::default(),
            reread: false,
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
        Some((self.confirmed_scope()?.clone(), self.number))
    }

    /// The one request the tab may have in flight. A refresh asks again;
    /// content already on screen stays until the answer replaces it.
    pub(super) fn request(&mut self, root: &str, ticket: u64) -> Option<Request> {
        if self.pending.is_some() {
            return None;
        }
        if self.error.is_some() {
            return if self.stale {
                self.request_files(ticket)
            } else {
                None
            };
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
            return self.request_files(ticket);
        }
        self.refresh = Refresh::Idle;
        self.pending = Some((ticket, Lane::Read));
        Some(Request::Conversation(
            self.scope.as_ref()?.clone(),
            self.number,
        ))
    }

    fn request_files(&mut self, ticket: u64) -> Option<Request> {
        if !self.view.changes || self.files_request.is_none() {
            return None;
        }
        let scope = self.confirmed_scope()?.clone();
        let page = self.files_request.take()?;
        self.pending = Some((ticket, Lane::Files(page)));
        Some(Request::Files(scope, self.number, page))
    }

    /// The write a button asked for, sent through the scope the
    /// conversation was read from.
    pub(super) fn write(&mut self, ticket: u64) -> Option<Request> {
        if !self.act.queued() {
            return None;
        }
        let scope = self.confirmed_scope()?.clone();
        Some(match self.act.send(ticket, &scope)? {
            Ok(write) => Request::Write(scope, write),
            Err(id) => Request::Operation(scope, id),
        })
    }

    /// Adopts one reply. The ticket, the target and the route are the fences:
    /// a reply for another read, another pull request or a retired route is
    /// dropped and leaves the readable content alone.
    #[allow(clippy::too_many_lines)] // one arm per lane, each with its fence
    pub(super) fn answer(&mut self, ticket: u64, answer: PullsAnswer) -> bool {
        if self.act.sent(ticket) {
            if self.act.answer(&answer.reply) {
                self.read_again();
            }
            return true;
        }
        let Some((active, lane)) = self.pending else {
            return false;
        };
        if active != ticket {
            return false;
        }
        self.pending = None;
        let PullsAnswer {
            reply,
            mut overview,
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
                        self.target_confirmed &= self.scope.as_ref().is_some_and(|prior| {
                            prior.machine == scope.machine && prior.route == scope.route
                        });
                        self.scope = Some(scope.clone());
                        // the resolved route may be the one that already
                        // showed content, or a replacement for a retired one:
                        // read through it either way
                        self.refresh = Refresh::Read;
                    }
                    _ => self.unexpected_reply(),
                },
                Err(error) => self.keep_last_read(error.to_string()),
            },
            Lane::Read => match reply {
                Ok(reply) => match reply.as_ref() {
                    Reply::Conversation(conversation) if self.valid(conversation) => {
                        self.title = Some(conversation.item.summary.title.clone());
                        self.url = self
                            .scope
                            .as_ref()
                            .and_then(|scope| web_url(&scope.repository, self.number));
                        if let (Some(overview), Some(url)) = (&mut overview, &self.url) {
                            overview.keep_links(url);
                        }
                        let revised = self.detail.as_deref().is_some_and(|old| {
                            matches!(old, Reply::Conversation(old)
                                if (&old.head_sha, &old.base_sha)
                                    != (&conversation.head_sha, &conversation.base_sha))
                        });
                        if revised {
                            self.reset_files();
                        }
                        self.act.offer(
                            Offer::new(conversation),
                            self.scope.as_ref().expect("validated scope").clone(),
                        );
                        self.detail = Some(Arc::clone(&reply));
                        self.overview = overview;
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
                    _ => self.unexpected_reply(),
                },
                // a background read that did not finish keeps what reads and
                // says that it is the last read, instead of hiding the failure
                Err(error) => self.keep_last_read(error.to_string()),
            },
            Lane::Files(page) => match answer_file_page(self, page, reply) {
                Ok(reply) => {
                    if let Reply::Files(page) = reply.as_ref() {
                        self.roster = page.items.iter().map(listed).collect();
                    }
                    self.files = Some(reply);
                    self.patches = files;
                    self.files_error = None;
                    self.view.selected_file = self
                        .reselect_file
                        .take()
                        .and_then(|path| self.roster.iter().position(|file| file.path == path))
                        .unwrap_or_default();
                    self.view.patch_scroll_reset = true;
                }
                Err(message) => {
                    self.files = None;
                    self.patches.clear();
                    self.roster.clear();
                    self.files_error = Some(message);
                }
            },
        }
        if std::mem::take(&mut self.reread) {
            self.read_again();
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

    fn unexpected_reply(&mut self) {
        self.error =
            Some("The server returned a different GitHub result. Refresh to try again.".to_owned());
        self.stale = false;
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
                self.overview = None;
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

    /// Shows what a write changed. A read already on its way may have been
    /// answered before the write, so another follows it.
    fn read_again(&mut self) {
        if self.pending.is_some() {
            self.reread = true;
        } else {
            self.error = None;
            self.stale = false;
            self.refresh = Refresh::Read;
        }
    }

    /// Takes what the tab of the same pull request was writing.
    pub(super) fn resume(&mut self, act: Act) {
        self.act = act;
    }

    pub(super) fn into_act(self) -> Option<Act> {
        self.act.kept()
    }

    fn reset_files(&mut self) {
        if let Some(file) = self.roster.get(self.view.selected_file) {
            self.reselect_file = Some(file.path.clone());
        }
        self.files_request = self
            .files()
            .map(|files| files.page)
            .or(self.files_request)
            .or_else(|| self.view.changes.then_some(1));
        self.files = None;
        self.patches.clear();
        self.roster.clear();
        self.files_error = None;
        self.view.selected_file = 0;
        self.view.patch_scroll_reset = true;
    }

    fn files(&self) -> Option<&PullFiles> {
        match self.files.as_deref() {
            Some(Reply::Files(files)) => Some(files),
            _ => None,
        }
    }

    /// The repository on this connection, once the server confirmed it. Without
    /// it nothing is sent, opened or started for the pull request.
    fn confirmed_scope(&self) -> Option<&Scope> {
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
    let Some(scope) = pull.confirmed_scope() else {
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

/// The page of a pull request tab. The toolbar stays above the reading
/// surface, so switching and refreshing are available at any position.
pub(super) fn show(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    pull: &mut Pull,
    diff: &mut Diff,
    width: f32,
    clipboard: &mut FeedClipboard,
) {
    let page = Style::column()
        .size(Sizing::GROW, Sizing::GROW)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("pull-page"), &page, |ui| {
        let view = pull.view;
        // the toolbar spans the tab: the diff below it takes the whole width
        let toolbar = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(space::S16, space::S8))
            .gap(space::S4)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("toolbar"), &toolbar, |ui| {
            tabs(ui, styles, pull);
            ui.container(Id::new("spacer"), &Style::row().grow(), |_| {});
            actions(ui, styles, marks, pull, clipboard);
        });
        rule(ui, "toolbar-edge", false);
        if view.changes {
            notice(ui, styles, pull);
            changes(ui, styles, pull, view, diff, clipboard);
        } else {
            summary_page(ui, styles, marks, pull, width);
        }
    });
}

/// The reading column's box, centered under the page.
pub(super) fn measure() -> Style {
    Style::row().size(
        Sizing::grow_between(0.0, crate::theme::page::MEASURE + 2.0 * space::S16),
        Sizing::FIT,
    )
}

/// Summary and Changes as one segmented control; Changes carries its size.
fn tabs(ui: &mut Ui, styles: &Styles, pull: &mut Pull) {
    let group = Style::row()
        .size(Sizing::FIT, Sizing::Fixed(height::CONTROL))
        .gap(space::S2)
        .align(Align::Start, Align::Center);
    let shown = pull.view.changes;
    ui.container(Id::new("view-picker"), &group, |ui| {
        for (label, changes) in [("Summary", false), ("Changes", true)] {
            let id = Id::new(label);
            let selected = shown == changes;
            let mut style = Style::row()
                .size(Sizing::FIT, Sizing::Fixed(height::CONTROL))
                .padding(Edges::xy(space::S12, 0.0))
                .gap(space::S8)
                .radius(radius::CONTROL)
                .align(Align::Center, Align::Center);
            if selected {
                style = style.fill(Paint::indexed(role::FILL_2));
            } else if ui.hovered() == Some(ui.scoped(id)) {
                style = style.fill(Paint::indexed(role::FILL_1));
            }
            let totals = pull
                .overview
                .as_ref()
                .filter(|_| changes)
                .and_then(|overview| overview.totals.as_ref());
            let ink = if selected { role::TEXT } else { role::TEXT_2 };
            let clicked = ui
                .control(id, Role::Button, label, &style, |ui, _| {
                    text(ui, styles, "label", label, Type::UI, ink, false);
                    if let Some((added, removed)) = totals {
                        for (id, count, ink) in [
                            ("added", added, role::SUCCESS),
                            ("removed", removed, role::DANGER),
                        ] {
                            if !count.is_empty() {
                                text(ui, styles, id, count, Type::MONO, ink, false);
                            }
                        }
                    }
                })
                .clicked();
            if clicked {
                pull.view.changes = changes;
                ui.request_frame();
                if changes
                    && pull.files.is_none()
                    && pull.files_error.is_none()
                    && !matches!(pull.pending, Some((_, Lane::Files(_))))
                {
                    pull.files_request.get_or_insert(1);
                }
            }
        }
    });
}

fn actions(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    pull: &mut Pull,
    clipboard: &mut FeedClipboard,
) {
    let ready = pull.pending.is_none();
    if icon_button(
        ui,
        marks,
        Id::new("refresh-pull"),
        "Refresh",
        Icon::RefreshCw,
        IconButton::CONTROL.enabled(ready),
    ) {
        pull.request_refresh();
    }
    let confirmed = pull.confirmed_scope().is_some();
    let url = pull.url.as_deref().filter(|_| confirmed);
    // the buttons keep their places while the address is not yet known
    let id = Id::new("copy-pull");
    if icon_button(
        ui,
        marks,
        id,
        "Copy GitHub link",
        Icon::Link,
        IconButton::CONTROL.enabled(url.is_some()),
    ) && let Some(url) = url
        && let Some(order) = ui.last_click_order(ui.scoped(id))
    {
        clipboard.offer(order, FeedCopy::Text(url.to_owned()));
    }
    if icon_button(
        ui,
        marks,
        Id::new("open-pull"),
        "Open pull request on GitHub",
        Icon::ExternalLink,
        IconButton::CONTROL.enabled(url.is_some()),
    ) && let Some(url) = url
    {
        crate::app::open_url(url);
    }
    let loading = pull.detail.is_none() && pull.error.is_none();
    if confirmed {
        if button(
            ui,
            styles,
            None,
            Id::new("start"),
            Button::new(Kind::Primary, "Start session"),
        ) {
            pull.start = true;
        }
    } else if loading {
        button(
            ui,
            styles,
            None,
            Id::new("start"),
            Button::new(Kind::Primary, "Start session")
                .named("Session not ready")
                .enabled(false),
        );
    }
}

fn web_url(repo: &GitHubRepository, number: u64) -> Option<String> {
    let url = format!(
        "{}/{}/{}/pull/{number}",
        repo.web_url.trim_end_matches('/'),
        repo.owner,
        repo.name,
    );
    summary::source_matches(&url, &url).then_some(url)
}

/// What a failed read says, with its retry.
fn notice(ui: &mut Ui, styles: &Styles, pull: &mut Pull) {
    let Some(error) = pull.error.as_deref() else {
        return;
    };
    let stale = pull.stale;
    let mut retry = false;
    let outer = measure().padding(Edges {
        left: space::S16,
        right: space::S16,
        top: space::S12,
        bottom: 0.0,
    });
    ui.container(Id::new("pull-error"), &outer, |ui| {
        let again = Button::new(Kind::Secondary, "Retry").enabled(pull.pending.is_none());
        retry = failure(ui, styles, error, stale, Id::new("retry-pull"), again);
    });
    if retry {
        pull.request_refresh();
    }
}

/// What failed, with a button that tries it again. `stale`: what was read
/// before still shows.
pub(super) fn failure(
    ui: &mut Ui,
    styles: &Styles,
    error: &str,
    stale: bool,
    id: Id,
    again: Button<'_>,
) -> bool {
    let block = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(space::S12, space::S8))
        .gap(space::S12)
        .radius(radius::BLOCK)
        .fill(Paint::indexed(if stale {
            role::FILL_1
        } else {
            role::REMOVED_BG
        }))
        .align(Align::Start, Align::Center);
    let mut clicked = false;
    ui.container(Id::new("block"), &block, |ui| {
        let words = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("words"), &words, |ui| {
            let ink = if stale { role::TEXT_2 } else { role::DANGER };
            text(ui, styles, "message", error, Type::UI, ink, true);
        });
        clicked = button(ui, styles, None, id, again);
    });
    clicked
}

fn summary_page(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, pull: &mut Pull, width: f32) {
    // with nothing read yet the failure sits under the known title
    if pull.overview.is_some() {
        notice(ui, styles, pull);
    }
    let scroll = Style::column()
        .size(Sizing::GROW, Sizing::GROW)
        .align(Align::Start, Align::Center);
    let body = Style::column()
        .size(
            Sizing::grow_between(0.0, crate::theme::page::MEASURE + 2.0 * space::S16),
            Sizing::FIT,
        )
        .padding(Edges {
            left: space::S16,
            right: space::S16,
            top: space::S16,
            bottom: space::S32,
        })
        .gap(space::S24);
    if let Some(overview) = pull.overview.as_deref_mut() {
        overview.age(ui.now());
        ui.scroll(Id::new("discussion").with(pull.number), &scroll, |ui| {
            ui.container(Id::new("column"), &body, |ui| {
                summary::show(ui, styles, marks, overview, &mut pull.view.folds, width);
            });
        });
        let ready = pull.confirmed_scope().is_some();
        act::show(ui, styles, marks, &mut pull.act, ready, width);
    } else if pull.error.is_none() {
        ui.container(Id::new("column"), &body, |ui| {
            placeholder(ui, styles, pull);
        });
    } else {
        if let Some(title) = &pull.title {
            let head = measure().padding(Edges {
                left: space::S16,
                right: space::S16,
                top: space::S16,
                bottom: 0.0,
            });
            ui.container(Id::new("known"), &head, |ui| {
                text(ui, styles, "title", title, Type::DISPLAY, role::TEXT, true);
            });
        }
        notice(ui, styles, pull);
    }
}

/// The shape of the Summary while its read is out, so that little moves
/// when it arrives. The list's title is already known.
fn placeholder(ui: &mut Ui, styles: &Styles, pull: &Pull) {
    let bar_of = |ui: &mut Ui, id: &str, width: Sizing, height: f32| {
        let style = Style::row()
            .size(width, Sizing::Fixed(height))
            .radius(radius::SMALL)
            .fill(Paint::indexed(role::FILL_1));
        ui.container(Id::new(id), &style, |_| {});
    };
    let lines = |gap: f32| Style::column().size(Sizing::GROW, Sizing::FIT).gap(gap);
    ui.group(
        Id::new("loading"),
        Role::Label,
        "Loading conversation…",
        &lines(space::S24),
        |ui| {
            ui.container(Id::new("identity"), &lines(space::S12), |ui| {
                bar_of(ui, "chip", Sizing::Fixed(64.0), height::SMALL);
                if let Some(title) = &pull.title {
                    text(ui, styles, "title", title, Type::DISPLAY, role::TEXT, true);
                } else {
                    bar_of(ui, "title", Sizing::Percent(70.0), Type::DISPLAY.line);
                }
                bar_of(ui, "meta", Sizing::Percent(45.0), height::INLINE);
            });
            let card = lines(space::S24)
                .padding(Edges::all(space::S12))
                .radius(radius::FLOAT)
                .border(1.0, Paint::indexed(role::LINE));
            ui.container(Id::new("facts"), &card, |ui| {
                for (id, width) in [("reviews", 30.0), ("checks", 40.0), ("labels", 20.0)] {
                    bar_of(ui, id, Sizing::Percent(width), space::S16);
                }
            });
            ui.container(Id::new("description"), &lines(space::S12), |ui| {
                for (id, width) in [("one", 90.0), ("two", 96.0), ("three", 60.0)] {
                    bar_of(ui, id, Sizing::Percent(width), space::S12);
                }
            });
        },
    );
}

/// A changed file as the diff reader's list names it.
fn listed(file: &PullFile) -> File {
    File {
        path: file.path.clone(),
        status: match file.status.as_str() {
            "added" => FileStatus::Added,
            "removed" => FileStatus::Deleted,
            _ => FileStatus::Modified,
        },
        added: file.additions,
        removed: file.deletions,
        binary: false,
        mode: None,
        unreadable_path: false,
    }
}

/// The file rows shown before the list scrolls.
const FILES_SHOWN: usize = 5;

#[allow(clippy::too_many_lines)] // the bar, the list and the patch in order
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
    let Some(reply) = pull
        .files
        .clone()
        .filter(|_| pull.confirmed_scope().is_some())
    else {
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
        let count = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("count"), &count, |ui| {
            let heading = if files.next.is_some() || files.page > 1 {
                "Changed files on this page"
            } else {
                "Changed files"
            };
            text(ui, styles, "total", heading, Type::UI, role::TEXT, false);
        });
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
    rule(ui, "files-edge", false);
    if files.items.is_empty() {
        state(ui, styles, "No changed files on this page.");
        return;
    }
    let shown = u8::try_from(files.items.len().min(FILES_SHOWN)).unwrap_or(1);
    let list = Style::column().size(Sizing::GROW, Sizing::Fixed(height::LIST * f32::from(shown)));
    // Consume this frame's reset before a click can queue another one.
    pull.view.patch_scroll_reset = false;
    ui.scroll(
        Id::new("file-list").with(u64::from(files.page)),
        &list,
        |ui| {
            let rows = 0..pull.roster.len();
            if let Some((index, _)) =
                file_rows(ui, styles, &pull.roster, Some(view.selected_file), rows)
            {
                pull.view.selected_file = index;
                pull.view.patch_scroll_reset = true;
                ui.request_frame();
            }
        },
    );
    rule(ui, "patch-edge", false);
    if let Some((file, listed)) = files
        .items
        .get(view.selected_file)
        .zip(pull.roster.get(view.selected_file))
    {
        let patch = pull
            .patches
            .get(view.selected_file)
            .and_then(Option::as_ref);
        if view.patch_scroll_reset {
            diff.show_pull_patch(listed, patch);
        }
        selected_patch(ui, styles, file, patch, diff, clipboard);
    }
}

fn selected_patch(
    ui: &mut Ui,
    styles: &Styles,
    file: &PullFile,
    patch: Option<&PullPatch>,
    diff: &mut Diff,
    clipboard: &mut FeedClipboard,
) {
    if let Some(previous) = &file.previous_path {
        ui.container(Id::new("renamed"), &bar(), |ui| {
            text(
                ui,
                styles,
                "from",
                "Renamed from",
                Type::LABEL,
                role::TEXT_2,
                false,
            );
            text(
                ui,
                styles,
                "path",
                previous,
                Type::MONO,
                role::TEXT_2,
                false,
            );
        });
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
    if let Some(url) = pull
        .url
        .as_deref()
        .filter(|_| pull.confirmed_scope().is_some())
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

#[cfg(test)]
mod tests {
    use super::*;

    fn conversation_value() -> serde_json::Value {
        serde_json::json!({
            "repository": "example/ev",
            "item": {
                "number": 42,
                "title": "Keep the route",
                "state": "open",
                "author": {"login": "maya"},
                "body": "The description.",
                "actions": {"comment": true},
            },
            "viewer": {"login": "alice"},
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
                reply: Ok(Arc::new(Reply::Conversation(Box::new(conversation)))),
                overview: None,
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
            overview: None,
            files: Vec::new(),
        }
    }

    #[test]
    fn a_queued_write_cannot_be_sent_through_a_replacement_route() {
        let mut pull = loaded();
        pull.act.queue_fixture_comment();
        let original = pull.confirmed_scope().unwrap().clone();
        pull.request_refresh();
        assert!(matches!(
            pull.request("root", 12),
            Some(Request::Resolve(_))
        ));
        let (replacement, _retire) = ev_live::DirectoryRoute::staged();
        let newer = Scope {
            route: replacement,
            ..original
        };
        assert!(pull.answer(
            12,
            PullsAnswer {
                reply: Ok(Arc::new(Reply::Resolved(newer))),
                overview: None,
                files: Vec::new(),
            }
        ));
        assert!(matches!(
            pull.request("root", 13),
            Some(Request::Conversation(_, 42))
        ));
        assert!(pull.answer(
            13,
            PullsAnswer {
                reply: Ok(Arc::new(Reply::Conversation(Box::new(
                    serde_json::from_value(conversation_value()).unwrap()
                )))),
                overview: None,
                files: Vec::new(),
            }
        ));
        assert!(
            pull.write(14).is_none(),
            "never send a queued action through a replacement connection"
        );
    }

    #[test]
    fn refresh_reloads_the_displayed_files_page_and_reselects_the_path() {
        let files = |head: &str, paths: [&str; 2]| PullsAnswer {
            reply: Ok(Arc::new(Reply::Files(PullFiles {
                repository: "example/ev".into(),
                number: 42,
                page: 2,
                next: None,
                head_sha: head.repeat(40),
                base_sha: "2".repeat(40),
                additions: None,
                deletions: None,
                items: paths
                    .into_iter()
                    .map(|path| PullFile {
                        path: path.into(),
                        previous_path: None,
                        status: "modified".into(),
                        additions: 1,
                        deletions: 0,
                        patch: None,
                        patch_state: "missing".into(),
                    })
                    .collect(),
            }))),
            overview: None,
            files: Vec::new(),
        };
        let conversation = |head: &str| {
            let mut value = conversation_value();
            value["head_sha"] = head.repeat(40).into();
            value["base_sha"] = "2".repeat(40).into();
            PullsAnswer {
                reply: Ok(Arc::new(Reply::Conversation(Box::new(
                    serde_json::from_value(value).unwrap(),
                )))),
                overview: None,
                files: Vec::new(),
            }
        };
        let mut pull = pull();
        assert!(pull.request("root", 1).is_some());
        assert!(pull.answer(1, conversation("1")));
        pull.view.changes = true;
        pull.files_request = Some(2);
        assert!(matches!(
            pull.request("root", 2),
            Some(Request::Files(_, 42, 2))
        ));
        assert!(pull.answer(2, files("1", ["a", "b"])));
        assert_eq!(pull.files().unwrap().page, 2);
        pull.view.selected_file = 1;

        pull.request_refresh();
        let scope = pull.confirmed_scope().unwrap().clone();
        assert!(matches!(pull.request("root", 3), Some(Request::Resolve(_))));
        assert!(pull.answer(
            3,
            PullsAnswer {
                reply: Ok(Arc::new(Reply::Resolved(scope))),
                overview: None,
                files: Vec::new(),
            }
        ));
        assert!(matches!(
            pull.request("root", 4),
            Some(Request::Conversation(_, 42))
        ));
        assert!(pull.answer(4, conversation("3")));
        assert!(matches!(
            pull.request("root", 5),
            Some(Request::Files(_, 42, 2))
        ));
        assert!(pull.answer(5, files("3", ["b", "a"])));
        assert_eq!(pull.roster[pull.view.selected_file].path, "b");
    }

    #[test]
    fn changes_can_load_after_a_transient_conversation_refresh_failure() {
        use ev_live::github_pulls::ConversationFailureKind::Transient;

        let mut pull = loaded();
        pull.request_refresh();
        let scope = pull.confirmed_scope().unwrap().clone();
        assert!(matches!(pull.request("root", 2), Some(Request::Resolve(_))));
        assert!(pull.answer(
            2,
            PullsAnswer {
                reply: Ok(Arc::new(Reply::Resolved(scope))),
                overview: None,
                files: Vec::new(),
            }
        ));
        assert!(matches!(
            pull.request("root", 3),
            Some(Request::Conversation(_, 42))
        ));
        assert!(pull.answer(3, failure(Transient, "slow down")));
        assert!(pull.stale);
        assert!(pull.request("root", 4).is_none());

        pull.view.changes = true;
        pull.files_request = Some(1);
        assert!(matches!(
            pull.request("root", 5),
            Some(Request::Files(_, 42, 1))
        ));
    }

    #[test]
    fn stale_changes_cannot_load_through_an_unconfirmed_replacement_route() {
        use ev_live::github_pulls::ConversationFailureKind::Transient;

        let mut pull = loaded();
        pull.request_refresh();
        assert!(matches!(pull.request("root", 2), Some(Request::Resolve(_))));
        let (replacement, _retire) = ev_live::DirectoryRoute::staged();
        let scope = Scope {
            route: replacement,
            ..pull.confirmed_scope().unwrap().clone()
        };
        assert!(pull.answer(
            2,
            PullsAnswer {
                reply: Ok(Arc::new(Reply::Resolved(scope))),
                overview: None,
                files: Vec::new(),
            }
        ));
        assert!(matches!(
            pull.request("root", 3),
            Some(Request::Conversation(_, 42))
        ));
        assert!(pull.answer(3, failure(Transient, "slow down")));
        assert!(pull.stale);

        pull.view.changes = true;
        pull.files_request = Some(1);
        assert!(pull.request("root", 4).is_none());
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
        assert!(
            pull.confirmed_scope().is_some(),
            "the action stays available"
        );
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
            assert!(pull.overview.is_none(), "{kind:?}: the summary is cleared");
            assert!(!pull.stale, "{kind:?}: a denial is not a stale hint");
            assert!(
                pull.confirmed_scope().is_none(),
                "{kind:?}: no session action"
            );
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
        assert!(pull.confirmed_scope().is_some());
        assert!(pull.error.is_none());
    }
}
