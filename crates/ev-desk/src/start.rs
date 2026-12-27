//! Starting a session: Home (the message box), the directory page, and
//! the wait while the server prepares the session.
//!
//! Opening a page creates nothing on a server. The request goes out when
//! the reader sends the first message from Home, or chooses "Start
//! without a project" or "Start in directory". It is one request under
//! one id: a retry after a failure asks again under the same id, so a
//! lost answer is retried with the same id, and a corrected directory is a
//! new start with a new id. While the request runs the page takes the
//! first message. After an uncertain creation, the opened draft needs review
//! before it is sent. Nothing here deletes what a server made.
//!
//! Home says where the session will run (machine, directory) from its `@`
//! mentions and, for a machine no mention names, the sidebar's filter
//! ([`Desk::context`]); see `crate::mention` for the picker and its rules.

pub(crate) mod durable;

use std::ops::Range;
use std::sync::Arc;

use ev_client::{Create, VolumeSessionCreate};
use ev_live::{Models, RequestError, SessionKey};
use ev_ui::surface::{Change, Surface};
use ev_ui::{Id, PaintCx, SurfaceView, TextFieldState, Ui};

use crate::app::{Desk, Notice, NoticeHost};
use crate::chrome::composer::{self, Aim, Composer, conversation_column, conversation_frame};
use crate::chrome::empty;
use crate::chrome::mentions::{Line, PickerView};
use crate::chrome::picker::{self, Staged, Which};
use crate::chrome::start::{self, DirectoryFacts, NO_SERVER};
use crate::directory_picker::{self, Browser, Query, Rows, Shown};
use crate::feed::{
    model::{FeedList, Folds},
    paint::{FeedPrepare, note},
};
use crate::mention::{self, Catalog, Entry, Kind as MentionKind, Mention, Pick};
use crate::wiring::Mail;

/// What Home says when the answer to a start was lost: the session may
/// exist, and Retry asks again under the same id.
pub const LOST: &str =
    "The answer was lost and the session may have started; Retry uses the same session ID";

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
    /// The connection a plain create and all of its retries belong to.
    route: Option<ev_live::DirectoryRoute>,
    review: SetupReview,
    /// Why the server did not start it, or that its answer was lost.
    pub failed: Option<String>,
    /// An earlier send may have started this session. Only resend this request.
    uncertain: bool,
}

/// A destructive navigation pauses handoff, not the server request.
enum SetupReview {
    None,
    Waiting,
    Answered(Result<ev_live::CreatedSession, RequestError>),
}

/// An unknown earlier creation may have been replaced before a retry.
fn confirmed_incarnation(incarnation: Option<String>, prep: Option<&Prep>) -> Option<String> {
    incarnation.filter(|_| !prep.is_some_and(|prep| prep.uncertain))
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

/// The page of a session with sources from Start until the server has
/// recorded it. It reads as the session will: the message sent, the line
/// that says what happens, and the session's own composer, which moves
/// into the session's tab with what was typed since.
pub(crate) struct PendingStart {
    /// Home as Start left it: the request, and what Edit sources reopens.
    draft: Start,
    pub(crate) composer: Composer,
    /// What the box held before this frame's keys, for a command that
    /// cannot run yet.
    box_was: String,
    pub(crate) owner: u64,
    /// What the server said it does now.
    step: Option<String>,
    confirm_discard: bool,
    deferred_answer: Option<Result<ev_live::CreatedSession, RequestError>>,
    route: Option<ev_live::DirectoryRoute>,
    feed: SurfaceView<FeedList, FeedPrepare>,
    /// When the attempt under way began.
    since: ev_protocol::Time,
    ticked: Option<ev_host::Time>,
    actions: note::SetupActions,
    rows: usize,
    revision: u32,
}

/// The most the first frame of a started session's page gives its rows.
const FIRST_ROWS: std::time::Duration = std::time::Duration::from_millis(8);

impl PendingStart {
    pub(crate) fn confirming_discard(&self) -> bool {
        self.confirm_discard
    }

    pub(crate) fn has_local_work(&self) -> bool {
        self.composer.has_local_work() || self.draft.aim.is_some()
    }

    fn refresh_feed(&mut self) {
        let prep = self.draft.prep.as_ref().expect("create request");
        let StartRequest::Volume(create) = &prep.create else {
            unreachable!()
        };
        self.revision = self.revision.wrapping_add(64);
        let rows = ev_live::row::setup::requested(
            &self.draft.first_message(),
            &create.inputs,
            (self.step.as_deref(), prep.failed.as_deref()),
            self.since,
            self.revision,
        );
        let len = rows.len();
        let mut tree = ev_live::Tree::new();
        for row in rows {
            tree.push(row);
        }
        self.feed.surface_mut().set_rows(
            FeedList::new(tree, Arc::new(Folds::default())),
            &[Change {
                old: 0..self.rows,
                new: 0..len,
            }],
        );
        self.rows = len;
    }

    pub(crate) fn paint(&mut self, cx: &mut PaintCx) {
        paint_opening(&mut self.feed, cx);
        if self.actions.track(self.feed.surface()) {
            cx.request_frame();
        }
    }
}

/// Paints the page a session starts on. It opens with its two rows drawn:
/// opening it took the time that a frame leaves for them.
pub(crate) fn paint_opening(feed: &mut SurfaceView<FeedList, FeedPrepare>, cx: &mut PaintCx) {
    if feed.layout().is_none()
        && let Some(rect) = feed.visible_rect(cx)
    {
        feed.surface_mut().layout_in(cx, rect, FIRST_ROWS);
    }
    feed.paint(cx);
}

/// The page that replaces the conversation.
// independent switches of the page, not a state machine
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct Start {
    pub kind: Kind,
    /// The Home box, and the first-message box while a session starts.
    pub message: TextFieldState,
    /// Optional organizational labels, not prompt references or launch inputs.
    labels: TextFieldState,
    /// The sources typed into the box with @, as pills in its text.
    pub(crate) refs: crate::chrome::refs::Refs,
    pull: Option<(ev_live::github_pulls::Scope, String)>,
    reselect_pull: Option<String>,
    pub path: TextFieldState,
    /// The machine chosen on the directory page, by name.
    pub machine: Option<String>,
    pub error: Option<String>,
    /// The path the error was about: another one clears it.
    pub errant: String,
    pub focus: bool,
    pub prep: Option<Prep>,
    /// The box as Start sent it, and the message that made. What was typed
    /// since is another draft.
    sent: Option<(String, String)>,
    /// The box's field in the frame on screen, and what was typed after the
    /// Enter that this frame acts on.
    field: Option<ev_ui::Id>,
    after: String,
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
    pub aim: Option<Aim>,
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
    /// The kind it replaces, opened from the line.
    pub replacing: Option<MentionKind>,
    /// What the rows were made from.
    made: PickerKey,
}

impl Picker {
    fn directory_query(&self) -> Option<Query<'_>> {
        self.directory.as_ref()?;
        Query::new(mention::directory_path(&self.typed)?)
    }

    fn directory_view<'a>(
        &'a self,
        browser: &'a Browser,
        machine: Option<&str>,
    ) -> Option<directory_picker::View<'a>> {
        Some(browser.view(machine?, self.directory_query()?, self.directory.as_ref()?))
    }
}

/// What Home holds that was not sent, while its page is away.
#[derive(Default)]
pub(crate) struct HomeDraft {
    text: String,
    refs: crate::chrome::refs::Refs,
    labels: String,
    mentions: Vec<Mention>,
    pinned: Option<String>,
    pull: Option<(ev_live::github_pulls::Scope, String)>,
    reselect_pull: Option<String>,
    aim: Option<Aim>,
}

impl HomeDraft {
    fn is_empty(&self) -> bool {
        draft_is_blank(
            &self.text,
            &self.labels,
            &self.refs,
            &self.mentions,
            self.aim,
        )
    }

    /// Adds words typed elsewhere for a first message, after its own.
    fn append(&mut self, words: &str) {
        if words.trim().is_empty() {
            return;
        }
        if !self.text.trim().is_empty() {
            self.text.push('\n');
        }
        self.text.push_str(words);
    }
}

/// A default machine is not a draft; labels, sources and a selected
/// directory or repository are, even before any words are typed.
fn draft_is_blank(
    text: &str,
    labels: &str,
    refs: &crate::chrome::refs::Refs,
    mentions: &[Mention],
    aim: Option<Aim>,
) -> bool {
    text.trim().is_empty()
        && labels.trim().is_empty()
        && refs.pills.is_empty()
        && !refs.has_attachments()
        && aim.is_none()
        && mentions.iter().all(|m| m.kind() == MentionKind::Machine)
}

/// What the picker's rows are made from: the box's revision, the
/// mentions, and the generation of the machines.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct PickerKey {
    text: u64,
    caret: usize,
    target: u64,
    folders: u64,
    rev: u64,
    machines: u64,
    /// The pills, whose sources the recents leave out, and the recents.
    sources: u64,
    recents: u64,
}

/// What the line above the box is made from.
#[derive(Clone, Debug, PartialEq, Eq)]
struct LineKey {
    rev: u64,
    machines: u64,
    /// The pull request's pill is in the box.
    pull: bool,
    machine: Option<String>,
}

impl Start {
    /// What Start sends as the session's first message.
    fn first_message(&self) -> String {
        let draft = self.message.text();
        if self.refs.literal_prompt() {
            draft.to_owned()
        } else if self.refs.only_pills(&self.message) {
            String::new()
        } else if draft.trim_start().starts_with('!') {
            // Preserve indentation; only a literal first character triggers shell mode.
            draft.to_owned()
        } else {
            draft.trim().to_owned()
        }
    }

    /// The first words of the message, for the tab.
    fn title(&self) -> Option<&str> {
        let line = self.message.text().trim().lines().next()?;
        (!self.refs.only_pills(&self.message)).then_some(line)
    }

    fn has_local_work(&self, images: bool) -> bool {
        images
            || (!self.message.text().trim().is_empty() && !self.refs.only_pills(&self.message))
            || self.aim.is_some()
    }

    /// Holds nothing a reader would miss: Home, not the directory page,
    /// with no words, labels, mode, sources, directory or repository, or
    /// request on its way. The machine comes from the
    /// sidebar's filters, and comes back with the next Home.
    pub(crate) fn blank(&self) -> bool {
        self.kind == Kind::Home
            && self.prep.is_none()
            && draft_is_blank(
                self.message.text(),
                self.labels.text(),
                &self.refs,
                &self.mentions,
                self.aim,
            )
    }

    /// The pull request the page was opened for, while its pill is in the
    /// box.
    fn pull(&self) -> Option<&(ev_live::github_pulls::Scope, String)> {
        let pull = self.pull.as_ref()?;
        let mut pills = self.refs.pills.iter();
        pills.any(|pill| pill.source.url == pull.1).then_some(pull)
    }

    fn into_draft(self) -> HomeDraft {
        HomeDraft {
            text: self.message.text().to_owned(),
            refs: self.refs,
            labels: self.labels.text().to_owned(),
            mentions: self.mentions,
            pinned: self.pinned,
            pull: self.pull,
            reselect_pull: self.reselect_pull,
            aim: self.aim,
        }
    }

    fn restore(&mut self, draft: HomeDraft) {
        self.message.set_text(&draft.text);
        // the pills come back with their words; a text that changed since
        // keeps only the pills it still holds
        self.refs = draft.refs;
        self.refs.rejoin(&self.message);
        self.labels.set_text(&draft.labels);
        self.mentions = draft.mentions;
        self.pinned = draft.pinned;
        self.pull = draft.pull;
        self.reselect_pull = draft.reselect_pull;
        self.aim = draft.aim;
    }

    /// Where the words that are not sent yet begin: after the message of a
    /// session on its way.
    pub(crate) fn next_message_at(&self) -> usize {
        self.sent
            .as_ref()
            .filter(|(sent, _)| self.message.text().starts_with(sent.as_str()))
            .map_or(0, |(sent, _)| sent.len())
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
            labels: TextFieldState::new(),
            refs: crate::chrome::refs::Refs::default(),
            pull: None,
            reselect_pull: None,
            path: TextFieldState::new(),
            machine: None,
            error: None,
            errant: String::new(),
            focus: true,
            prep: None,
            sent: None,
            field: None,
            after: String::new(),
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
        self.reviewing_setup()
            || self.busy()
            || (self.kind == Kind::Directory && self.prep.is_some())
    }

    fn reviewing_setup(&self) -> bool {
        self.prep
            .as_ref()
            .is_some_and(|p| !matches!(p.review, SetupReview::None))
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
    if recent.kind == crate::record::workbench::RecentKind::Repository {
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

/// The labels typed on Home, or none when its field is empty.
fn draft_labels(
    text: &str,
    choices: &[ev_protocol::session_labels::Label],
) -> Result<Option<Vec<ev_protocol::session_labels::Label>>, &'static str> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    edit_labels(text, &[], choices).map(Some)
}

/// A label edit freezes its observed guards and original labels until submitted.
#[derive(Clone)]
pub(crate) struct LabelEditDraft {
    request_id: String,
    incarnation: String,
    revision: u64,
    original: Vec<ev_protocol::session_labels::Label>,
    /// The labels of other sessions, to reuse by name.
    choices: std::sync::Arc<[ev_protocol::session_labels::Label]>,
}

impl LabelEditDraft {
    /// `original` is the session's labels as the reader sees them.
    pub(crate) fn new(
        request_id: String,
        snap: &ev_live::SessionSnap,
        original: Vec<ev_protocol::session_labels::Label>,
        choices: std::sync::Arc<[ev_protocol::session_labels::Label]>,
    ) -> Option<Self> {
        // facts still on their way would guard the edit with old ones.
        (snap.status == ev_live::Status::Live).then(|| {
            // an empty incarnation is what a journal from before them has.
            let incarnation = snap.transcript_owner().map_or("", |(id, _)| id);
            Self {
                original,
                choices,
                ..Self::from_observation(request_id, incarnation.to_owned(), &snap.facts)
            }
        })
    }

    fn from_observation(
        request_id: String,
        incarnation: String,
        facts: &ev_live::SessionFacts,
    ) -> Self {
        Self {
            request_id,
            incarnation,
            revision: facts.session_labels_revision,
            original: facts.session_labels.to_vec(),
            choices: std::sync::Arc::default(),
        }
    }

    pub(crate) fn request(
        &self,
        text: &str,
    ) -> Result<ev_protocol::session_labels::SetLabels, &'static str> {
        Ok(ev_protocol::session_labels::SetLabels {
            request_id: self.request_id.clone(),
            expected_incarnation: self.incarnation.clone(),
            expected_revision: self.revision,
            labels: edit_labels(text, &self.original, &self.choices)?,
        })
    }
}

/// The labels `text` names. A name keeps the label the session already has
/// (`existing`), else takes the one label of another session (`choices`)
/// that has it, else gets an id made from the name.
pub(crate) fn edit_labels(
    text: &str,
    existing: &[ev_protocol::session_labels::Label],
    choices: &[ev_protocol::session_labels::Label],
) -> Result<Vec<ev_protocol::session_labels::Label>, &'static str> {
    use ev_protocol::session_labels::{Label, canonicalize};
    use sha2::{Digest as _, Sha256};

    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    // Exact trimmed names have stable IDs across drafts and clients using
    // this convention. The project namespace remains distinct.
    let mut labels = Vec::new();
    for name in text.split(',').map(str::trim) {
        if labels.len() == 32 {
            return Err("A session may have at most 32 labels.");
        }
        if name.is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
            return Err("Use nonblank label names of at most 256 bytes, separated by commas.");
        }
        let mut matching = existing.iter().filter(|label| label.name == name);
        if let Some(label) = matching.next() {
            if matching.next().is_some() {
                return Err("Multiple labels share this name; a name-only edit is ambiguous.");
            }
            labels.push(label.clone());
            continue;
        }
        let mut known = choices.iter().filter(|label| label.name == name);
        if let (Some(label), None) = (known.next(), known.next()) {
            labels.push(label.clone());
            continue;
        }
        let mut hash = Sha256::new();
        hash.update(b"ev session label name\0");
        hash.update(name.as_bytes());
        let id = format!("{:x}", hash.finalize())[..32].to_owned();
        labels.push(Label {
            id,
            name: name.into(),
        });
    }
    canonicalize(&mut labels)?;
    Ok(labels)
}

#[test]
fn label_edit_draft_freezes_snapshot_guards() {
    let label = ev_protocol::session_labels::Label {
        id: "a".repeat(32),
        name: "release".into(),
    };
    let mut facts = ev_live::SessionFacts {
        session_labels_revision: 7,
        session_labels: vec![label.clone()].into(),
        ..Default::default()
    };
    let draft =
        LabelEditDraft::from_observation("request-1".into(), "incarnation-1".into(), &facts);
    facts.session_labels_revision = 8;
    facts.session_labels = Vec::new().into();
    assert!(draft.request("release,").is_err());
    let request = draft.request("release").unwrap();
    assert_eq!(facts.session_labels_revision, 8);
    assert_eq!(request.expected_revision, 7);
    assert_eq!(request.expected_incarnation, "incarnation-1");
    assert_eq!(request.labels, vec![label]);
    assert_eq!(request.request_id, "request-1");
    assert_eq!(request, request.clone());
}

#[test]
fn label_draft_reuses_a_choice_only_when_one_has_the_name() {
    let label = |id: char| ev_protocol::session_labels::Label {
        id: id.to_string().repeat(32),
        name: "release".into(),
    };
    let one = edit_labels("release", &[], &[label('a')]).unwrap();
    assert_eq!(one, [label('a')]);
    let two = edit_labels("release", &[], &[label('a'), label('b')]).unwrap();
    assert!(two != [label('a')] && two != [label('b')]);
    let own = edit_labels("release", &[label('b')], &[label('a')]).unwrap();
    assert_eq!(own, [label('b')]);
}

#[test]
fn label_draft_preserves_existing_ids() {
    let existing = ev_protocol::session_labels::Label {
        id: "a".repeat(32),
        name: "release".into(),
    };
    let labels = edit_labels("release, backend", std::slice::from_ref(&existing), &[]).unwrap();
    assert!(labels.contains(&existing));
    assert_eq!(labels.len(), 2);
    let cleared = edit_labels("", std::slice::from_ref(&existing), &[]).unwrap();
    assert_eq!(cleared, []);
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
            Mention::Machine(_) => {}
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
    /// Whether a page covers the conversation: the archives, a machine
    /// page, or the gallery.
    pub(crate) fn covered(&self) -> bool {
        self.archives.is_some() || self.machine_page.is_some() || self.gallery.is_some()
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
        if !self.drop_start() {
            return;
        }
        self.open_home();
        if let Some(start) = &mut self.start {
            if start.refs.literal_prompt() {
                self.notify(
                    "Send or clear the recovered draft before starting a pull request.".into(),
                );
                return;
            }
            if start.reselect_pull.as_ref().is_some_and(|old| {
                old != &url && start.refs.pills.iter().any(|p| &p.source.url == old)
            }) {
                self.notify("Confirm or remove the restored pull request first.".into());
                return;
            }
            start.mentions.clear();
            start.rev += 1;
            start.pinned = None;
            // the pull request is a pill at the box's start, as if typed
            if !start.refs.pills.iter().any(|p| p.source.url == url) {
                start.message.select(0, 0);
                start.message.insert(&format!("@{url} "));
                if let Some(region) = start.refs.follow_edits(&start.message) {
                    start.refs.lift(&mut start.message, region);
                }
            }
            if start.reselect_pull.as_ref() == Some(&url) {
                start.reselect_pull = None;
            }
            start.pull = Some((scope, url));
        }
    }

    /// Shows the directory page (Cmd-Shift-N).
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
        use crate::chrome::refs::Reading;
        let start = self.start.as_mut()?;
        let (token, reading) = start.refs.reading(&start.message)?;
        Some(match reading {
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

    /// What Home's line above the box says: machine, place.
    pub fn start_line(&self) -> Option<[&str; 2]> {
        let line = &self.start.as_ref()?.line;
        Some([&line.machine, &line.place])
    }

    /// Why Home did not take a mention, while it says so.
    pub fn start_notice(&self) -> Option<&'static str> {
        self.start.as_ref()?.notice
    }

    /// Shows Home with `taken` as its chips and `text` in the box, the
    /// caret at its end: a screenshot's pose.
    pub fn stage_home(&mut self, taken: Vec<Mention>, text: &str) {
        self.start = None;
        self.home_kept = HomeDraft::default();
        self.open_home();
        if let Some(start) = &mut self.start {
            start.mentions = taken;
            start.message.set_text(text);
            // references in the text become pills, as typing them would
            start.refs.reset(&start.message);
            start.refs.lift(&mut start.message, 0..text.len());
            start.changed_mentions();
            start.focus = true;
        }
        self.again = true;
    }

    /// What the Home page's box holds, when Home shows.
    pub fn start_message(&self) -> Option<&str> {
        Some(self.selected_start()?.message.text())
    }

    /// The mode `/plan` or `/goal` turned the Home page's box into.
    pub fn start_aim(&self) -> Option<Aim> {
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
                route: None,
                review: SetupReview::None,
                failed: failed.map(str::to_owned),
                uncertain: false,
            });
            // as a refusal leaves it: nothing changed since
            start.retry = failed.is_some();
        }
        self.again = true;
    }

    #[cfg(any(test, feature = "probe"))]
    pub fn pending_setup_shown(&self, label: &str) -> bool {
        let Some(crate::panes::Resource::Page(serial)) = self.command_resource() else {
            return false;
        };
        let Some(pending) = self.pending_starts.get(&serial) else {
            return false;
        };
        let surface = pending.feed.surface();
        surface
            .shown_rows()
            .filter(|shown| shown.chunk.is_some())
            .any(|shown| {
                surface
                    .row_at(shown.index)
                    .is_some_and(|row| match row.body() {
                        ev_live::RowBody::Setup(setup) => {
                            let says = setup.sources.as_ref().map_or("", |s| &*s.text);
                            label == says
                                || label
                                    == if setup.error.is_some() {
                                        "Workspace failed"
                                    } else {
                                        "Preparing workspace"
                                    }
                        }
                        ev_live::RowBody::Text(block) => &*block.text == label,
                        _ => false,
                    })
            })
    }

    /// The composer of the pending start on screen.
    #[cfg(any(test, feature = "probe"))]
    pub fn pending_composer(&self) -> Option<&Composer> {
        let Some(crate::panes::Resource::Page(serial)) = self.command_resource() else {
            return None;
        };
        self.pending_starts.get(&serial).map(|p| &p.composer)
    }

    fn selected_start(&self) -> Option<&Start> {
        if let Some(crate::panes::Resource::Page(serial)) = self.command_resource()
            && let Some(pending) = self.pending_starts.get(&serial)
        {
            return Some(&pending.draft);
        }
        self.start.as_ref()
    }

    /// Why the server did not start the session the page waits for, when
    /// it refused.
    pub fn start_failure(&self) -> Option<&str> {
        self.selected_start()?.prep.as_ref()?.failed.as_deref()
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
        // the page one is on keeps its words: a second press changes nothing
        if self.start.as_ref().is_none_or(|s| s.kind != kind) {
            if !self.drop_start() {
                return;
            }
            let mut page = Start::new(kind);
            // what was typed and not sent when a page was put away
            match kind {
                Kind::Home => page.restore(std::mem::take(&mut self.home_kept)),
                Kind::Directory => page.path.set_text(&self.path_kept),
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
        if self.start.is_some() && self.drop_start() {
            self.leave_page();
        }
    }

    /// Reveal the original Home before an action could orphan its request.
    pub(crate) fn review_home_setup(&mut self) -> bool {
        let Some(start) = &mut self.start else {
            return false;
        };
        let Some(prep) = start
            .prep
            .as_mut()
            .filter(|p| start.kind == Kind::Home && (p.failed.is_none() || p.uncertain))
        else {
            return false;
        };
        if matches!(prep.review, SetupReview::None) {
            prep.review = SetupReview::Waiting;
            self.home_semantics.retire();
        }
        self.open_home();
        true
    }

    /// Put away the page and keep its draft, unless it still owns a create.
    fn drop_start(&mut self) -> bool {
        if self.review_home_setup() {
            return false;
        }
        if let Some(serial) = self.pages.close(crate::pages::Page::Home) {
            self.panes.remove(crate::panes::Resource::Page(serial));
            self.derive_selection();
            self.tabs_changed();
        }
        if let Some(start) = self.start.take() {
            self.keep_start_text(start);
        }
        true
    }

    /// Puts a blank Home away as another tab is shown, and the directory
    /// page, whose path comes back. One with words, images or a session on
    /// its way stays in its tab.
    pub(crate) fn drop_blank_start(&mut self) {
        let directory = self
            .start
            .as_ref()
            .is_some_and(|start| start.kind == Kind::Directory && start.prep.is_none());
        if directory || self.home_is_blank() {
            self.drop_start();
        }
    }

    pub(crate) fn home_is_blank(&self) -> bool {
        // images wait beside the page, not in it
        self.start.as_ref().is_some_and(Start::blank) && self.home_images.is_empty()
    }

    pub(crate) fn keep_start_text(&mut self, mut start: Start) {
        // even after its last source is removed, the current edit stays literal.
        // only a genuinely empty form has no recovered draft to come back to.
        if start.refs.literal_prompt()
            && start.message.text().is_empty()
            && start.blank()
            && self.home_images.is_empty()
        {
            start.refs.leave_recovery();
        }
        match start.kind {
            Kind::Home => self.home_kept = start.into_draft(),
            Kind::Directory if start.prep.is_some() => {
                self.home_kept.append(start.message.text());
            }
            Kind::Directory => start.path.text().clone_into(&mut self.path_kept),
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

    /// Where a session from Home runs: what its mentions name, else the
    /// machine a directory was named on, else the sidebar's filters.
    pub(crate) fn context(&self, start: &Start) -> Context {
        let mut context = Context::default();
        for mention in &start.mentions {
            match mention {
                Mention::Machine(name) => context.machine = Some(name.clone()),
                Mention::Directory(path) => context.directory = Some(path.clone()),
                Mention::Repository(_) => {}
            }
        }
        if let Some((scope, _)) = start.pull() {
            context.machine = Some(scope.machine.to_string());
        } else if context.machine.is_none() {
            context.machine = start.pinned.clone().or_else(|| self.default_machine());
        }
        context
    }

    fn refuse_unavailable_home(&mut self) -> bool {
        let Some(start) = &self.start else {
            return false;
        };
        if self
            .restored
            .home_draft
            .as_ref()
            .is_some_and(Result::is_err)
        {
            self.notify("Recover or discard the unavailable Home draft first.".into());
            return true;
        }
        if start
            .reselect_pull
            .as_ref()
            .is_some_and(|url| start.refs.pills.iter().any(|p| &p.source.url == url))
        {
            self.notify("Reopen this pull request in Changes to confirm its current route.".into());
            return true;
        }
        if self.home_images.has_lost_selection() {
            self.notify(
                "Remove unavailable Home images and attach them again before starting.".into(),
            );
            return true;
        }
        false
    }

    /// Asks for a session from Home where its context says, with its
    /// settings; the box's words go out when it opens. After a failure,
    /// asking for the same session again keeps its id: a lost answer
    /// cannot start a second one.
    fn begin_home(&mut self) {
        if self.refuse_unavailable_home() {
            return;
        }
        let Some(start) = &self.start else { return };
        if start.aim == Some(Aim::Goal) && !self.home_images.is_empty() {
            self.home_image_notice = Some(crate::chrome::composer::GOAL_ATTACHMENTS.into());
            self.again = true;
            return;
        }
        let inputs = match home_inputs(start) {
            Ok(inputs) => inputs,
            Err(error) => {
                self.notify(error);
                return;
            }
        };
        if start
            .pull()
            .is_some_and(|(scope, _)| !scope.route.is_current())
        {
            self.notify("The pull request target changed. Open it again in Changes.".into());
            return;
        }
        let context = self.context(start);
        let choices = &self.sidebar.snapshot().label_choices;
        let labels = match draft_labels(start.labels.text(), choices) {
            Ok(labels) => labels,
            Err(error) => {
                self.notify(error.into());
                return;
            }
        };
        let Some(machine) = context.machine else {
            self.notify(NO_SERVER.to_owned());
            return;
        };
        if !self.side_machines.iter().any(|(name, _)| name == &machine) {
            self.notify(format!(
                "Machine {machine} is unavailable. Choose a machine on Home."
            ));
            return;
        }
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
            labels,
            provider: staged.provider.clone(),
            model: staged.model.clone(),
            effort: staged.effort.clone(),
            permissions: start.permission.clone(),
            ..Create::default()
        };
        let (mut create, status) = if inputs.is_empty() {
            (StartRequest::Plain(create), status)
        } else {
            let request = VolumeSessionCreate {
                id: create.id,
                labels: create.labels,
                inputs,
                settings: ev_protocol::Settings {
                    provider: create.provider,
                    model: create.model,
                    effort: create.effort,
                    permissions: create.permissions,
                },
            };
            (
                StartRequest::Volume(request),
                // its page says what the server does
                String::new(),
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
        let machines = self.dir_taken;
        let pull = start.pull().is_some();
        let same = start.made.as_ref().is_some_and(|k| {
            k.rev == start.rev
                && k.machines == machines
                && k.pull == pull
                && k.machine == self.filters.machine
        });
        if same {
            return;
        }
        let context = self.context(start);
        if start.target != context.machine {
            start.target.clone_from(&context.machine);
            start.target_rev += 1;
        }
        let repository = start.mentions.iter().find_map(|mention| match mention {
            Mention::Repository(spec) => Some(spec.as_str()),
            _ => None,
        });
        start.line = Line {
            machine: context
                .machine
                .as_ref()
                .map_or_else(|| NO_SERVER.to_owned(), |m| format!("Runs on {m}")),
            repository: repository.is_some(),
            place: repository
                .map(str::to_owned)
                .or(context.directory)
                .unwrap_or_else(|| "+ directory".to_owned()),
            machines: self.side_machines.len() > 1,
            remove: [
                MentionKind::Machine,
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
            pull,
            machine: self.filters.machine.clone(),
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
            .flatten()
            .filter(|(range, _)| {
                !start.refs.literal_prompt()
                    || start.replacing.is_some_and(|(at, _)| at == range.start)
            });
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
            taken: &start.mentions,
            replacing,
            recents: &[],
        };
        let at_token_end = start.message.text()[range.end..]
            .chars()
            .next()
            .is_none_or(char::is_whitespace);
        let directory = mention::directory_path(typed)
            .and_then(Query::new)
            .filter(|_| at_token_end);
        if let (Some(query), Some(machine)) = (directory, start.target.as_deref())
            && catalog.refusal(MentionKind::Directory).is_none()
        {
            if let Some(request) = start.browser.request(machine, query) {
                self.ask_home_directories(request);
            }
            // the folder rows come from the text and the listings alone: a
            // session elsewhere must not move the highlight
            let key = PickerKey {
                machines: 0,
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
        .and_then(|(_, typed)| Query::new(mention::directory_path(typed)?));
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
                    start.refs.lift(&mut start.message, region);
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
        // the footer's menus are inside the box the picker belongs to, so
        // opening one is no press outside: two menus never show at once
        let covered = start.open.is_some() && start.picker.is_some();
        if out.keys.dismiss || out.dismissed || covered {
            Self::dismiss_mention(start);
            changed = true;
        }
        if out.retry
            && let Some(picker) = &start.picker
            && let Some(query) = picker.directory_query()
            && let Some(machine) = &start.target
        {
            start.browser.retry(machine, query.parent);
            start.focus = true;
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
        if start.kind != Kind::Directory {
            return;
        }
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
        let kind = self.start.as_ref().map_or(Kind::Home, |s| s.kind);
        let prep = Prep {
            review: SetupReview::None,
            route: if kind == Kind::Home && matches!(create, StartRequest::Plain(_)) {
                self.wiring.hub().start_route(&machine)
            } else {
                None
            },
            id,
            machine,
            status,
            create,
            failed: None,
            uncertain: false,
        };
        // sent: the path is not kept for the next page
        if kind == Kind::Directory {
            self.path_kept.clear();
        }
        // the reader's elements of the draft as it was act on nothing now:
        // a press taken during the launch reaches the window only later,
        // perhaps after a failure unlocked the draft again
        if kind == Kind::Home {
            self.home_semantics.retire();
        }
        let start = self.start.get_or_insert_with(|| Start::new(kind));
        // sent: words typed from here on are the next message
        start.sent = Some((start.message.text().to_owned(), start.first_message()));
        start.prep = Some(prep);
        start.retry = false;
        start.picker = None;
        start.open = None;
        start.focus = true;
        if matches!(
            start.prep.as_ref().map(|p| &p.create),
            Some(StartRequest::Volume(_))
        ) {
            self.open_pending_start();
        } else {
            self.send_prep();
        }
        self.leave_page();
    }

    fn open_pending_start(&mut self) {
        use crate::{pages::Page, panes::Resource};
        let draft = self.start.take().expect("volume start has a draft");
        // Pending owns this Home now. A different Home can be opened while
        // the request runs, so the later reply must not clear that draft.
        if draft.kind == Kind::Home
            && let Some(persist) = &self.persist
        {
            persist.home_draft(None);
        }
        let prep = draft.prep.as_ref().expect("create request");
        let route = self.wiring.hub().start_route(&prep.machine);
        // A rendering key only. The pending view never follows it or fetches pictures.
        let prepare = Arc::new(FeedPrepare {
            document: false,
            styles: self.styles,
            shapes: Arc::clone(&self.cx.shapes),
            pictures: Arc::clone(&self.pictures),
            session: SessionKey {
                machine: prep.machine.as_str().into(),
                id: prep.id.as_str().into(),
            },
            edge: None,
            rasters: None,
        });
        let mut feed = SurfaceView::new(Id::new("feed"), Surface::new(prepare, &self.cx.pool));
        feed.set_describe(|row: &crate::feed::FeedRow| match row.body() {
            ev_live::RowBody::Setup(setup) => {
                let says = setup.sources.as_ref().map_or("", |s| &*s.text);
                match &setup.error {
                    Some(error) => format!("{says}: {error}"),
                    None => says.to_owned(),
                }
            }
            ev_live::RowBody::Text(block) => block.text.to_string(),
            _ => String::new(),
        });
        let images = std::mem::replace(
            &mut self.home_images,
            crate::chrome::attach::Attachments::local(),
        );
        let mut composer = Composer::default();
        composer.start_with(&draft.first_message(), images, true);
        composer.focus();
        let (serial, _) = self.pages.open(Page::Pending);
        self.pages.title_pending(serial, draft.title());
        let resource = Resource::Page(serial);
        if let Some(home) = self.pages.close(Page::Home) {
            self.panes.replace(Resource::Page(home), resource);
        } else {
            self.panes.open(self.panes.command(), resource);
        }
        self.pending_starts.insert(
            serial,
            PendingStart {
                draft,
                composer,
                box_was: String::new(),
                owner: std::mem::replace(&mut self.home_owner, crate::attach_ops::home_owner()),
                step: None,
                confirm_discard: false,
                deferred_answer: None,
                route,
                feed,
                since: chrono::Local::now().fixed_offset(),
                ticked: None,
                actions: note::SetupActions::default(),
                rows: 0,
                revision: 0,
            },
        );
        self.home_image_notice = None;
        self.home_thumbs.clear();
        self.derive_selection();
        self.tabs_changed();
        self.send_pending_start(serial);
    }

    pub(crate) fn close_pending_start(&mut self, serial: u64) {
        if let Some(pending) = self.pending_starts.get_mut(&serial)
            && (pending.confirm_discard || pending.has_local_work())
        {
            pending.confirm_discard = true;
            self.panes.select(crate::panes::Resource::Page(serial));
            self.derive_selection();
            self.tabs_changed();
            return;
        }
        self.discard_pending_start(serial);
    }

    fn discard_pending_start(&mut self, serial: u64) {
        if let Some(mut pending) = self.pending_starts.remove(&serial) {
            self.drop_pending_chips(&mut pending.composer.attach);
        }
        self.pages.close_pending(serial);
        self.panes.remove(crate::panes::Resource::Page(serial));
        self.derive_selection();
        self.tabs_changed();
        self.leave_page();
    }

    fn send_pending_start(&mut self, serial: u64) {
        let pending = self.pending_starts.get_mut(&serial).expect("pending start");
        let prep = pending.draft.prep.as_mut().expect("create request");
        let StartRequest::Volume(create) = &prep.create else {
            unreachable!()
        };
        prep.failed = None;
        let (id, machine, create) = (prep.id.clone(), prep.machine.clone(), create.clone());
        pending.step = None;
        pending.since = chrono::Local::now().fixed_offset();
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let (updates, wake) = (Arc::clone(&inbox), waker.clone());
        let progress = move |step: &str| {
            let step = step[..step.floor_char_boundary(1024)].to_owned();
            updates.push(Mail::StartProgress(serial, step), &wake);
        };
        let done = move |answer| inbox.push(Mail::Created(id, answer), &waker);
        let hub = self.wiring.hub();
        if let Some((scope, _)) = pending.draft.pull() {
            hub.create_routed_volume_session(scope, create, progress, done);
        } else {
            hub.create_volume_session(&machine, pending.route.clone(), create, progress, done);
        }
        pending.refresh_feed();
        self.again = true;
    }

    pub(crate) fn start_progress(&mut self, serial: u64, step: String) {
        if let Some(pending) = self.pending_starts.get_mut(&serial) {
            pending.step = Some(step);
            pending.refresh_feed();
            self.again = true;
        }
    }

    fn handoff_error(
        &self,
        key: &SessionKey,
        has_draft: bool,
        route: Option<&ev_live::DirectoryRoute>,
    ) -> Option<&'static str> {
        if self
            .restored
            .start_route(key)
            .is_some_and(|old| Some(old) != route)
        {
            return Some(
                "This session key belongs to another machine connection. The draft was not sent.",
            );
        }
        let existing = self
            .tabs
            .find(key)
            .and_then(|at| self.tabs.get(at))
            .map_or_else(
                || self.restored.has_saved_work(key),
                |tab| tab.data.composer.draft_unavailable || tab.data.composer.has_local_work(),
            );
        (has_draft && existing).then_some("The session already has a draft. Finish or clear that draft before retrying this handoff.")
    }

    pub(crate) fn pending_created(
        &mut self,
        serial: u64,
        answer: Result<ev_live::CreatedSession, RequestError>,
    ) {
        let Some(pending) = self.pending_starts.get_mut(&serial) else {
            return;
        };
        if pending.confirm_discard {
            pending.deferred_answer = Some(answer);
            return;
        }
        let route = pending
            .draft
            .pull()
            .map(|(scope, _)| &scope.route)
            .or(pending.route.as_ref())
            .cloned();
        let answer = answer.and_then(|key| {
            if route.as_ref().is_some_and(|route| !route.is_current()) {
                Err(RequestError::Uncertain(
                    "The original machine connection is no longer available.".into(),
                ))
            } else {
                Ok(key)
            }
        });
        match answer {
            Ok(created) => {
                let key = created.key;
                let incarnation =
                    confirmed_incarnation(created.incarnation, pending.draft.prep.as_ref());
                let has_draft = pending.has_local_work();
                if let Some(error) = self.handoff_error(&key, has_draft, route.as_ref()) {
                    let prep = self
                        .pending_starts
                        .get_mut(&serial)
                        .unwrap()
                        .draft
                        .prep
                        .as_mut()
                        .unwrap();
                    prep.uncertain = true;
                    prep.failed = Some(error.into());
                    self.pending_starts.get_mut(&serial).unwrap().refresh_feed();
                    self.again = true;
                    return;
                }
                let mut pending = self.pending_starts.remove(&serial).expect("pending start");
                self.pages.close_pending(serial);
                if let Some(route) = route {
                    self.restored.pin_start_route(&key, route);
                }
                self.open_started(&key, Some(crate::panes::Resource::Page(serial)));
                self.remember_sources(&pending.draft);
                if has_draft {
                    pending
                        .composer
                        .session_made(incarnation, pending.draft.aim);
                    self.move_composer(&key, pending.composer);
                }
                if let Some(at) = self.tabs.find(&key)
                    && let Some(tab) = self.tabs.get_mut(at)
                {
                    tab.data.stand_in(pending.feed, pending.draft.title());
                    self.workbench.hand_over(
                        crate::panes::Resource::Page(serial),
                        crate::panes::Resource::Session(tab.serial),
                    );
                    // before the session's first rows, which take the place
                    // of the ones on screen
                    if let Some(opening) = tab.data.composer.take_announced() {
                        self.wiring.hub().show_opening(&key, opening.0.as_deref());
                    }
                }
            }
            Err(error) => {
                let prep = self
                    .pending_starts
                    .get_mut(&serial)
                    .unwrap()
                    .draft
                    .prep
                    .as_mut()
                    .unwrap();
                prep.uncertain |= error.is_uncertain();
                prep.failed = Some(if prep.uncertain {
                    format!(
                        "Setup may still be running or may need to resume. Retry uses the same session ID. {error}"
                    )
                } else {
                    error.to_string()
                });
                self.pending_starts.get_mut(&serial).unwrap().refresh_feed();
            }
        }
        self.again = true;
    }

    fn confirm_pending_discard(&mut self, ui: &mut Ui, serial: u64) {
        let mut discard = false;
        let mut keep = false;
        ui.container(
            Id::new("discard-pending"),
            &conversation_frame(crate::theme::size::INSET),
            |ui| {
                ui.container(Id::new("column"), &conversation_column().gap(6.0), |ui| {
                    ui.label(
                        Id::new("question"),
                        "Discard the unsent draft? This does not cancel workspace setup.",
                        &self.styles.small,
                        false,
                    );
                    discard =
                        start::button(ui, &self.styles, Id::new("discard"), "Discard draft", false);
                    keep = start::button(ui, &self.styles, Id::new("keep"), "Keep draft", true);
                });
            },
        );
        if discard {
            self.discard_pending_start(serial);
        } else if keep {
            let pending = self.pending_starts.get_mut(&serial).expect("pending start");
            pending.confirm_discard = false;
            pending.composer.focus();
            if let Some(answer) = pending.deferred_answer.take() {
                self.pending_created(serial, answer);
            }
            self.again = true;
        }
    }

    pub(crate) fn declare_pending_start(&mut self, ui: &mut Ui, serial: u64) {
        let Some(pending) = self.pending_starts.get_mut(&serial) else {
            return;
        };
        if pending
            .draft
            .prep
            .as_ref()
            .is_some_and(|p| p.failed.is_none())
        {
            let now = ui.frame_time().now;
            if pending
                .ticked
                .is_none_or(|last| now >= last + crate::feed::view::TICK)
            {
                pending.ticked = Some(now);
                pending.refresh_feed();
            }
            ui.request_frame_at(now + crate::feed::view::TICK);
        }
        pending.feed.declare(ui);
        if pending.confirm_discard {
            self.confirm_pending_discard(ui, serial);
            return;
        }
        let StartRequest::Volume(create) = &pending.draft.prep.as_ref().expect("request").create
        else {
            unreachable!()
        };
        let settings = &create.settings;
        pending
            .composer
            .set_settings(&settings.provider, &settings.model, &settings.effort);
        let view = composer::View {
            pane_width: ui.input().size.w,
            inset: crate::theme::size::INSET,
            mode: composer::Mode::Compose,
            machine: None,
            question: None,
            running: false,
            shell_running: false,
            work_above: false,
            closed: false,
            pending: 0,
            waiting: &[],
            keys: &self.keys,
            plan: None,
            planning_pending: None,
            open_turn: None,
            goes_on: false,
            voice: None,
        };
        // kept in the page, so that a steady frame copies into room it has
        pending.box_was.clear();
        pending.box_was.push_str(pending.composer.field.text());
        let out = composer::show(
            ui,
            &self.styles,
            &mut pending.composer,
            &view,
            &mut self.marks,
            None,
            None,
        );
        let prep = pending.draft.prep.as_ref().expect("create request");
        // an answer that was lost leaves only the same request to send
        let act = pending
            .actions
            .declare(ui, &self.styles, Id::new("feed"), !prep.uncertain);
        self.pending_outcome(serial, &out);
        match act {
            Some(note::SetupAct::Retry) => self.send_pending_start(serial),
            Some(note::SetupAct::Edit) => self.edit_pending_sources(serial),
            None => {}
        }
    }

    /// Carries out what the reader did in the composer of a session that
    /// does not exist yet: messages wait, and commands say why they cannot.
    fn pending_outcome(&mut self, serial: u64, out: &composer::Outcome) {
        const LATER: &str = "Commands work once the session is ready; your draft is kept.";
        let pending = self.pending_starts.get_mut(&serial).expect("pending start");
        let composer = &mut pending.composer;
        let owner = pending.owner;
        let work: Vec<_> = out
            .pasted
            .iter()
            .map(|image| composer.attach.paste(image.clone()))
            .collect();
        if let Some(id) = out.chips.remove {
            composer.attach.remove(id);
        }
        if out.submitted.is_some() || out.shell.is_some() {
            composer.hold_message();
        }
        if out.aim.is_some() || out.command.is_some() || out.fork.is_some() {
            composer.set_aim(None);
            composer.set_box(&pending.box_was);
            composer.say(LATER);
        }
        self.again |= *out != composer::Outcome::default();
        for work in work {
            self.local_attachment_work(owner, work);
        }
    }

    /// The composer of a started session's page becomes its tab's.
    fn move_composer(&mut self, key: &SessionKey, composer: Composer) {
        if let Some(at) = self.tabs.find(key)
            && let Some(tab) = self.tabs.get_mut(at)
        {
            tab.data.composer = composer;
            tab.data.composer.focus();
        }
        self.again = true;
    }

    /// Asks the server to prepare a session's sources again.
    pub(crate) fn retry_sources(&mut self, tab_index: usize) {
        let Some(tab) = self.tabs.get(tab_index) else {
            return;
        };
        let host = NoticeHost::Resource(crate::panes::Resource::Session(tab.serial));
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        self.wiring.hub().retry_workspace(&tab.key, move |answer| {
            if let Err(error) = answer {
                let why = format!("Could not retry: {error}");
                inbox.push(Mail::SourcesRetry(host, why), &waker);
            }
        });
    }

    /// Opens Home with the sources and the message of a session whose
    /// sources failed. The session stays as it is: its request fixed them.
    pub(crate) fn edit_sources(&mut self, tab_index: usize) {
        if self.tab_leaves(tab_index, Desk::edit_sources) {
            return;
        }
        if self.start.is_some() {
            self.notify("Close the other New session tab before editing these sources.".into());
            return;
        }
        if self.home_draft_waits() {
            return;
        }
        let Some(tab) = self.tabs.get(tab_index) else {
            return;
        };
        let Some(failed) = &tab.data.snapshot().facts.failed_sources else {
            return;
        };
        let refs = match crate::chrome::refs::Refs::recorded(&failed.inputs) {
            Ok(draft) => draft,
            Err(why) => {
                self.notify(why);
                return;
            }
        };
        let failed = Arc::clone(failed);
        self.open_home();
        if let Some(start) = &mut self.start {
            start.message.set_text(&failed.message);
            start.refs = refs;
            start.focus = true;
        }
        self.again = true;
    }

    /// Whether a put-away draft keeps Home from the sources of a session,
    /// which would take its place; says so.
    fn home_draft_waits(&mut self) -> bool {
        let waits = !self.home_kept.is_empty()
            || !self.home_images.is_empty()
            || self
                .restored
                .home_draft
                .as_ref()
                .is_some_and(Result::is_err);
        if waits {
            self.notify("Send or clear the New session draft before editing these sources.".into());
        }
        waits
    }

    fn edit_pending_sources(&mut self, serial: u64) {
        use crate::{pages::Page, panes::Resource};
        if self.pages.serial(Page::Home).is_some() {
            self.notify("Close the other New session tab before editing these sources.".into());
            return;
        }
        if self.home_draft_waits() {
            return;
        }
        let mut pending = self.pending_starts.remove(&serial).expect("pending start");
        self.home_images = std::mem::replace(
            &mut pending.composer.attach,
            crate::chrome::attach::Attachments::local(),
        );
        let later = pending.composer.later_text(&pending.draft.first_message());
        self.reopen_home(pending.draft, &later);
        self.home_owner = pending.owner;
        self.pages.close_pending(serial);
        let (home, _) = self.pages.open(Page::Home);
        self.panes
            .replace(Resource::Page(serial), Resource::Page(home));
        self.derive_selection();
        self.tabs_changed();
        self.leave_page();
    }

    /// Home as Start left it, with what was typed since after it.
    fn reopen_home(&mut self, mut draft: Start, later: &str) {
        draft.prep = None;
        draft.sent = None;
        draft.focus = true;
        if !later.is_empty() {
            let end = draft.message.text().len();
            draft.message.select(end, end);
            draft.message.insert(&format!("\n{later}"));
            draft.refs.follow_edits(&draft.message);
        }
        self.start = Some(draft);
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
            StartRequest::Plain(create) => {
                hub.create_session(&machine, prep.route.clone(), create, done);
            }
            StartRequest::Volume(_) => unreachable!("volume starts own a pending tab"),
        }
        self.again = true;
    }

    /// Turns the Home tab into the session it started, in its pane and
    /// place, as a browser's new tab becomes the page it went to. Focus
    /// follows only if Home was what the reader was looking at; a session
    /// already open elsewhere stays there and Home's tab goes.
    fn open_started(&mut self, key: &SessionKey, page: Option<crate::panes::Resource>) {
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

    pub(crate) fn pending_start_serial(&self, id: &str) -> Option<u64> {
        self.pending_starts.iter().find_map(|(serial, start)| {
            start
                .draft
                .prep
                .as_ref()
                .filter(|prep| prep.id == id)
                .map(|_| *serial)
        })
    }

    /// Deliver a direct create reply only to the setup that owns it.
    pub(crate) fn created(
        &mut self,
        id: &str,
        answer: Result<ev_live::CreatedSession, RequestError>,
    ) {
        let Some(start) = &mut self.start else {
            return;
        };
        let Some(prep) = start.prep.as_mut().filter(|p| p.id == id) else {
            return;
        };
        if !matches!(prep.review, SetupReview::None) {
            prep.review = SetupReview::Answered(answer);
            self.again = true;
            return;
        }
        let route = prep.route.clone();
        let answer = answer.and_then(|created| {
            if route.as_ref().is_some_and(|r| !r.is_current()) {
                Err(RequestError::Uncertain(
                    "The original machine connection is no longer available.".into(),
                ))
            } else {
                Ok(created)
            }
        });
        match answer {
            Ok(created) => {
                let key = created.key;
                let home = start.kind == Kind::Home;
                let incarnation = confirmed_incarnation(created.incarnation, Some(prep));
                let has_draft = start.has_local_work(home && !self.home_images.is_empty());
                if let Some(error) = self.handoff_error(&key, has_draft, route.as_ref()) {
                    let start = self.start.as_mut().expect("matching start");
                    let prep = start.prep.as_mut().expect("matching request");
                    prep.uncertain = true;
                    prep.failed = Some(error.into());
                    start.retry = true;
                    self.again = true;
                    return;
                }
                if let Some(route) = route {
                    self.restored.pin_start_route(&key, route);
                }
                let started = self.start.take().expect("matching start");
                if home && let Some(persist) = &self.persist {
                    persist.home_draft(None);
                }
                let page = self
                    .pages
                    .close(crate::pages::Page::Home)
                    .map(crate::panes::Resource::Page);
                self.open_started(&key, page);
                let images = if home {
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
                if has_draft {
                    self.finish_first_draft(&key, &started, images, incarnation);
                } else if home {
                    self.remember_sources(&started);
                }
            }
            Err(error) => {
                let start = self.start.as_mut().expect("matching start");
                let prep = start.prep.as_mut().expect("matching request");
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

    fn finish_first_draft(
        &mut self,
        key: &SessionKey,
        started: &Start,
        images: crate::chrome::attach::Attachments,
        incarnation: Option<String>,
    ) {
        if started.kind == Kind::Home {
            self.remember_sources(started);
        }
        let now = started.message.text();
        // typed after Start: the next message, not more of this one
        let (first, later) = match &started.sent {
            Some((sent, first)) => {
                let later = now.strip_prefix(sent.as_str()).unwrap_or(now);
                (first.clone(), later.trim_start())
            }
            None => (started.first_message(), ""),
        };
        let mut composer = Composer::new(later);
        composer.start_with(&first, images, false);
        composer.session_made(incarnation, started.aim);
        self.move_composer(key, composer);
    }

    /// Begins the handed-off setup only for the session the create reply named.
    pub(crate) fn start_setup_at(&mut self, at: usize) {
        let Some(tab) = self.tabs.get_mut(at) else {
            return;
        };
        let key = &tab.key;
        let snap = Arc::clone(tab.data.facts());
        let hub = self.wiring.hub();
        let composer = &mut tab.data.composer;
        let Some((aim, binding, chips)) = composer.start_setup(&snap, hub, key) else {
            return;
        };
        match aim {
            Some(Aim::Plan) => {
                composer.set_aim(Some(Aim::Plan));
                let request = hub.request_submit(
                    key,
                    ev_live::Command::Planning { enabled: true },
                    binding.clone(),
                );
                composer.planning_request(request, true);
            }
            Some(Aim::Goal) => {
                let text = composer.take_objective().unwrap_or_default();
                let request = hub.request_submit(
                    key,
                    ev_live::Command::Goal(ev_live::GoalCommand::set(
                        &text,
                        ev_protocol::command::ExpectGoal::Absent {},
                        false,
                    )),
                    binding.clone(),
                );
                composer.goal_request(request, &text);
            }
            None => {}
        }
        let key = key.clone();
        for work in composer.attach.start_uploads_of(&chips, &binding) {
            self.attach_start_bound(&key, work, binding.clone());
        }
        self.again = true;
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
                (!locked
                    && (!start.refs.literal_prompt() || replacing)
                    && !has_repository
                    && (!already_taken || replacing))
                    .then_some(empty::Directories {
                        browser: &start.browser,
                        machine,
                        target: start.target_rev,
                        shown: &start.shown,
                        dismissed: start.dismissed,
                    })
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
                    || start.refs.has_attachments()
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
        let labels_locked = locked || start.prep.as_ref().is_some_and(|p| p.uncertain);
        let mut out = empty::home(
            ui,
            &self.styles,
            &facts,
            &picks,
            (&mut start.open, &mut start.focus_picker),
            &mut start.message,
            (start.kind == Kind::Home).then_some((&mut start.labels, labels_locked)),
            &mut start.refs,
            &mut start.focus,
            &mut self.marks,
            &mut self.home_thumbs,
        );
        out.start |= press_start;
        if out.labels_changed {
            start.rev += 1;
            self.again = true;
        }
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
                self.again |= rank.is_none() || out.dismissed || out.retry || out.remove.is_some();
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
            start.refs.finish(&mut start.message);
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
            self.home_semantics
                .publish(&mut crate::home_semantics::Frame {
                    message: &start.message,
                    refs: &mut start.refs,
                    can_start,
                    field: out.field_rect,
                    start: out.start_rect,
                    attachment_scope: out.attachment_scope,
                });
        }
        // Escape in the box with a menu still up closes the menu alone
        if out.escaped && start.open.take().is_some() {
            out.escaped = false;
            self.again = true;
        }
        let did = self.home_action(start, &out, start.can_retry());
        start.field = out.field;
        if matches!(did, HomeDid::Send) {
            start.after = std::mem::take(&mut out.after);
        } else if !out.after.is_empty() {
            start.message.insert(&out.after);
            self.again = true;
        }
        // Clear a previously published Home when the reader removes its last
        // item. An idle frame neither snapshots the box nor touches Persist.
        if home
            && (out.changed
                || out.labels_changed
                || out.leave_aim
                || out.images.remove.is_some()
                || out.remove.is_some()
                || edits != (start.rev, start.message.revision(), start.refs.revision()))
            && start.message.text().is_empty()
            && !start.refs.has_attachments()
            && start.labels.text().is_empty()
            && start.aim.is_none()
            && start.mentions.is_empty()
            && self.home_images.is_empty()
            && let Some(persist) = &self.persist
        {
            persist.home_draft(None);
        }
        did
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
                    && !start.refs.has_attachments()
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
        if !out.pasted.is_empty() {
            self.home_image_notice = None;
        }
        for image in &out.pasted {
            let work = self.home_images.paste(image.clone());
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
        use crate::record::workbench::{HomePicks, RecentKind, RecentSource};
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let home = self.restored.home.get_or_insert_with(HomePicks::default);
        for (_, source, _) in start.refs.sources() {
            if source.url.is_empty() {
                continue;
            }
            // one row per source, however its token was spelled
            home.recent.retain(|r| {
                r.url != source.url
                    || !matches!(
                        crate::chrome::refs::read_in(&recent_token(r)),
                        Some(crate::chrome::refs::Reading::Ready { source: saved, .. })
                            if saved.same_as(source)
                    )
            });
            let (kind, label) = match source.kind {
                crate::chrome::refs::Kind::Pull => (RecentKind::Pull, source.label.clone()),
                crate::chrome::refs::Kind::Jira => (RecentKind::Ticket, source.label.clone()),
                crate::chrome::refs::Kind::Git => (
                    RecentKind::Repository,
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
                    kind,
                    url: source.url.clone(),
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

    /// The sources the picker offers again, newest first; none already
    /// attached.
    fn recents_for(&self, start: &Start) -> Vec<crate::mention::Recent> {
        let Some(home) = &self.restored.home else {
            return Vec::new();
        };
        let mut recent: Vec<_> = home
            .recent
            .iter()
            .map(|r| (r, recent_token(r)))
            // left out: what a pill holds already, pinned the same way;
            // another branch or commit of it is another source
            .filter(|(_, token)| {
                let Some(crate::chrome::refs::Reading::Ready { source, .. }) =
                    crate::chrome::refs::read_in(token)
                else {
                    return true;
                };
                !start.refs.pills.iter().any(|p| p.source.same_as(&source))
            })
            .collect();
        recent.sort_by_key(|(r, _)| std::cmp::Reverse(r.used));
        recent
            .into_iter()
            .map(|(r, token)| crate::mention::Recent {
                label: r.label.clone(),
                token: token.into_owned(),
                detail: r.kind.detail(),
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

    fn declare_setup_review(&mut self, ui: &mut Ui, mut draft: Start) {
        let prep = draft.prep.as_mut().expect("reviewing a Home request");
        let status = match &prep.review {
            SetupReview::Answered(Ok(_)) => "Session created. Continue to finish setup.",
            SetupReview::Answered(Err(_)) => {
                "The request returned an error. Continue to see the result."
            }
            _ => prep.failed.as_deref().unwrap_or(&prep.status),
        };
        let mut finish = false;
        let mut discard = false;
        ui.container(Id::new("review-home-setup"), &conversation_frame(crate::theme::size::INSET), |ui| {
            ui.container(Id::new("column"), &conversation_column().gap(6.0), |ui| {
                ui.label(Id::new("status"), status, &self.styles.small, false);
                ui.label(Id::new("question"), "Discarding setup keeps your Home draft. The session may still exist on the server.", &self.styles.small, false);
                finish = start::button(ui, &self.styles, Id::new("continue"), "Continue setup", true);
                discard = start::button(ui, &self.styles, Id::new("discard"), "Discard setup", false);
            });
        });
        let answer = if finish
            && let SetupReview::Answered(answer) =
                std::mem::replace(&mut prep.review, SetupReview::None)
        {
            Some((prep.id.clone(), answer))
        } else {
            None
        };
        if discard {
            draft.prep = None;
            draft.sent = None;
            draft.retry = false;
        }
        self.start = Some(draft);
        if let Some((id, answer)) = answer {
            self.created(&id, answer);
        }
        self.again |= finish || discard;
    }

    fn show_unavailable_home(&mut self, ui: &mut Ui) -> bool {
        if let Some(Err(error)) = &self.restored.home_draft {
            ui.label(
                Id::new("unavailable-home"),
                error,
                &self.styles.small,
                false,
            );
            if start::button(
                ui,
                &self.styles,
                Id::new("discard-unavailable-home"),
                "Discard unavailable Home draft",
                false,
            ) {
                self.restored.home_draft = None;
                if let Some(persist) = &self.persist {
                    persist.home_draft(None);
                }
                self.again = true;
            }
            return true;
        }
        false
    }

    /// Declares the page that starts a session, and applies what the
    /// reader did on it.
    pub(crate) fn declare_start(&mut self, ui: &mut Ui) {
        let Some(mut start) = self.start.take() else {
            return;
        };
        if start.kind == Kind::Home && self.show_unavailable_home(ui) {
            self.start = Some(start);
            return;
        }
        if start.reviewing_setup() {
            self.declare_setup_review(ui, start);
            return;
        }
        let mut keep = true;
        if start.shows_composer() {
            match self.declare_home(ui, &mut start) {
                HomeDid::Nothing => {}
                HomeDid::Send => {
                    let (field, after) = (start.field, std::mem::take(&mut start.after));
                    self.start = Some(start);
                    self.begin_home();
                    // the page that took over continues what is being typed
                    if let Some(start) = &mut self.start {
                        start.message.insert(&after);
                    } else if let Some(pending) = self.pending_starts.values_mut().last() {
                        pending.composer.continue_field(field, &after);
                    }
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
                    self.home_kept.append(start.message.text());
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
            self.start = Some(start);
            if !self.review_home_setup() {
                let start = self.start.take().expect("page being put away");
                self.keep_start_text(start);
                self.leave_page();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Kind, Start};
    use crate::record::workbench::HomePicks;

    #[test]
    fn a_block_goes_after_the_message_that_is_on_its_way() {
        let mut start = Start::new(Kind::Home);
        start.message.set_text("fix the bug");
        assert_eq!(start.next_message_at(), 0);
        start.sent = Some(("fix the bug".into(), "fix the bug".into()));
        start.message.set_text("fix the bug and more");
        assert_eq!(start.next_message_at(), "fix the bug".len());
    }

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
