//! Starting a session: Home (the message box), the directory page, and
//! the wait while the server prepares the session.
//!
//! Opening a page creates nothing on a server. The request goes out when
//! the reader sends the first message from Home, or chooses "Start
//! without a project" or "Start in directory". It is one request under
//! one id: a retry after a failure asks again under the same id, so a
//! lost answer cannot start two sessions, and a corrected directory is a
//! new start with a new id. While the request runs the page takes the
//! first message; on success the session opens in a tab and the message
//! goes out as its first input. Nothing here deletes what a server made.
//!
//! Home says where the session will run (machine, project, directory),
//! from its `@` mentions and, for what no mention names, the sidebar's
//! machine and project filters ([`Desk::context`]); see `crate::mention`
//! for the picker and its rules.

use std::ops::Range;
use std::sync::Arc;

use ev_client::{Create, VolumeSessionCreate};
use ev_live::{Models, RequestError, SessionKey};
use ev_ui::{TextFieldState, Ui};

use crate::app::{Desk, Notice, NoticeHost};
use crate::chrome::empty;
use crate::chrome::mentions::{Line, PickerView};
use crate::chrome::picker::{self, Staged, Which};
use crate::chrome::start::{self, DirectoryFacts, NO_SERVER};
use crate::directory_picker::{self, Browser, Query, Rows, Shown};
use crate::mention::{self, Catalog, Entry, Kind as MentionKind, Mention, Pick};
use crate::wiring::Mail;

/// What Home says when the answer to a start was lost: the session may
/// exist, and Retry asks again under the same id.
pub const LOST: &str = "The answer was lost and the session may have started; Retry asks again without starting a second";

/// What the directory page says of a path it will not send.
pub const BAD_PATH: &str = "Enter an absolute path, or one under ~, on the selected machine.";

/// What the reader did on Home that the page must act on.
enum HomeDid {
    Nothing,
    /// Start, or Enter: ask for the session.
    Send,
    /// Ask again under the same id.
    Retry,
    /// Escape on the directory page's session that failed.
    Back,
    /// Escape: the page goes.
    Leave,
}

/// Which page.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// "What would you like to do?" over a message box.
    Home,
    /// Machine, "Start without a project", a directory.
    Directory,
}

/// A session the server is asked for.
pub(crate) struct Prep {
    /// The id of the request, which a retry keeps.
    pub id: String,
    pub machine: String,
    /// Where it is being made: "Starting a General session on alpha…".
    pub status: String,
    create: StartRequest,
    /// Why the server did not start it, or that its answer was lost.
    pub failed: Option<String>,
    /// An earlier send may have started this session. Only resend this request.
    uncertain: bool,
}

#[derive(Clone, PartialEq, Eq)]
enum StartRequest {
    Plain(Create),
    Volume(VolumeSessionCreate),
}

impl StartRequest {
    fn id_mut(&mut self) -> &mut String {
        match self {
            Self::Plain(request) => &mut request.id,
            Self::Volume(request) => &mut request.id,
        }
    }
}

/// The page that replaces the conversation.
// independent switches of the page, not a state machine
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct Start {
    pub kind: Kind,
    /// The Home box, and the first-message box while a session starts.
    pub message: TextFieldState,
    /// The sources typed into the box with @, as pills in its text.
    pub(crate) refs: crate::chrome::refs::Refs,
    pull: Option<(ev_live::github_pulls::Scope, String)>,
    pub path: TextFieldState,
    /// The machine chosen on the directory page, by name.
    pub machine: Option<String>,
    pub error: Option<String>,
    /// The path the error was about: another one clears it.
    pub errant: String,
    pub focus: bool,
    pub prep: Option<Prep>,
    /// Home's mentions, in the order taken.
    pub mentions: Vec<Mention>,
    /// The machine a directory mention was named on: the directory is
    /// that machine's, whatever the sidebar's filter says later.
    pub pinned: Option<String>,
    /// Counts the changes of `mentions`, for what is made from them.
    pub rev: u64,
    /// The picker, while the box holds an `@` query.
    pub picker: Option<Picker>,
    browser: Browser,
    /// The folder rows last on screen, which the keys mean.
    shown: Shown,
    target_rev: u64,
    /// Escape closed the picker at this revision of the box: it opens
    /// again when the text changes.
    pub dismissed: Option<u64>,
    /// A word of the line asked to change its kind: the query whose `@`
    /// is at this offset replaces that kind's mention.
    pub replacing: Option<(usize, MentionKind)>,
    /// The line above the box, and what it was made from.
    pub line: Line,
    made: Option<LineKey>,
    /// Why Home did not take a mention.
    pub notice: Option<&'static str>,
    /// The machine the session would run on, as the line says.
    pub target: Option<String>,
    /// Home's settings for the session: model and effort picked, and the
    /// permission mode (empty: the server's default).
    pub staged: Staged,
    pub permission: String,
    /// The picks came from the records and the machine's models have not
    /// been checked against them yet.
    pub picks_unchecked: bool,
    /// The picker open, and the one the keyboard goes to next.
    pub open: Option<Which>,
    pub focus_picker: Option<Which>,
    /// The machine the lists below were asked of: a new machine asks
    /// again and drops the picks, which were the old machine's.
    pub lists_for: Option<String>,
    pub models: Option<Arc<Models>>,
    /// The providers of that machine that cannot run a turn, with why.
    pub blocked: Arc<[(String, String)]>,
    /// The machine answered for its providers, or said why not.
    pub credentials_in: bool,
    /// The last attempt failed and nothing changed since: Start reads
    /// Retry and asks for the same session again.
    retry: bool,
    /// The mode `/plan` or `/goal` turned the box into: the session
    /// starts in it.
    pub aim: Option<crate::chrome::composer::Aim>,
}

/// The picker of Home's mentions.
pub(crate) struct Picker {
    /// The query after the `@`.
    pub typed: String,
    /// Where `@query` is in the box.
    pub range: Range<usize>,
    pub entries: Vec<Entry>,
    directory: Option<Rows>,
    /// The row the keyboard is on.
    pub at: usize,
    /// The arrow keys put it there.
    chosen: bool,
    /// A machine's projects are being asked for.
    pub loading: bool,
    /// The machines whose catalog could not be listed, each with the
    /// line that says so: made with the rows, not every frame.
    pub failed: Vec<(Arc<str>, String)>,
    /// Some machine's projects are listed.
    pub listed: bool,
    /// The kind it replaces, opened from the line.
    pub replacing: Option<MentionKind>,
    /// What the rows were made from.
    made: PickerKey,
}

impl Picker {
    fn directory_query(&self) -> Option<Query<'_>> {
        self.directory.as_ref()?;
        Query::new(self.typed.strip_prefix("dir:")?)
    }

    fn directory_view<'a>(
        &'a self,
        browser: &'a Browser,
        machine: Option<&str>,
    ) -> Option<directory_picker::View<'a>> {
        Some(browser.view(machine?, self.directory_query()?, self.directory.as_ref()?))
    }
}

/// What the picker's rows are made from: the box's revision, the
/// mentions, and the generations of the machines and projects.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct PickerKey {
    text: u64,
    caret: usize,
    target: u64,
    folders: u64,
    rev: u64,
    machines: u64,
    projects: u64,
    /// The pills, whose sources the recents leave out, and the recents.
    sources: u64,
    recents: u64,
}

/// What the line above the box is made from.
#[derive(Clone, Debug, PartialEq, Eq)]
struct LineKey {
    rev: u64,
    machines: u64,
    projects: u64,
    machine: Option<String>,
    project: Option<String>,
}

impl Start {
    /// Holds nothing a reader would miss: Home, not the directory page,
    /// with no words, sources, directory or repository, pinned pull
    /// request or request on its way. The machine and project come from
    /// the sidebar's filters, and come back with the next Home.
    pub(crate) fn blank(&self) -> bool {
        self.kind == Kind::Home
            && self.message.text().trim().is_empty()
            && self.refs.pills.is_empty()
            && self.prep.is_none()
            && self.pull.is_none()
            && self
                .mentions
                .iter()
                .all(|m| matches!(m.kind(), MentionKind::Machine | MentionKind::Project))
    }

    /// The picks Home starts from on the machine it now targets: the
    /// ones last made there, else none, so that machine's defaults apply.
    /// A permission picked on another machine would override them in the
    /// create. Restored picks wait for the machine's models to be checked.
    pub(crate) fn take_picks(&mut self, saved: Option<&crate::record::workbench::HomePicks>) {
        self.staged = picker::Staged::default();
        self.permission.clear();
        self.picks_unchecked = false;
        let Some(saved) = saved.filter(|s| self.target.as_deref() == Some(&*s.machine)) else {
            return;
        };
        self.staged = picker::Staged {
            provider: saved.provider.clone(),
            model: saved.model.clone(),
            effort: saved.effort.clone(),
        };
        self.permission.clone_from(&saved.permission);
        self.picks_unchecked = true;
    }

    fn new(kind: Kind) -> Self {
        Self {
            kind,
            message: TextFieldState::new(),
            refs: crate::chrome::refs::Refs::sources_only(),
            pull: None,
            path: TextFieldState::new(),
            machine: None,
            error: None,
            errant: String::new(),
            focus: true,
            prep: None,
            mentions: Vec::new(),
            pinned: None,
            rev: 0,
            picker: None,
            browser: Browser::default(),
            shown: Shown::default(),
            target_rev: 0,
            dismissed: None,
            replacing: None,
            line: Line::default(),
            made: None,
            notice: None,
            target: None,
            staged: Staged::default(),
            permission: String::new(),
            picks_unchecked: false,
            open: None,
            focus_picker: None,
            lists_for: None,
            models: None,
            blocked: Arc::from(Vec::new()),
            credentials_in: false,
            retry: false,
            aim: None,
        }
    }

    /// Directory setup also accepts a first message once creation starts.
    pub(crate) fn shows_composer(&self) -> bool {
        self.kind == Kind::Home || self.prep.is_some()
    }

    /// The server is still asked and has not answered: the page waits.
    pub(crate) fn busy(&self) -> bool {
        self.prep.as_ref().is_some_and(|p| p.failed.is_none())
    }

    fn can_retry(&self) -> bool {
        self.retry
            || self.kind == Kind::Directory
            || self.prep.as_ref().is_some_and(|p| p.uncertain)
    }

    /// Home is shown and takes a screen reader's actions: no session is
    /// being made of its draft.
    pub(crate) fn home_takes_reader(&self) -> bool {
        self.kind == Kind::Home && !self.locked()
    }

    /// The mentions cannot change: a session is being made of them, or
    /// the page waits for one the directory page asked for.
    fn locked(&self) -> bool {
        self.busy() || (self.kind == Kind::Directory && self.prep.is_some())
    }

    fn changed_mentions(&mut self) {
        self.rev += 1;
        self.notice = None;
        if !self
            .mentions
            .iter()
            .any(|m| m.kind() == MentionKind::Directory)
        {
            self.pinned = None;
        }
    }
}

/// Removes the query and its following space when the token stood alone.
pub(crate) fn cut_query(message: &mut TextFieldState, range: Range<usize>) {
    let text = message.text();
    let alone = range.start == 0 || text[..range.start].ends_with(char::is_whitespace);
    let end = if alone && text[range.end..].starts_with(' ') {
        range.end + 1
    } else {
        range.end
    };
    message.select(range.start, end);
    message.insert("");
}

/// Where a session from Home runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Context {
    pub machine: Option<String>,
    /// The project's id.
    pub project: Option<String>,
    /// The directory used in place; `None` is a General session.
    pub directory: Option<String>,
}

/// A directory path as the form checks it: lexically, since the
/// directory is on another machine. A leading `~` is that machine's home,
/// which its server resolves.
pub fn check_path(path: &str) -> Result<(), &'static str> {
    let home = path == "~" || path.starts_with("~/");
    if path.trim().is_empty() || !(home || std::path::Path::new(path).is_absolute()) {
        return Err(BAD_PATH);
    }
    Ok(())
}

/// The token a recent puts back: a repository's mended if it was saved
/// before short tokens were checked.
fn recent_token(recent: &crate::record::workbench::RecentSource) -> std::borrow::Cow<'_, str> {
    if recent.kind == "repository" {
        crate::chrome::refs::repository_token(&recent.token, &recent.url)
    } else {
        std::borrow::Cow::Borrowed(&recent.token)
    }
}

/// The last part of a path, for a title.
fn base_name(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    trimmed
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
}

/// What a Home start copies into the session: the repository a mention
/// names and the sources its pills name. A session runs in a directory
/// or with copied sources, not both.
fn home_inputs(start: &Start) -> Result<Vec<ev_protocol::VolumeInput>, String> {
    let mut inputs = Vec::new();
    let mut directory = false;
    for mention in &start.mentions {
        match mention {
            Mention::Repository(spec) => inputs.push(
                crate::mention::repository_input(spec)
                    .ok_or_else(|| "Invalid GitHub repository mention".to_owned())?,
            ),
            Mention::Directory(_) => directory = true,
            _ => {}
        }
    }
    let pills = start.refs.inputs();
    if directory && !(inputs.is_empty() && pills.is_empty()) {
        return Err(if pills.is_empty() {
            crate::mention::REPO_OR_DIRECTORY.to_owned()
        } else {
            "Remove the directory to copy sources: a session runs in its directory or with copied sources.".to_owned()
        });
    }
    // a mention and a pill of the same repository are one source; two
    // sources under one folder are the reader's to rename
    for pill in pills {
        match inputs.iter().find(|input| input.name == pill.name) {
            Some(input) if *input == pill => {}
            Some(_) => {
                return Err(format!(
                    "Two sources would be ./{}: press Enter on the pill to rename its folder",
                    pill.name
                ));
            }
            None => inputs.push(pill),
        }
    }
    Ok(inputs)
}

impl Desk {
    /// Whether a page covers the conversation: Settings, or a page that
    /// starts a session.
    pub(crate) fn covered(&self) -> bool {
        self.archives.is_some()
            || self.machine_page.is_some()
            || self.project_page.is_some()
            || self.gallery.is_some()
    }

    /// Whether the active conversation's feed is what the page shows:
    /// no page covers it and no file or terminal view lies over it.
    pub fn conversation_shown(&self) -> bool {
        !self.covered()
            && matches!(
                self.command_resource(),
                Some(crate::panes::Resource::Session(_))
            )
    }

    /// Shows Home (Cmd-N, New, Go > Home). Creates nothing.
    pub fn open_home(&mut self) {
        self.show_start(Kind::Home);
    }

    pub(crate) fn stage_pull_session(&mut self, scope: ev_live::github_pulls::Scope, number: u64) {
        let repository = &scope.repository;
        let url = format!(
            "{}/{}/{}/pull/{number}",
            repository.web_url, repository.owner, repository.name
        );
        if !scope.route.is_current() || ev_protocol::github_pull_url(&url).is_none() {
            self.notify("This pull request is no longer available on the selected machine.".into());
            return;
        }
        self.drop_start();
        self.open_home();
        if let Some(start) = &mut self.start {
            start.mentions.clear();
            start.rev += 1;
            start.pinned = Some(scope.machine.to_string());
            // the pull request is a pill at the box's start, as if typed
            start.message.select(0, 0);
            start.message.insert(&format!("@{url} "));
            if let Some(region) = start.refs.follow_edits(&start.message) {
                start.refs.lift(&mut start.message, region, &|_| false);
            }
            start.pull = Some((scope, url));
        }
    }

    /// Shows the directory page (Cmd-Shift-N, More > New in directory).
    pub fn open_directory_page(&mut self) {
        self.show_start(Kind::Directory);
    }

    /// Whether a page that starts a session shows, and which.
    pub fn start_page(&self) -> Option<&'static str> {
        self.start.as_ref().map(|s| match (&s.prep, s.kind) {
            (Some(_), _) => "starting",
            (None, Kind::Home) => "home",
            (None, Kind::Directory) => "directory",
        })
    }

    /// The images retained by the local Home draft.
    pub fn home_chips(&self) -> &[crate::chrome::attach::Chip] {
        self.home_images.chips()
    }

    /// The words of Home's mentions, as their chips read, in order.
    pub fn start_mentions(&self) -> Vec<String> {
        self.start.as_ref().map_or_else(Vec::new, |s| {
            s.mentions.iter().map(|m| m.label().to_owned()).collect()
        })
    }

    /// What Home's strip says about the token under the caret, in a line:
    /// for tests and walkthroughs.
    pub fn home_strip(&mut self) -> Option<String> {
        use crate::chrome::refs::{PREFIXES, Reading};
        let start = self.start.as_mut()?;
        let (token, reading) = start.refs.reading(&start.message)?;
        Some(match reading {
            Reading::Prefixes(fits) => format!(
                "kinds: {}",
                fits.iter()
                    .map(|&at| PREFIXES[at].0)
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            Reading::Partial { what, expect, .. } => format!("{what}: needs {expect}"),
            Reading::Ready { title, detail, .. } => format!("{title} {detail}"),
            Reading::Wrong(why) => format!("@{token}: {why}"),
        })
    }

    /// Home's references that do not read: all of them, and those drawn red.
    pub fn home_broken(&mut self) -> (usize, usize) {
        let Some(start) = self.start.as_mut() else {
            return (0, 0);
        };
        (
            start.refs.unresolved_all(&start.message).len(),
            start.refs.unresolved(&start.message).count(),
        )
    }

    /// The rows of Home's picker and the one the keyboard is on, while it
    /// shows.
    pub fn start_picker(&self) -> Option<(Vec<String>, usize)> {
        let start = self.start.as_ref()?;
        let picker = start.picker.as_ref()?;
        let rows =
            if let Some(view) = picker.directory_view(&start.browser, start.target.as_deref()) {
                (0..view.len()).map(|n| view.label(n).to_owned()).collect()
            } else {
                picker.entries.iter().map(|e| e.label.clone()).collect()
            };
        Some((rows, picker.at))
    }

    #[cfg(any(all(test, target_os = "macos"), feature = "perf"))]
    pub(crate) fn home_first_folder(&self) -> Option<&str> {
        let start = self.start.as_ref()?;
        let picker = start.picker.as_ref()?;
        picker
            .directory_view(&start.browser, start.target.as_deref())?
            .name(0)
    }

    /// Whether the selected machine's folder is ready in the Home cache.
    #[cfg(feature = "probe")]
    pub fn home_has_cached_folders(&self, path: &str) -> bool {
        self.start
            .as_ref()
            .and_then(|start| Some(start.browser.has_listing(start.target.as_deref()?, path)))
            .unwrap_or(false)
    }

    /// What Home's line above the box says: machine, project, place.
    pub fn start_line(&self) -> Option<[&str; 3]> {
        let line = &self.start.as_ref()?.line;
        Some([&line.machine, &line.project, &line.place])
    }

    /// Why Home did not take a mention, while it says so.
    pub fn start_notice(&self) -> Option<&'static str> {
        self.start.as_ref()?.notice
    }

    /// Shows Home with `projects` in the catalog, `taken` as its chips
    /// and `text` in the box, the caret at its end: a screenshot's pose.
    pub fn stage_home(&mut self, projects: &[(&str, &str)], taken: Vec<Mention>, text: &str) {
        let list = projects
            .iter()
            .map(|(id, name)| ((*id).to_owned(), (*name).to_owned()))
            .collect();
        self.set_projects(list);
        // a pose before may have left a failed catalog
        self.catalog_failed.clear();
        self.start = None;
        self.start_kept.0.clear();
        self.start_context_kept = (Vec::new(), None);
        self.open_home();
        if let Some(start) = &mut self.start {
            start.mentions = taken;
            start.message.set_text(text);
            // references in the text become pills, as typing them would
            start.refs.reset(&start.message);
            start
                .refs
                .lift(&mut start.message, 0..text.len(), &|_| false);
            start.changed_mentions();
            start.focus = true;
        }
        self.again = true;
    }

    /// Has the catalog of `machine` fail with `why`, as the picker says it
    /// after [`Desk::stage_home`]: a screenshot's pose.
    pub fn stage_catalog_failed(&mut self, machine: &str, why: &str) {
        self.catalog_failed.push((machine.into(), why.into()));
        self.again = true;
    }

    /// What the Home page's box holds, when Home shows.
    pub fn start_message(&self) -> Option<&str> {
        Some(self.start.as_ref()?.message.text())
    }

    /// The mode `/plan` or `/goal` turned the Home page's box into.
    pub fn start_aim(&self) -> Option<crate::chrome::composer::Aim> {
        self.start.as_ref()?.aim
    }

    /// What Home last picked, kept for the next launch.
    pub fn home_picks(&self) -> Option<&crate::record::workbench::HomePicks> {
        self.restored.home.as_ref()
    }

    /// Whether Home has its machine's lists: the models, the server's
    /// defaults and the providers.
    pub fn start_lists_in(&self) -> bool {
        let Some(start) = &self.start else {
            return false;
        };
        let defaults = self.wiring.hub().server_defaults().load();
        start.models.is_some()
            && start.credentials_in
            && start
                .lists_for
                .as_deref()
                .is_some_and(|m| defaults.of(m).is_some())
    }

    /// Has Home wait for a session on its machine without asking for it,
    /// or show that it `failed`: a screenshot's pose.
    pub fn stage_home_prep(&mut self, failed: Option<&str>) {
        let machine = self.default_machine().unwrap_or_else(|| "alpha".to_owned());
        if let Some(start) = &mut self.start {
            start.prep = Some(Prep {
                id: ev_client::new_input_id(),
                status: format!("Starting a General session on {machine}\u{2026}"),
                machine,
                create: StartRequest::Plain(Create::default()),
                failed: failed.map(str::to_owned),
                uncertain: false,
            });
            // as a refusal leaves it: nothing changed since
            start.retry = failed.is_some();
        }
        self.again = true;
    }

    /// Why the server did not start the session the page waits for, when
    /// it refused.
    pub fn start_failure(&self) -> Option<&str> {
        self.start.as_ref()?.prep.as_ref()?.failed.as_deref()
    }

    /// "Start without a project" on the card: a General session on the
    /// default machine, at once.
    pub(crate) fn start_general(&mut self) {
        self.open_directory_page();
        self.begin_directory(true);
    }

    fn show_start(&mut self, kind: Kind) {
        self.close_archives();
        self.close_machine_page();
        self.close_project_page();
        // the page one is on keeps its words: a second press changes nothing
        if self.start.as_ref().is_none_or(|s| s.kind != kind) {
            self.drop_start();
            let mut page = Start::new(kind);
            // what was typed and not sent when a page was put away
            let kept = match kind {
                Kind::Home => &self.start_kept.0,
                Kind::Directory => &self.start_kept.1,
            };
            if !kept.is_empty() {
                let field = match kind {
                    Kind::Home => &mut page.message,
                    Kind::Directory => &mut page.path,
                };
                field.set_text(kept);
            }
            if kind == Kind::Home {
                // the pills come back with their words; a text that changed
                // since keeps only the pills it still holds
                page.refs = std::mem::replace(
                    &mut self.home_refs_kept,
                    crate::chrome::refs::Refs::sources_only(),
                );
                page.refs.rejoin(&page.message);
                let (mentions, pinned) = &self.start_context_kept;
                page.mentions.clone_from(mentions);
                page.pinned.clone_from(pinned);
            }
            self.start = Some(page);
        } else if let Some(start) = &mut self.start {
            start.focus = true;
        }
        // Home is a tab of its own, like a new tab in a browser: one per
        // window, opened in the command pane or selected where it is
        let (serial, _) = self.pages.open(crate::pages::Page::Home);
        let page = crate::panes::Resource::Page(serial);
        if !self.panes.select(page) {
            self.panes.place(self.panes.command(), page);
        }
        self.derive_selection();
        self.tabs_changed();
        self.leave_page();
    }

    /// Puts the page away: the conversation shows again.
    pub(crate) fn close_start(&mut self) {
        if self.start.is_some() {
            self.drop_start();
            self.leave_page();
        }
    }

    /// Takes the page away, keeping the words typed on it until they are
    /// sent or cleared: the page that opens next has them. A page that is
    /// waiting on the server was sent, so it keeps nothing.
    pub(crate) fn drop_start(&mut self) {
        if let Some(serial) = self.pages.close(crate::pages::Page::Home) {
            self.panes.remove(crate::panes::Resource::Page(serial));
            self.derive_selection();
            self.tabs_changed();
        }
        let Some(start) = self.start.take() else {
            return;
        };
        self.keep_start_text(start);
    }

    pub(crate) fn keep_start_text(&mut self, mut start: Start) {
        // Home's words are kept even while a session is made of them:
        // its answer is dropped once the page is gone, so they were not
        // sent; the directory page's path was
        if start.prep.is_some() && start.kind == Kind::Directory {
            if !start.message.text().trim().is_empty() {
                start.message.text().clone_into(&mut self.start_kept.0);
            }
            return;
        }
        match start.kind {
            Kind::Home => {
                start.message.text().clone_into(&mut self.start_kept.0);
                self.home_refs_kept = std::mem::take(&mut start.refs);
                if start.pull.is_none() {
                    self.start_context_kept = (start.mentions.clone(), start.pinned.clone());
                }
            }
            Kind::Directory => start.path.text().clone_into(&mut self.start_kept.1),
        }
    }

    pub(crate) fn leave_page(&mut self) {
        self.again = true;
        self.sync_watches();
    }

    /// The machine a new session runs on: the one chosen in the sidebar's
    /// filter, the only one there is, the local one, or the first that
    /// answers.
    fn default_machine(&self) -> Option<String> {
        if let Some(machine) = &self.filters.machine {
            return Some(machine.clone());
        }
        if let Some(only) = self.only_machine() {
            return Some(only.to_string());
        }
        let names = || self.side_machines.iter().map(|(name, _)| name);
        names()
            .find(|name| *name == "local")
            .or_else(|| names().next())
            .cloned()
    }

    /// The project the sidebar's filter carries, when it names one.
    fn filtered_project(&self) -> Option<String> {
        self.filters.project.clone().filter(|p| !p.is_empty())
    }

    /// Where a session from Home runs: what its mentions name, else the
    /// machine a directory was named on, else the sidebar's filters.
    pub(crate) fn context(&self, start: &Start) -> Context {
        let mut context = Context::default();
        for mention in &start.mentions {
            match mention {
                Mention::Machine(name) => context.machine = Some(name.clone()),
                Mention::Project { id, .. } => context.project = Some(id.clone()),
                Mention::Directory(path) => context.directory = Some(path.clone()),
                Mention::Repository(_) => {}
            }
        }
        if let Some((scope, _)) = &start.pull {
            context.machine = Some(scope.machine.to_string());
        } else if context.machine.is_none() {
            context.machine = start.pinned.clone().or_else(|| self.default_machine());
        }
        if context.project.is_none() {
            context.project = self.filtered_project();
        }
        context
    }

    /// Asks for a session from Home where its context says, with its
    /// settings; the box's words go out when it opens. After a failure,
    /// asking for the same session again keeps its id: a lost answer
    /// cannot start a second one.
    fn begin_home(&mut self) {
        let Some(start) = &self.start else {
            return;
        };
        let inputs = match home_inputs(start) {
            Ok(inputs) => inputs,
            Err(error) => {
                self.notify(error);
                return;
            }
        };
        if let Some((scope, url)) = &start.pull
            && (!scope.route.is_current() || !start.refs.pills.iter().any(|p| p.source.url == *url))
        {
            self.notify("The pull request target changed. Open it again in Changes.".into());
            return;
        }
        let context = self.context(start);
        let Some(machine) = context.machine else {
            self.notify(NO_SERVER.to_owned());
            return;
        };
        let status = match &context.directory {
            Some(path) => format!(
                "Starting a session in {} on {machine}\u{2026}",
                base_name(path)
            ),
            None => format!("Starting a General session on {machine}\u{2026}"),
        };
        // restored picks the machine's models have not confirmed yet are
        // not sent: the server's defaults apply, and the permission stays
        let unchecked = crate::chrome::picker::Staged::default();
        let staged = if start.picks_unchecked {
            &unchecked
        } else {
            &start.staged
        };
        let create = Create {
            id: ev_client::new_input_id(),
            general: context.directory.is_none(),
            cwd: context.directory.unwrap_or_default(),
            project_id: context.project,
            provider: staged.provider.clone(),
            model: staged.model.clone(),
            effort: staged.effort.clone(),
            permissions: start.permission.clone(),
            ..Create::default()
        };
        let repository = start.mentions.iter().find_map(|mention| match mention {
            Mention::Repository(spec) => Some(spec.as_str()),
            _ => None,
        });
        let (mut create, status) = if inputs.is_empty() {
            (StartRequest::Plain(create), status)
        } else {
            let request = VolumeSessionCreate {
                id: create.id,
                project_id: create.project_id,
                inputs,
                settings: ev_protocol::Settings {
                    provider: create.provider,
                    model: create.model,
                    effort: create.effort,
                    permissions: create.permissions,
                },
                pod: None,
            };
            (
                StartRequest::Volume(request),
                match repository {
                    Some(spec) => format!("Preparing {spec} on {machine}\u{2026}"),
                    None => format!("Preparing sources on {machine}\u{2026}"),
                },
            )
        };
        if let Some(old) = &start.prep
            && old.machine == machine
        {
            let new_id = std::mem::replace(create.id_mut(), old.id.clone());
            if create != old.create {
                *create.id_mut() = new_id;
            }
        }
        self.begin(machine, create, status);
    }

    /// Makes the line above Home's box again when what it says changed.
    fn refresh_line(&self, start: &mut Start) {
        let (machines, projects) = (self.dir_taken, self.projects_taken);
        let same = start.made.as_ref().is_some_and(|k| {
            k.rev == start.rev
                && k.machines == machines
                && k.projects == projects
                && k.machine == self.filters.machine
                && k.project == self.filters.project
        });
        if same {
            return;
        }
        let context = self.context(start);
        if start.target != context.machine {
            start.target.clone_from(&context.machine);
            start.target_rev += 1;
        }
        let project = match &context.project {
            None => "+ project".to_owned(),
            Some(id) => start
                .mentions
                .iter()
                .find_map(|m| match m {
                    Mention::Project { id: i, name } if i == id => Some(name.clone()),
                    _ => None,
                })
                .or_else(|| {
                    self.side_projects
                        .iter()
                        .find(|(i, _)| i == id)
                        .map(|(_, name)| name.clone())
                })
                .unwrap_or_else(|| "Project unavailable".to_owned()),
        };
        let repository = start.mentions.iter().find_map(|mention| match mention {
            Mention::Repository(spec) => Some(spec.as_str()),
            _ => None,
        });
        start.line = Line {
            machine: context
                .machine
                .as_ref()
                .map_or_else(|| NO_SERVER.to_owned(), |m| format!("Runs on {m}")),
            project,
            repository: repository.is_some(),
            place: repository
                .map(str::to_owned)
                .or(context.directory)
                .unwrap_or_else(|| "+ directory".to_owned()),
            machines: self.side_machines.len() > 1,
            remove: [
                MentionKind::Machine,
                MentionKind::Project,
                if repository.is_some() {
                    MentionKind::Repository
                } else {
                    MentionKind::Directory
                },
            ]
            .map(|kind| start.mentions.iter().position(|m| m.kind() == kind)),
        };
        start.made = Some(LineKey {
            rev: start.rev,
            machines,
            projects,
            machine: self.filters.machine.clone(),
            project: self.filters.project.clone(),
        });
    }

    /// Opens, follows or closes Home's picker by the `@` query before the
    /// caret; its rows are made again only when what they come from
    /// changed.
    #[allow(clippy::too_many_lines)] // what each query opens, in order
    fn refresh_picker(&self, start: &mut Start, ranked: Option<Rows>) {
        let revision = start.message.revision();
        let selection = start.message.selection();
        let reading = start
            .message
            .composition()
            .is_none()
            .then(|| mention::query(start.message.text(), selection))
            .flatten();
        let Some((range, typed)) = reading else {
            start.picker = None;
            start.browser.cancel();
            start.replacing = None;
            return;
        };
        if start.dismissed == Some(revision) {
            start.picker = None;
            start.browser.cancel();
            return;
        }
        start.dismissed = None;
        let painted_version = start.browser.version();
        start.browser.invalidate();
        let key = PickerKey {
            text: revision,
            caret: selection.1,
            target: start.target_rev,
            folders: start.browser.version(),
            rev: start.rev,
            machines: self.dir_taken,
            projects: self.projects_taken,
            sources: start.refs.revision(),
            recents: self.recent_rev,
        };
        let replacing = start
            .replacing
            .filter(|(at, _)| *at == range.start)
            .map(|(_, kind)| kind);
        if replacing.is_none() {
            start.replacing = None;
        }
        let catalog = Catalog {
            machines: &self.side_machines,
            projects: &self.side_projects,
            taken: &start.mentions,
            replacing,
            recents: &[],
        };
        let at_token_end = start.message.text()[range.end..]
            .chars()
            .next()
            .is_none_or(char::is_whitespace);
        let directory = typed
            .strip_prefix("dir:")
            .and_then(Query::new)
            .filter(|_| at_token_end);
        if let (Some(query), Some(machine)) = (directory, start.target.as_deref())
            && catalog.refusal(MentionKind::Directory).is_none()
        {
            if let Some(request) = start.browser.request(machine, query) {
                self.ask_home_directories(request);
            }
            // the folder rows come from the text and the listings alone: a
            // session or a project elsewhere must not move the highlight
            let key = PickerKey {
                machines: 0,
                projects: 0,
                sources: 0,
                recents: 0,
                ..key
            };
            if start.picker.as_ref().is_some_and(|p| p.made == key) {
                return;
            }
            let rows = ranked
                .filter(|_| painted_version == start.browser.version())
                .unwrap_or_else(|| start.browser.rank(machine, query));
            // rows that arrive under the same text keep the row the arrows
            // chose, by what it is
            let kept = start
                .picker
                .as_ref()
                .filter(|p| {
                    p.directory.is_some()
                        && p.chosen
                        && (p.made.text, p.made.caret, p.made.target)
                            == (key.text, key.caret, key.target)
                })
                .filter(|_| start.shown.is_of(query))
                .and_then(|p| {
                    let row = start.shown.view(query).key(p.at);
                    start.browser.view(machine, query, &rows).position(row)
                });
            let picker = start.picker.get_or_insert_with(|| Picker {
                typed: String::new(),
                range: 0..0,
                entries: Vec::new(),
                directory: None,
                at: 0,
                chosen: false,
                loading: false,
                failed: Vec::new(),
                listed: false,
                replacing,
                made: key,
            });
            picker.typed.clear();
            picker.typed.reserve(4100);
            picker.typed.push_str(typed);
            picker.range = range;
            picker.entries.clear();
            picker.directory = Some(rows);
            picker.at = kept.unwrap_or(0);
            picker.chosen = kept.is_some();
            picker.replacing = replacing;
            picker.made = key;
            return;
        }
        if start.picker.as_ref().is_some_and(|p| p.made == key) {
            return;
        }
        start.browser.cancel();
        // made on a miss, and only for a query that lists them
        let recents = if mention::lists_recents(typed, replacing.is_some()) {
            self.recents_for(start)
        } else {
            Vec::new()
        };
        let catalog = Catalog {
            recents: &recents,
            ..catalog
        };
        let entries = mention::entries(typed, &catalog);
        // a new query starts at its best match; new lists under the same
        // query keep the keyboard's row on the same words
        let at = start
            .picker
            .as_ref()
            .filter(|p| p.typed == typed)
            .and_then(|p| p.entries.get(p.at))
            .and_then(|old| entries.iter().position(|e| e.label == old.label))
            .unwrap_or(0);
        start.picker = Some(Picker {
            typed: typed.to_owned(),
            range,
            entries,
            directory: None,
            at,
            chosen: false,
            loading: self.wiring.hub().projects_asking(),
            failed: self
                .catalog_failed
                .iter()
                .map(|(machine, why)| {
                    let line = format!("Could not list projects on {machine}: {why}");
                    (Arc::clone(machine), line)
                })
                .collect(),
            // "Unassigned" is always there
            listed: self.side_projects.len() > 1,
            replacing,
            made: key,
        });
    }

    fn ask_home_directories(&self, request: directory_picker::Request) {
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let recent = (&*request.parent == "~/")
            .then(|| (self.wiring.directory().clone(), request.machine.clone()));
        self.wiring.hub().host_directories(
            request.machine,
            request.parent.to_string(),
            request.cancel,
            !request.speculative,
            move |reply| {
                let answer = reply
                    .listing
                    .map(|list| Arc::new(directory_picker::Listing::pack(list)))
                    .map_err(|failure| directory_picker::Failure {
                        kind: failure.kind,
                        text: failure.error.to_string(),
                    });
                let route = reply.route;
                let recent = recent.map_or_else(Arc::default, |(snapshot, machine)| {
                    directory_picker::recent(&snapshot.load(), &machine)
                });
                inbox.push(
                    Mail::HomeDirectories(
                        request.ticket,
                        directory_picker::Reply {
                            answer,
                            route,
                            recent,
                        },
                    ),
                    &waker,
                );
            },
        );
    }

    fn prefetch_home_directory(&self, ui: &mut Ui, start: &mut Start) {
        let Some(picker) = &start.picker else { return };
        let (Some(query), Some(rows), Some(machine)) = (
            picker.directory_query(),
            &picker.directory,
            start.target.as_deref(),
        ) else {
            return;
        };
        if !picker.chosen {
            start.browser.rest();
            return;
        }
        let key = (
            picker.made.folders,
            picker.made.target,
            picker.made.text,
            picker.at,
        );
        let (wake, request) =
            start
                .browser
                .prefetch(machine, query, rows, key, ui.frame_time().now);
        if let Some(wake) = wake {
            ui.request_frame_at(wake);
        }
        if let Some(request) = request {
            self.ask_home_directories(request);
        }
    }

    pub(crate) fn home_directories(&mut self, ticket: u64, answer: directory_picker::Reply) {
        let Some(mut start) = self.start.take() else {
            return;
        };
        self.refresh_line(&mut start);
        let query = (!start.locked()
            && start.message.composition().is_none()
            && start.dismissed != Some(start.message.revision()))
        .then(|| mention::query(start.message.text(), start.message.selection()))
        .flatten()
        .and_then(|(_, typed)| Query::new(typed.strip_prefix("dir:")?));
        let watch = start
            .browser
            .receive(ticket, start.target.as_deref(), query, answer);
        if let Some(watch) = watch {
            // an endpoint can move while nothing else happens: a failure on
            // the old one must not wait for a key
            let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
            self.wiring
                .hub()
                .on_route_retired(watch.route, watch.cancel, move || {
                    inbox.push(Mail::HomeRouteMoved, &waker);
                });
        }
        self.start = Some(start);
        self.again = true;
    }

    fn current_directory(start: &Start, picker: &Picker) -> bool {
        let route_current = picker
            .directory_query()
            .zip(start.target.as_deref())
            .is_some_and(|(query, machine)| start.browser.is_current(machine, query.parent));
        route_current
            && start.message.composition().is_none()
            && start.message.revision() == picker.made.text
            && start.message.selection() == (picker.range.end, picker.range.end)
            && start.message.text()[picker.range.end..]
                .chars()
                .next()
                .is_none_or(char::is_whitespace)
            && start.rev == picker.made.rev
            && start.target_rev == picker.made.target
    }

    /// Takes row `at` of the picker: a mention becomes a chip and its
    /// query leaves the box; a refused row says why and changes nothing.
    fn take_mention(&self, start: &mut Start, at: usize) {
        let Some(picker) = &start.picker else {
            return;
        };
        if let Some(view) = picker.directory_view(&start.browser, start.target.as_deref()) {
            if !Self::current_directory(start, picker) || at >= view.len() {
                return;
            }
            let path = view.path(at);
            self.record_mention(
                start,
                picker.range.clone(),
                picker.replacing,
                Mention::Directory(path),
            );
            return;
        }
        // with no row, accepting takes nothing and sends nothing
        let Some(entry) = picker.entries.get(at) else {
            return;
        };
        if let Some(why) = entry.refused {
            start.notice = Some(why);
            return;
        }
        let (range, replacing) = (picker.range.clone(), picker.replacing);
        match entry.pick.clone() {
            Pick::Take(taken) => self.record_mention(start, range, replacing, taken),
            Pick::TypeDirectory => {
                start.message.select(range.start, range.end);
                start.message.insert("@dir:");
                if let Some(kind) = replacing {
                    start.replacing = Some((range.start, kind));
                }
            }
            Pick::Hint => {}
            // a kind of source: the token stays open, its reading shows
            Pick::Kind(prefix) => {
                start.message.select(range.start, range.end);
                start.message.insert(&format!("@{prefix}"));
                start.picker = None;
                start.focus = true;
            }
            // a source used before: a pill at once, the caret after it
            Pick::Source(token) => {
                start.message.select(range.start, range.end);
                start.message.insert(&format!("@{token} "));
                if let Some(region) = start.refs.follow_edits(&start.message) {
                    start.refs.lift(&mut start.message, region, &|_| false);
                }
                start.picker = None;
                start.focus = true;
            }
        }
    }

    fn record_mention(
        &self,
        start: &mut Start,
        range: Range<usize>,
        replacing: Option<MentionKind>,
        taken: Mention,
    ) {
        cut_query(&mut start.message, range);
        self.attach_mention(start, replacing, taken);
    }

    fn attach_mention(&self, start: &mut Start, replacing: Option<MentionKind>, taken: Mention) {
        let machine = self.context(start).machine;
        if let Some(kind) = replacing {
            start.mentions.retain(|m| m.kind() != kind);
        }
        if taken.kind() == MentionKind::Directory {
            start.pinned = machine;
        }
        start.mentions.push(taken);
        start.changed_mentions();
        start.picker = None;
        start.replacing = None;
    }

    /// A word of the line above the box: a query for its kind at the end
    /// of the box, whose pick replaces that kind's mention.
    fn change_mention(start: &mut Start, kind: MentionKind) {
        let text = start.message.text();
        let space = if text.is_empty() || text.ends_with(char::is_whitespace) {
            ""
        } else {
            " "
        };
        let end = text.len();
        start.message.select(end, end);
        start.message.insert(&format!("{space}@{}", kind.prefix()));
        start.replacing = Some((end + space.len(), kind));
        start.dismissed = None;
        start.focus = true;
    }

    /// Escape in the picker: it closes and the text stays, but a query the
    /// line put there and nothing was typed after goes with it.
    fn dismiss_mention(start: &mut Start) {
        if let Some(picker) = &start.picker
            && let Some((at, kind)) = start.replacing
            && picker.range.start == at
            && picker.made.text == start.message.revision()
            && picker.typed == kind.prefix()
        {
            let range = picker.range.clone();
            cut_query(&mut start.message, range);
        }
        start.replacing = None;
        start.picker = None;
        start.dismissed = Some(start.message.revision());
    }

    /// Applies what the reader did to Home's mentions; whether anything
    /// changed.
    fn apply_home(&self, start: &mut Start, out: &mut empty::HomeOut) -> bool {
        let mut changed = out.changed;
        if let Some(at) = out.remove.filter(|&at| at < start.mentions.len()) {
            start.mentions.remove(at);
            start.changed_mentions();
            start.focus = true;
            changed = true;
        }
        if out.keys.pop {
            start.mentions.pop();
            start.changed_mentions();
            changed = true;
        }
        let rows = start.picker.as_ref().map_or(0, |picker| {
            picker
                .directory_view(&start.browser, start.target.as_deref())
                .map_or(picker.entries.len(), directory_picker::View::len)
        });
        if let Some((at, chosen)) = out.cursor
            && out.accepted_directory.is_none()
            && !out.changed
            && let Some(picker) = &start.picker
            && picker.directory.is_some()
            && let Some(query) = picker.directory_query()
            && let Some(view) = picker.directory_view(&start.browser, start.target.as_deref())
            && start.shown.is_of(query)
        {
            // the keys moved over the rows on screen. These may be others
            let row = start.shown.view(query).key(at);
            let found = chosen.then(|| view.position(row)).flatten();
            if let Some(at) = found
                && let Some(picker) = &mut start.picker
                && (picker.at, picker.chosen) != (at, true)
            {
                (picker.at, picker.chosen) = (at, true);
                changed = true;
            }
        }
        if out.keys.moved != 0
            && rows > 0
            && let Some(picker) = &mut start.picker
        {
            let n = rows.cast_signed();
            picker.at = (picker.at.cast_signed() + out.keys.moved)
                .rem_euclid(n)
                .cast_unsigned();
            changed = true;
        }
        if let Some(path) = out.accepted_directory.take() {
            let replacing = start.picker.as_ref().and_then(|p| p.replacing);
            self.attach_mention(start, replacing, Mention::Directory(path));
            changed = true;
        } else if out.keys.take
            && let Some(at) = start.picker.as_ref().map(|p| p.at)
        {
            self.take_mention(start, at);
            changed = true;
        }
        if let Some(at) = out.clicked {
            self.take_mention(start, at);
            start.focus = true;
            changed = true;
        }
        if out.keys.dismiss || out.dismissed {
            Self::dismiss_mention(start);
            changed = true;
        }
        if out.retry.is_some()
            && let Some(picker) = &start.picker
            && let Some(query) = picker.directory_query()
            && let Some(machine) = &start.target
        {
            start.browser.retry(machine, query.parent);
            start.focus = true;
            changed = true;
        } else if let Some(picker) = &mut start.picker
            && let Some((machine, _)) = out.retry.and_then(|at| picker.failed.get(at))
        {
            self.wiring.hub().refresh_projects(machine);
            // asked again: the picker says so until the answer comes
            picker.loading = true;
            changed = true;
        }
        if let Some(kind) = out.change {
            Self::change_mention(start, kind);
            changed = true;
        }
        if out.changed {
            start.notice = None;
        }
        changed
    }

    /// Asks for a session from the directory page: General, or in the
    /// directory the field holds.
    fn begin_directory(&mut self, general: bool) {
        let Some(start) = &mut self.start else {
            return;
        };
        let machine = start.machine.clone();
        let path = start.path.text().to_owned();
        let Some(machine) = machine.or_else(|| self.default_machine()) else {
            self.set_start_error(NO_SERVER.to_owned());
            return;
        };
        let (create, status) = if general {
            let create = Create {
                id: ev_client::new_input_id(),
                general: true,
                project_id: self.filtered_project(),
                ..Create::default()
            };
            (
                create,
                format!("Starting a General session on {machine}\u{2026}"),
            )
        } else if let Err(why) = check_path(&path) {
            self.set_start_error(why.to_owned());
            return;
        } else {
            let create = Create {
                id: ev_client::new_input_id(),
                cwd: path.clone(),
                project_id: self.filtered_project(),
                ..Create::default()
            };
            let status = format!(
                "Starting a session in {} on {machine}\u{2026}",
                base_name(&path)
            );
            (create, status)
        };
        self.begin(machine, StartRequest::Plain(create), status);
    }

    fn set_start_error(&mut self, why: String) {
        if let Some(start) = &mut self.start {
            start.errant = start.path.text().to_owned();
            start.error = Some(why);
            start.focus = true;
        }
        self.again = true;
    }

    fn begin(&mut self, machine: String, mut create: StartRequest, status: String) {
        let id = create.id_mut().clone();
        let prep = Prep {
            id,
            machine,
            status,
            create,
            failed: None,
            uncertain: false,
        };
        let kind = self.start.as_ref().map_or(Kind::Home, |s| s.kind);
        // sent: nothing is kept for the next page
        match kind {
            Kind::Home => {
                self.start_kept.0.clear();
                self.start_context_kept = (Vec::new(), None);
            }
            Kind::Directory => self.start_kept.1.clear(),
        }
        // the reader's elements of the draft as it was act on nothing now:
        // a press taken during the launch reaches the window only later,
        // perhaps after a failure unlocked the draft again
        if kind == Kind::Home {
            self.home_semantics.retire();
        }
        let start = self.start.get_or_insert_with(|| Start::new(kind));
        // the box keeps its words and takes more while the server works:
        // what it holds when the session opens is the first message
        start.prep = Some(prep);
        start.retry = false;
        start.picker = None;
        start.open = None;
        start.focus = true;
        self.send_prep();
        self.leave_page();
    }

    /// Sends the request of the page's session.
    fn send_prep(&mut self) {
        let Some(prep) = self.start.as_mut().and_then(|s| s.prep.as_mut()) else {
            return;
        };
        prep.failed = None;
        let (id, machine, create) = (prep.id.clone(), prep.machine.clone(), prep.create.clone());
        let (inbox, waker) = (std::sync::Arc::clone(&self.inbox), self.cx.waker.clone());
        let done = move |answer| inbox.push(Mail::Created(id, answer), &waker);
        let hub = self.wiring.hub();
        match create {
            StartRequest::Plain(create) => hub.create_session(&machine, create, done),
            StartRequest::Volume(create) => {
                if let Some((scope, _)) = self.start.as_ref().and_then(|start| start.pull.as_ref())
                {
                    hub.create_routed_volume_session(scope, create, done);
                } else {
                    hub.create_volume_session(&machine, create, done);
                }
            }
        }
        self.again = true;
    }

    /// Turns the Home tab into the session it started, in its pane and
    /// place, as a browser's new tab becomes the page it went to. Focus
    /// follows only if Home was what the reader was looking at; a session
    /// already open elsewhere stays there and Home's tab goes.
    fn open_started(&mut self, key: &SessionKey) {
        use crate::panes::Resource;
        let page = self
            .pages
            .close(crate::pages::Page::Home)
            .map(Resource::Page);
        let shown = page.is_some() && self.command_resource() == page;
        self.reveal(key);
        let resource = self.ensure_tab(key);
        match page {
            Some(page) if self.panes.replace(page, resource) => {}
            Some(_) => {}
            None => {
                self.panes.open(self.panes.command(), resource);
            }
        }
        let take = shown || page.is_none();
        if take {
            self.panes.select(resource);
        }
        self.derive_selection();
        self.tabs_changed();
        if take {
            self.focus_selected();
        }
    }

    /// The server's answer to a start. One for a page the reader left is
    /// dropped: the session it made shows in the sidebar.
    pub(crate) fn created(&mut self, id: &str, answer: Result<SessionKey, RequestError>) {
        let Some(start) = &mut self.start else {
            return;
        };
        let Some(prep) = start.prep.as_mut().filter(|p| p.id == id) else {
            return;
        };
        match answer {
            Ok(key) => {
                // The composer only treats a literal first character of `!`
                // as shell mode. Do not turn an indented message into one.
                let draft = start.message.text();
                // a box of pills alone says nothing: the sources start it
                let text = if start.refs.only_pills(&start.message) {
                    String::new()
                } else if draft.trim_start().starts_with('!') {
                    draft.to_owned()
                } else {
                    draft.trim().to_owned()
                };
                let home = start.kind == Kind::Home;
                let aim = start.aim;
                if let Some(started) = self.start.take()
                    && home
                {
                    self.remember_sources(&started);
                }
                self.open_started(&key);
                let mut images = if home {
                    self.home_owner = crate::attach_ops::home_owner();
                    self.home_image_notice = None;
                    self.home_thumbs.clear();
                    std::mem::replace(
                        &mut self.home_images,
                        crate::chrome::attach::Attachments::local(),
                    )
                } else {
                    crate::chrome::attach::Attachments::default()
                };
                let uploads = images.start_uploads();
                if let Some(at) = self.tabs.find(&key)
                    && let Some(tab) = self.tabs.get_mut(at)
                {
                    use crate::chrome::composer::Aim;
                    use crate::slash::Command;
                    match aim {
                        // Plan mode is asked for first, on the session's
                        // ordered queue, so the words are planned
                        Some(Aim::Plan) => {
                            tab.data.composer.start_draft(&text, images);
                            tab.data.composer.set_aim(Some(Aim::Plan));
                            self.run_slash_at(at, Command::Plan, None);
                        }
                        // the words are the goal, not a message
                        Some(Aim::Goal) => {
                            tab.data.composer.start_draft("", images);
                            self.run_slash_at(at, Command::Goal, Some(&text));
                        }
                        None => tab.data.composer.start_draft(&text, images),
                    }
                }
                for work in uploads {
                    self.attach_start(&key, work);
                }
                self.again = true;
            }
            Err(error) => {
                // Even a refusal of a retry need not account for an earlier send.
                prep.uncertain |= error.is_uncertain();
                prep.failed = Some(if prep.uncertain {
                    format!("{LOST}: {error}")
                } else {
                    format!("Could not start the session: {error}")
                });
                start.retry = true;
                self.again = true;
            }
        }
    }

    /// Declares Home, and the page of a session being made, and applies
    /// what the reader did on it.
    #[allow(clippy::too_many_lines)] // one declaration, top to bottom
    fn declare_home(&mut self, ui: &mut Ui, start: &mut Start) -> HomeDid {
        // what the frame's edits are measured against
        let edits = (start.rev, start.message.revision(), start.refs.revision());
        let locked = start.locked();
        self.refresh_line(start);
        if locked {
            start.picker = None;
            // the first key after a failed Start must not use a pre-lock row
            start.shown = Shown::default();
            start.browser.cancel();
            start.open = None;
        } else {
            self.refresh_picker(start, None);
        }
        self.home_lists(start);
        let slot = self.wiring.hub().server_defaults();
        self.defaults_taken = slot.generation();
        let defaults = slot.load();
        let settings = start.lists_for.as_deref().and_then(|m| defaults.of(m));
        let (model, effort, permissions) = settings.map_or(("", "", ""), |s| {
            (s.model.as_str(), s.effort.as_str(), s.permissions.as_str())
        });
        // what Start sends is what shows: unchecked restored picks wait
        // behind the server's defaults until the machine's models confirm
        let unchecked = picker::Staged::default();
        let picks = picker::Facts {
            models: start.models.as_deref(),
            staged: if start.picks_unchecked {
                &unchecked
            } else {
                &start.staged
            },
            model,
            effort,
            blocked: &start.blocked,
            permission: Some(picker::Permission {
                picked: &start.permission,
                default: permissions,
            }),
            // inert while the server prepares the session they went into
            disabled: locked,
            truncate: false,
        };
        // a source token is the strip's, not the mention picker's; a
        // reference that does not read keeps Start from sending
        let in_source = start.refs.reading(&start.message).is_some();
        let broken = !start.refs.unresolved_all(&start.message).is_empty();
        let picker = start
            .picker
            .as_ref()
            .filter(|_| !in_source)
            .map(|p| PickerView {
                entries: &p.entries,
                directory: p.directory_view(&start.browser, start.target.as_deref()),
                target: start.target_rev,
                route: start.browser.route_revision(),
                at: p.at,
                loading: p.loading,
                failed: &p.failed,
                listed: p.listed,
            });
        let retry = start.can_retry();
        let prep = start.prep.as_ref().map(|p| empty::HomePrep {
            status: &p.status,
            failed: p.failed.as_deref(),
            retry,
        });
        let busy = start.busy();
        let no_images = crate::chrome::attach::Attachments::default();
        let images = if start.kind == Kind::Home {
            &self.home_images
        } else {
            &no_images
        };
        let timed_notice = Notice::present(&mut self.notice, NoticeHost::Home);
        let facts = empty::HomeFacts {
            images,
            timed_notice,
            mentions: &start.mentions,
            line: &start.line,
            picker,
            directories: start.target.as_deref().and_then(|machine| {
                let replacing = start
                    .replacing
                    .is_some_and(|(_, kind)| kind == MentionKind::Directory);
                let already_taken = start
                    .mentions
                    .iter()
                    .any(|mention| mention.kind() == MentionKind::Directory);
                let has_repository = start
                    .mentions
                    .iter()
                    .any(|mention| mention.kind() == MentionKind::Repository);
                (!locked && !has_repository && (!already_taken || replacing)).then_some(
                    empty::Directories {
                        browser: &start.browser,
                        machine,
                        target: start.target_rev,
                        shown: &start.shown,
                        dismissed: start.dismissed,
                    },
                )
            }),
            notice: if start.kind == Kind::Home {
                start.notice.or(self.home_image_notice.as_deref())
            } else {
                start.notice
            },
            prep,
            // while a session is made, the page says where instead
            show_line: !(busy || start.kind == Kind::Directory && prep.is_some()),
            locked,
            can_start: !busy
                && !broken
                && (prep.is_some_and(|p| p.retry)
                    || !start.message.text().trim().is_empty()
                    || !images.is_empty()),
            aim: start.aim,
        };
        let can_start = facts.can_start;
        // a screen reader's action goes through the same operations as
        // the composer's own controls, before the frame shows the draft
        let home = start.kind == Kind::Home && !locked;
        if locked {
            self.home_semantics.locked();
        }
        let press_start = home
            && self
                .home_semantics
                .apply(&mut start.message, &mut start.refs, &mut start.focus);
        let mut out = empty::home(
            ui,
            &self.styles,
            &facts,
            &picks,
            (&mut start.open, &mut start.focus_picker),
            &mut start.message,
            &mut start.refs,
            &mut start.focus,
            &mut self.marks,
            &mut self.home_thumbs,
        );
        out.start |= press_start;
        let painted_revision = start.message.revision();
        if out.leave_aim {
            start.aim = None;
            self.again = true;
        } else if let Some(aim) = out.aim {
            start.aim = Some(aim);
            self.again = true;
        }
        self.home_images_out(start, &out);
        if !locked {
            if self.apply_home(start, &mut out) {
                self.refresh_line(start);
                let rank = (start.rev == edits.0 && start.message.revision() == painted_revision)
                    .then(|| out.ranked.take())
                    .flatten();
                // the text field already painted warm results and their
                // preview. A second frame would just redraw those rows.
                self.again |=
                    rank.is_none() || out.dismissed || out.retry.is_some() || out.remove.is_some();
                self.refresh_picker(start, rank);
                if out.changed
                    && let Some((at, true)) = out.cursor
                    && let Some(picker) = &mut start.picker
                    && picker.directory.is_some()
                    && start.message.revision() == painted_revision
                {
                    (picker.at, picker.chosen) = (at, true);
                }
            }
            Self::remember_shown(
                start,
                out.painted_route
                    .filter(|_| start.message.revision() == painted_revision),
            );
            self.prefetch_home_directory(ui, start);
            if Self::apply_picks(start, &out.pick, model, effort) {
                self.remember_home_picks(start);
                start.retry = false;
                // the menu is done: the next words go to the message
                start.focus = true;
                self.again = true;
            }
        }
        // an edit of the words, the chips or the settings makes Retry
        // Start again
        if start.retry && edits != (start.rev, start.message.revision(), start.refs.revision()) {
            start.retry = false;
            self.again = true;
        }
        // one check of what is sent, after this frame's edits, for Enter
        // and the button alike: a last reference with nothing after it
        // becomes a pill, and one that does not read keeps Start back
        if !locked && ((out.submitted && !out.keys.take) || out.start) {
            start.refs.finish(&mut start.message, &|_| false);
            if let Some(first) = start.refs.unresolved_all(&start.message).first() {
                if home {
                    self.home_semantics.refused(&start.message, first.clone());
                }
                start.message.select(first.end, first.end);
                start.focus = true;
                out.submitted = false;
                out.start = false;
                self.again = true;
            }
        }
        if start.kind == Kind::Home {
            self.home_semantics.publish(
                ui,
                &mut crate::home_semantics::Frame {
                    message: &start.message,
                    refs: &mut start.refs,
                    can_start,
                    field: out.field_rect,
                    start: out.start_rect,
                },
            );
        }
        self.home_action(start, &out, start.can_retry())
    }

    /// Keeps the folder rows this frame painted, under `route`, for the keys
    /// of the next.
    fn remember_shown(start: &mut Start, route: Option<u64>) {
        let shown = &mut start.shown;
        shown.version = start.browser.version();
        shown.target = start.target_rev;
        shown.place = (start.message.revision(), start.message.selection());
        let picker = start
            .picker
            .as_ref()
            .filter(|p| p.made.text == shown.place.0);
        if let Some(route) = route
            && let Some(picker) = picker
            && let Some(query) = picker.directory_query()
            && let Some(rows) = picker.directory
            && let Some(machine) = start.target.as_deref()
        {
            shown.take(&start.browser, machine, query, rows);
            shown.route = route;
            (shown.at, shown.chosen) = (picker.at, picker.chosen);
        } else {
            shown.clear();
            (shown.at, shown.chosen) = (0, false);
        }
    }

    fn home_action(&self, start: &Start, out: &empty::HomeOut, retry: bool) -> HomeDid {
        if (out.submitted && !out.keys.take) || out.start {
            return match &start.prep {
                // the server is still asked: Start waits
                Some(prep) if prep.failed.is_none() => HomeDid::Nothing,
                Some(_) if retry => HomeDid::Retry,
                _ if start.message.text().trim().is_empty()
                    && (start.kind != Kind::Home || self.home_images.is_empty()) =>
                {
                    HomeDid::Nothing
                }
                _ => HomeDid::Send,
            };
        }
        if out.escaped {
            return if start.kind == Kind::Directory && start.prep.is_some() {
                HomeDid::Back
            } else {
                HomeDid::Leave
            };
        }
        HomeDid::Nothing
    }

    fn home_images_out(&mut self, start: &Start, out: &empty::HomeOut) {
        if start.kind != Kind::Home {
            return;
        }
        if out.changed {
            self.home_image_notice = None;
        }
        if start.locked() {
            return;
        }
        if let Some(image) = out.pasted.clone() {
            self.home_image_notice = None;
            let work = self.home_images.paste(image);
            self.home_work(work);
        }
        if let Some(id) = out.images.remove {
            self.home_image_notice = None;
            self.home_images.remove(id);
            self.forget_icons();
            self.again = true;
        }
        if let Some(id) = out.images.retry
            && let Some(work) = self.home_images.retry(id)
        {
            self.home_image_notice = None;
            self.home_work(work);
        }
        if let Some(id) = out.images.annotate {
            self.begin_home_canvas(id);
        }
    }

    /// Keeps the sources a session started with, most recent first, for
    /// the picker to offer again; one entry per source, at most twenty.
    fn remember_sources(&mut self, start: &Start) {
        use crate::record::workbench::{HomePicks, RecentSource};
        let project = self.context(start).project.unwrap_or_default();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let home = self.restored.home.get_or_insert_with(HomePicks::default);
        for pill in &start.refs.pills {
            let source = &pill.source;
            if source.kind.is_place() || source.url.is_empty() {
                continue;
            }
            // one row per source, however its token was spelled
            home.recent.retain(|r| {
                r.url != source.url
                    || !matches!(
                        crate::chrome::refs::read_in(&recent_token(r), true),
                        Some(crate::chrome::refs::Reading::Ready { source: saved, .. })
                            if saved.same_as(source)
                    )
            });
            let (kind, label) = match source.kind {
                crate::chrome::refs::Kind::Pull => ("pull request", source.label.clone()),
                crate::chrome::refs::Kind::Jira => ("ticket", source.label.clone()),
                _ => (
                    "repository",
                    source
                        .detail
                        .strip_prefix("github.com/")
                        .unwrap_or(&source.detail)
                        .to_owned(),
                ),
            };
            home.recent.insert(
                0,
                RecentSource {
                    token: source.token(),
                    label,
                    kind: kind.to_owned(),
                    url: source.url.clone(),
                    project: project.clone(),
                    used: now,
                },
            );
        }
        home.recent.truncate(20);
        self.recent_rev += 1;
        let home = home.clone();
        if let Some(persist) = &self.persist {
            persist.home(&home);
        }
    }

    /// The sources the picker offers again: those used with the project
    /// chosen first, then the rest, newest first; none already attached.
    fn recents_for(&self, start: &Start) -> Vec<crate::mention::Recent> {
        let Some(home) = &self.restored.home else {
            return Vec::new();
        };
        let project = self.context(start).project.unwrap_or_default();
        let mut recent: Vec<_> = home
            .recent
            .iter()
            .map(|r| (r, recent_token(r)))
            // left out: what a pill holds already, pinned the same way;
            // another branch or commit of it is another source
            .filter(|(_, token)| {
                let Some(crate::chrome::refs::Reading::Ready { source, .. }) =
                    crate::chrome::refs::read_in(token, true)
                else {
                    return true;
                };
                !start.refs.pills.iter().any(|p| p.source.same_as(&source))
            })
            .collect();
        recent.sort_by_key(|(r, _)| (r.project != project, std::cmp::Reverse(r.used)));
        recent
            .into_iter()
            .map(|(r, token)| crate::mention::Recent {
                label: r.label.clone(),
                token: token.into_owned(),
                detail: match r.kind.as_str() {
                    "pull request" => "Pull request, used before",
                    "ticket" => "Ticket, used before",
                    _ => "Repository, used before",
                },
            })
            .collect()
    }

    /// Keeps Home's picks for its machine, in this run and the next.
    fn remember_home_picks(&mut self, start: &Start) {
        let Some(machine) = start.target.as_deref() else {
            return;
        };
        let picks = crate::record::workbench::HomePicks {
            machine: machine.to_owned(),
            provider: start.staged.provider.clone(),
            model: start.staged.model.clone(),
            effort: start.staged.effort.clone(),
            permission: start.permission.clone(),
            recent: self
                .restored
                .home
                .as_ref()
                .map(|home| home.recent.clone())
                .unwrap_or_default(),
        };
        if let Some(persist) = &self.persist {
            persist.home(&picks);
        }
        self.restored.home = Some(picks);
    }

    /// Takes what the pickers picked into Home's settings; whether one
    /// changed.
    fn apply_picks(
        start: &mut Start,
        pick: &picker::Out,
        model_now: &str,
        effort_now: &str,
    ) -> bool {
        let mut changed = false;
        // a model picked from the machine's current list is checked; a
        // permission or an effort alone leaves restored picks waiting
        if pick.model.is_some() && start.models.is_some() {
            start.picks_unchecked = false;
        }
        if let Some((provider, model)) = &pick.model {
            if let Some(models) = &start.models {
                start.staged.pick_model(models, provider, model, effort_now);
            } else {
                provider.clone_into(&mut start.staged.provider);
                model.clone_into(&mut start.staged.model);
            }
            if start.staged.model == model_now && start.staged.provider.is_empty() {
                start.staged.model.clear();
            }
            changed = true;
        }
        if let Some(effort) = &pick.effort {
            effort.clone_into(&mut start.staged.effort);
            changed = true;
        }
        if let Some(mode) = &pick.permission {
            mode.clone_into(&mut start.permission);
            changed = true;
        }
        changed
    }

    /// Declares the page that starts a session, and applies what the
    /// reader did on it.
    pub(crate) fn declare_start(&mut self, ui: &mut Ui) {
        let Some(mut start) = self.start.take() else {
            return;
        };
        let mut keep = true;
        if start.shows_composer() {
            match self.declare_home(ui, &mut start) {
                HomeDid::Nothing => {}
                HomeDid::Send => {
                    self.start = Some(start);
                    self.begin_home();
                    return;
                }
                HomeDid::Retry => {
                    self.start = Some(start);
                    self.send_prep();
                    return;
                }
                HomeDid::Back => {
                    // back to the directory page, which asked; what was
                    // typed for the first message waits on Home
                    if !start.message.text().trim().is_empty() {
                        start.message.text().clone_into(&mut self.start_kept.0);
                    }
                    start.message.clear();
                    start.prep = None;
                    start.focus = true;
                    self.again = true;
                }
                HomeDid::Leave => keep = false,
            }
        } else {
            let machines = self.side_machines.clone();
            let chosen = start.machine.clone().or_else(|| self.default_machine());
            let facts = DirectoryFacts {
                machines: &machines,
                chosen: chosen.as_deref(),
                error: start.error.as_deref(),
            };
            let out = start::directory(ui, &self.styles, &facts, &mut start.path, &mut start.focus);
            if out.changed && start.error.is_some() && start.path.text() != start.errant {
                start.error = None;
                self.again = true;
            }
            if let Some(machine) = out.machine {
                self.again = true;
                start.machine = Some(machine);
                start.error = None;
                start.focus = true;
            }
            if out.clear {
                self.again = true;
                start.path.clear();
                start.error = None;
                start.focus = true;
            }
            keep = !out.escaped;
            if out.general || out.directory {
                self.start = Some(start);
                self.begin_directory(out.general);
                return;
            }
        }
        if keep {
            self.start = Some(start);
        } else {
            // Escape in the page's own field: it goes, its words stay
            self.keep_start_text(start);
            self.leave_page();
        }
    }
}

#[cfg(test)]
mod picks_tests {
    use super::{Kind, Start};
    use crate::record::workbench::HomePicks;

    #[test]
    fn home_takes_only_the_picks_of_the_machine_it_targets() {
        let alpha = HomePicks {
            machine: "alpha".into(),
            model: "gpt-b".into(),
            permission: "full-access".into(),
            ..HomePicks::default()
        };
        let mut start = Start::new(Kind::Home);
        start.target = Some("alpha".into());
        start.take_picks(Some(&alpha));
        assert_eq!(start.staged.model, "gpt-b");
        assert_eq!(start.permission, "full-access");
        assert!(start.picks_unchecked);
        // moving to beta drops alpha's permission too: beta's default applies
        start.target = Some("beta".into());
        start.take_picks(Some(&alpha));
        assert!(start.staged.is_empty());
        assert_eq!(start.permission, "");
        assert!(!start.picks_unchecked);
    }

    #[test]
    fn only_a_model_from_the_current_list_checks_restored_picks() {
        use crate::chrome::picker::Out;
        let alpha = HomePicks {
            machine: "alpha".into(),
            model: "gpt-b".into(),
            ..HomePicks::default()
        };
        let mut start = Start::new(Kind::Home);
        start.target = Some("alpha".into());
        start.take_picks(Some(&alpha));
        let permission = Out {
            permission: Some("ask".into()),
            ..Out::default()
        };
        assert!(crate::app::Desk::apply_picks(
            &mut start,
            &permission,
            "",
            ""
        ));
        assert!(start.picks_unchecked, "a permission edit checks no model");
        // with no list yet, a model pick is not checked either
        let model = Out {
            model: Some(("codex".into(), "gpt-a".into())),
            ..Out::default()
        };
        crate::app::Desk::apply_picks(&mut start, &model, "", "");
        assert!(start.picks_unchecked);
        start.models = Some(std::sync::Arc::new(ev_live::Models::default()));
        crate::app::Desk::apply_picks(&mut start, &model, "", "");
        assert!(!start.picks_unchecked, "picked from the current list");
    }
}
