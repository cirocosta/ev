//! Commenting on, approving and merging the pull request being read.
//!
//! The card under the conversation offers only what the server said the
//! account may do. A write goes out once: when its reply is lost, the card
//! keeps the same write and asks about it, so nothing is posted twice.
use std::{sync::Arc, time::Duration};

use ev_draw::color::Paint;
use ev_host::Time;
use ev_live::{
    RequestError,
    github_pulls::{Reply, Scope},
};
use ev_protocol::{
    git_review::valid_commit,
    github_pulls::{PullChange, PullConversation, PullPhase, PullWrite, ReviewEvent},
};
use ev_ui::{Align, Edges, Id, Sizing, Style, Submit, TextFieldState, TextFieldStyle, Ui};

use super::{page::text, repository_picker::escaped, short_id};
use crate::{
    chrome::{
        controls::{Button, Kind, button, segmented},
        page_shell::typed,
    },
    icons::{self, Icon, Mark},
    text::capitalized,
    theme::{Styles, Type, icon, radius, role, space},
};

/// The width under which what the card says takes a row of its own.
const ONE_ROW: f32 = 620.0;

/// How long the merge stays out of reach once it is asked for: the second
/// click of a double click must not confirm what cannot be undone.
const SETTLE: Duration = Duration::from_millis(500);

/// A way to merge: the server's name, the switch's and the button's.
const METHODS: [(&str, &str, &str); 3] = [
    ("squash", "Squash", "Squash and merge"),
    ("merge", "Merge commit", "Merge"),
    ("rebase", "Rebase", "Rebase and merge"),
];

/// Whether the pull request can be merged from here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Merge {
    /// Not a thing this account or this pull request does.
    #[default]
    Absent,
    /// Something is in the way; the line says what.
    Held,
    Ready,
}

/// What a conversation said may be done, spelled when it is adopted.
#[derive(Default)]
pub(super) struct Offer {
    number: u64,
    comment: bool,
    approve: bool,
    merge: Merge,
    /// The commit the reader is looking at, which a review and a merge name.
    head: String,
    base: String,
    login: String,
    /// Indexes into [`METHODS`], with the labels a switch shows.
    methods: Vec<usize>,
    labels: Vec<&'static str>,
    standing: Option<Line>,
    question: String,
}

/// One line of the card: its icon, its ink and its words.
#[derive(PartialEq)]
struct Line {
    icon: Icon,
    ink: u8,
    words: String,
}

impl Line {
    fn new(icon: Icon, ink: u8, words: impl Into<String>) -> Self {
        Self {
            icon,
            ink,
            words: words.into(),
        }
    }
}

impl Offer {
    pub(super) fn new(read: &PullConversation) -> Self {
        let item = &read.item;
        let may = item.actions;
        let head = read
            .head_sha
            .clone()
            .filter(|head| valid_commit(head))
            .unwrap_or_default();
        let login = read
            .viewer
            .as_ref()
            .and_then(|viewer| viewer.login.clone())
            .unwrap_or_default();
        let methods: Vec<usize> = (0..METHODS.len())
            .filter(|at| read.merge_methods.iter().any(|name| name == METHODS[*at].0))
            .collect();
        let base = item
            .base
            .as_ref()
            .and_then(|base| base.name.clone())
            .unwrap_or_default();
        let known =
            !head.is_empty() && !base.is_empty() && !login.is_empty() && !methods.is_empty();
        let (merge, standing) = if may.merge && known {
            standing(item.mergeable_state.as_deref(), &base)
        } else {
            (Merge::Absent, None)
        };
        let number = item.summary.number;
        Self {
            number,
            comment: may.comment && !login.is_empty(),
            approve: may.approve && !head.is_empty() && !login.is_empty(),
            merge,
            question: format!(
                "Merge #{number} at {} into {base}? This can't be undone.",
                short_id(&head)
            ),
            labels: methods.iter().map(|at| METHODS[*at].1).collect(),
            head,
            base,
            login,
            methods,
            standing,
        }
    }
    /// Whether this current offer still permits a previously queued action.
    fn permits(&self, change: &PullChange) -> bool {
        match change {
            PullChange::Comment { .. } => self.comment,
            PullChange::Review {
                commit_id,
                review_login,
                ..
            } => self.approve && self.head == *commit_id && self.login == *review_login,
            PullChange::Merge {
                commit_id,
                base,
                merge_method,
            } => {
                self.merge == Merge::Ready
                    && self.head == *commit_id
                    && self.base == *base
                    && self.methods.iter().any(|&at| METHODS[at].0 == merge_method)
            }
        }
    }
}

/// GitHub's word on merging, as the reader needs it. An unknown one leaves
/// the answer to GitHub, which checks again with the merge.
fn standing(state: Option<&str>, base: &str) -> (Merge, Option<Line>) {
    let held = |words: String| {
        (
            Merge::Held,
            Some(Line::new(Icon::CircleAlert, role::DANGER, words)),
        )
    };
    match state {
        Some("clean" | "has_hooks") => (
            Merge::Ready,
            Some(Line::new(
                Icon::CircleCheck,
                role::SUCCESS,
                "Ready to merge",
            )),
        ),
        Some("unstable") => (
            Merge::Ready,
            Some(Line::new(
                Icon::CircleAlert,
                role::TEXT_2,
                "Some checks have not passed",
            )),
        ),
        Some("dirty") => held(format!("Conflicts with {base}")),
        Some("behind") => held(format!("Behind {base}: update the branch first")),
        Some("blocked") => held("Reviews or checks required by the branch are missing".into()),
        _ => (Merge::Ready, None),
    }
}

/// The write on its way, or whose reply was lost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Queued,
    Sent(u64),
    /// It may have happened. Only the same write may go again.
    Unsure,
}

struct Outgoing {
    write: PullWrite,
    scope: Scope,
    stage: Stage,
    /// It went out before and its answer was lost, so a failure to ask
    /// about it does not say that it did not happen.
    asked: bool,
}

/// The card's own state. It outlives a refresh: the words being written
/// stay while the conversation above is read again.
#[derive(Default)]
pub(super) struct Act {
    offer: Offer,
    scope: Option<Scope>,
    field: TextFieldState,
    /// When the merge was asked for, while it waits to be confirmed.
    confirm: Option<Time>,
    /// The way to merge last chosen, among the offered ones.
    method: usize,
    write: Option<Outgoing>,
    said: Option<Line>,
    /// The question is new: Cancel takes the keyboard.
    asking: bool,
    /// The question was left: its button takes the keyboard back.
    left: bool,
}

/// Only local draft state, never an authority to send.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct RecoveryStamp {
    revision: u64,
    operation: Option<(String, Stage, bool)>,
}

pub(super) struct Receipt<'a> {
    pub write: &'a PullWrite,
    pub scope: &'a Scope,
    pub status: &'static str,
}

impl Act {
    pub(super) fn blocks_quit(&self) -> bool {
        !self.field.text().is_empty() || self.field.composition().is_some() || self.write.is_some()
    }

    pub(super) fn recovery_stamp(&self) -> RecoveryStamp {
        RecoveryStamp {
            revision: self.field.revision(),
            operation: self
                .write
                .as_ref()
                .map(|out| (out.write.id.clone(), out.stage, out.asked)),
        }
    }

    pub(super) fn draft_text(&self) -> &str {
        self.field.text()
    }

    pub(super) fn receipt(&self) -> Option<Receipt<'_>> {
        let out = self.write.as_ref()?;
        Some(Receipt {
            write: &out.write,
            scope: &out.scope,
            status: if out.stage == Stage::Queued && !out.asked {
                "Not yet sent"
            } else {
                "May have been applied"
            },
        })
    }

    /// Only the still-presented local draft/receipt can be discarded.
    pub(super) fn discard_recovery(&mut self, stamp: &RecoveryStamp) -> bool {
        if self.recovery_stamp() != *stamp {
            return false;
        }
        self.field.set_text("");
        self.write = None;
        self.confirm = None;
        self.said = None;
        true
    }

    /// Takes what a new read allows. A merge being confirmed is of one
    /// commit into one branch, in one of the ways offered: anything else
    /// closes the question.
    pub(super) fn offer(&mut self, offer: Offer, scope: Scope) {
        let same = self.scope.as_ref() == Some(&scope)
            && offer.login == self.offer.login
            && offer.head == self.offer.head
            && offer.base == self.offer.base
            && offer.methods == self.offer.methods;
        if !same || offer.merge != Merge::Ready {
            self.confirm = None;
        }
        if offer.methods != self.offer.methods {
            self.method = 0;
        }
        // a new obstacle turns Merge off: say it over what went well before.
        if offer.merge == Merge::Held
            && offer.standing != self.offer.standing
            && self
                .said
                .as_ref()
                .is_some_and(|said| said.ink == role::SUCCESS)
        {
            self.said = None;
        }
        self.offer = offer;
        self.scope = Some(scope);
    }

    /// Whether a write waits to be sent; asked in every frame.
    pub(super) fn queued(&self) -> bool {
        self.stage() == Some(Stage::Queued)
    }

    /// The write to send now, or its id to ask about.
    pub(super) fn send(&mut self, ticket: u64, scope: &Scope) -> Option<Result<PullWrite, String>> {
        let out = self.write.as_mut()?;
        if out.stage != Stage::Queued {
            return None;
        }
        // A first send must still be the action the reader asked for. A
        // subsequent observation is read-only, even on a replacement route.
        if !out.asked
            && (out.scope != *scope
                || out.write.expected_login.as_ref() != Some(&self.offer.login)
                || out.write.number != self.offer.number
                || !self.offer.permits(&out.write.change))
        {
            self.write = None;
            self.said = Some(Line::new(
                Icon::CircleAlert,
                role::DANGER,
                "The server, account or offered action changed; nothing was sent.",
            ));
            return None;
        }
        out.stage = Stage::Sent(ticket);
        Some(if out.asked {
            Err(out.write.id.clone())
        } else {
            Ok(out.write.clone())
        })
    }

    fn stage(&self) -> Option<Stage> {
        self.write.as_ref().map(|out| out.stage)
    }

    /// What a closed tab leaves behind to go on with: the words not posted
    /// yet, and a write whose answer it will not hear.
    pub(super) fn kept(mut self) -> Option<Self> {
        self.confirm = None;
        self.said = None;
        match self.write.take() {
            Some(out) if out.stage != Stage::Queued || out.asked => self.lost(out, None),
            _ if self.field.text().is_empty() && self.field.composition().is_none() => return None,
            _ => {}
        }
        Some(self)
    }

    pub(super) fn sent(&self, ticket: u64) -> bool {
        self.stage() == Some(Stage::Sent(ticket))
    }

    /// Adopts what became of the write; whether to read the conversation
    /// again.
    pub(super) fn answer(&mut self, reply: &Result<Arc<Reply>, RequestError>) -> bool {
        let Some(out) = self.write.take() else {
            return false;
        };
        let write = &out.write;
        let refused = |words: &str| {
            Some(Line::new(
                Icon::CircleAlert,
                role::DANGER,
                capitalized(words),
            ))
        };
        let operation = match reply {
            Ok(reply) => match reply.as_ref() {
                Reply::Written(operation) if operation.id == write.id => Some(operation),
                _ => None,
            },
            Err(error) if !error.is_uncertain() && !out.asked => {
                self.said = refused(&error.to_string());
                return false;
            }
            Err(error) => {
                let why = (!error.is_uncertain()).then(|| error.to_string());
                self.lost(out, why.as_deref());
                return false;
            }
        };
        match operation.map(|operation| (operation.phase, &operation.error)) {
            Some((PullPhase::Applied, _)) => {
                let done = match &write.change {
                    PullChange::Comment { body } => {
                        self.posted(body);
                        "Comment posted"
                    }
                    PullChange::Review { body, .. } => {
                        self.posted(body);
                        "Approved"
                    }
                    PullChange::Merge { .. } => {
                        // the read that says so is still to come
                        self.offer.merge = Merge::Absent;
                        "Merged"
                    }
                };
                self.said = Some(Line::new(Icon::CircleCheck, role::SUCCESS, done));
                true
            }
            Some((PullPhase::Rejected, error)) => {
                self.said = refused(
                    error
                        .as_ref()
                        .map_or("GitHub refused it", |error| error.message.as_str()),
                );
                // what refused a review or a merge is likely new: show the
                // pull request as it is
                !matches!(write.change, PullChange::Comment { .. })
            }
            Some((PullPhase::Unknown, _)) | None => {
                self.lost(out, None);
                false
            }
        }
    }

    /// Keeps a write that may have happened, to ask about it again.
    fn lost(&mut self, out: Outgoing, why: Option<&str>) {
        let what = match out.write.change {
            PullChange::Comment { .. } => "The comment may have been posted",
            PullChange::Review { .. } => "The approval may have been sent",
            PullChange::Merge { .. } => "The merge may have happened",
        };
        let why = why.unwrap_or("GitHub's answer was lost");
        self.said = Some(Line::new(
            Icon::CircleAlert,
            role::TEXT_2,
            format!("{what}: {why}"),
        ));
        self.write = Some(Outgoing {
            stage: Stage::Unsure,
            asked: true,
            ..out
        });
    }

    /// Clears the words that were posted, unless others were written since.
    fn posted(&mut self, body: &str) {
        if self.field.text().trim() == body {
            self.field.set_text("");
        }
    }

    fn start(&mut self, change: PullChange) {
        if self.write.is_none()
            && let Some(scope) = self.scope.clone()
        {
            // a comment sent from the keyboard answers the question too
            self.confirm = None;
            self.said = None;
            let write = PullWrite {
                id: ev_client::new_input_id(),
                number: self.offer.number,
                expected_login: Some(self.offer.login.clone()),
                change,
            };
            self.write = Some(Outgoing {
                write,
                scope,
                stage: Stage::Queued,
                asked: false,
            });
        }
    }

    fn comment(&mut self) {
        let body = self.field.text().trim();
        if !body.is_empty() && self.offer.comment {
            let body = body.to_owned();
            self.start(PullChange::Comment { body });
        }
    }

    fn approve(&mut self) {
        self.start(PullChange::Review {
            event: ReviewEvent::Approve,
            commit_id: self.offer.head.clone(),
            review_login: self.offer.login.clone(),
            body: self.field.text().trim().to_owned(),
        });
    }

    fn merge(&mut self) {
        if let Some(at) = self.offer.methods.get(self.method) {
            self.start(PullChange::Merge {
                commit_id: self.offer.head.clone(),
                base: self.offer.base.clone(),
                merge_method: METHODS[*at].0.to_owned(),
            });
        }
    }

    fn merge_label(&self) -> &'static str {
        self.offer
            .methods
            .get(self.method)
            .map_or("Merge", |at| METHODS[*at].2)
    }

    /// The change being sent.
    fn sending(&self) -> Option<&PullChange> {
        let out = self.write.as_ref()?;
        (out.stage != Stage::Unsure).then_some(&out.write.change)
    }

    #[cfg(test)]
    pub(super) fn queue_fixture_comment(&mut self) {
        self.field.set_text("note");
        self.comment();
    }

    fn unsure(&self) -> bool {
        self.stage() == Some(Stage::Unsure)
    }
}

/// The card. `ready`: the conversation is this pull request's, through a
/// route that still stands.
pub(super) fn show(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    act: &mut Act,
    ready: bool,
    width: f32,
) {
    let offer = &act.offer;
    if !offer.comment
        && !offer.approve
        && offer.merge == Merge::Absent
        && act.said.is_none()
        && act.write.is_none()
    {
        return;
    }
    let outer = super::pull::measure().padding(Edges {
        left: space::S16,
        right: space::S16,
        top: space::S8,
        bottom: space::S16,
    });
    let card = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::all(space::S12))
        .gap(space::S12)
        .radius(radius::FLOAT)
        .fill(Paint::indexed(role::BG_RAISED))
        .border(1.0, Paint::indexed(role::LINE));
    ui.container(Id::new("act"), &outer, |ui| {
        ui.container(Id::new("card"), &card, |ui| {
            if act.offer.comment || act.offer.approve {
                let field = ui.text_field(
                    Id::new("comment"),
                    &mut act.field,
                    "Write a comment…",
                    &field_style(ui, styles),
                );
                if field.changed && act.write.is_none() {
                    act.said = None;
                }
                if field.submitted && ready {
                    act.comment();
                    ui.request_frame();
                }
            }
            // a question is a sentence to read, so it never shares its row
            let asking = act.confirm.is_some();
            let wide = width >= ONE_ROW;
            if asking || !wide {
                line(ui, styles, marks, act);
            }
            if asking && !wide {
                methods(ui, styles, act);
            }
            let row = Style::row()
                .size(Sizing::GROW, Sizing::FIT)
                .gap(space::S8)
                .align(Align::End, Align::Center);
            ui.container(Id::new("actions"), &row, |ui| {
                if asking && wide {
                    methods(ui, styles, act);
                    ui.container(Id::new("spacer"), &Style::row().grow(), |_| {});
                } else if wide {
                    line(ui, styles, marks, act);
                }
                if act.unsure() {
                    unsure(ui, styles, act, ready);
                } else if let Some(since) = act.confirm {
                    confirm(ui, styles, act, ready, since);
                } else {
                    choices(ui, styles, act, ready);
                }
            });
        });
    });
}

fn field_style(ui: &Ui, styles: &Styles) -> TextFieldStyle {
    let mut field = TextFieldStyle::from_theme(ui.theme());
    field.text = typed(styles, Type::PROSE, role::TEXT);
    field.placeholder = typed(styles, Type::PROSE, role::TEXT_3);
    field.caret = Paint::indexed(role::TEXT);
    field.padding = Edges::default();
    field.max_lines = 8;
    field.submit = Submit::CmdEnter;
    // the card is the field's box
    field.fill = None;
    field.border = None;
    field.focus_border = Some((0.0, Paint::indexed(role::LINE)));
    field
}

/// What there is to know now: the question of a merge, what became of the
/// last write, or how the pull request stands.
fn line(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, act: &Act) {
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S8)
        .align(Align::Start, Align::Center);
    let words = Style::row().size(Sizing::GROW, Sizing::FIT);
    if act.confirm.is_some() {
        ui.container(Id::new("line"), &row, |ui| {
            ui.container(Id::new("words"), &words, |ui| {
                let question = &act.offer.question;
                text(ui, styles, "ask", question, Type::UI, role::TEXT, true);
            });
        });
        return;
    }
    let Some(line) = act.said.as_ref().or(act.offer.standing.as_ref()) else {
        ui.container(Id::new("line"), &row, |_| {});
        return;
    };
    ui.container(Id::new("line"), &row, |ui| {
        icons::declare(ui, marks, Id::new("i"), line.icon, icon::ROW, line.ink);
        ui.container(Id::new("words"), &words, |ui| {
            let ink = if line.ink == role::DANGER {
                role::TEXT
            } else {
                role::TEXT_2
            };
            text(ui, styles, "text", &line.words, Type::UI, ink, true);
        });
    });
}

fn choices(ui: &mut Ui, styles: &Styles, act: &mut Act, ready: bool) {
    let sending = act.sending();
    let free = ready && sending.is_none();
    let (mut commenting, mut approving, mut merging) = ("Comment", "Approve", act.merge_label());
    match sending {
        Some(PullChange::Comment { .. }) => commenting = "Commenting…",
        Some(PullChange::Review { .. }) => approving = "Approving…",
        Some(PullChange::Merge { .. }) => merging = "Merging…",
        None => {}
    }
    let written = !act.field.text().trim().is_empty();
    if act.offer.comment {
        let spec = Button::new(Kind::Secondary, commenting).enabled(free && written);
        if button(ui, styles, None, Id::new("post"), spec) {
            act.comment();
            ui.request_frame();
        }
    }
    if act.offer.approve {
        let spec = Button::new(Kind::Secondary, approving).enabled(free);
        if button(ui, styles, None, Id::new("approve"), spec) {
            act.approve();
            ui.request_frame();
        }
    }
    if act.offer.merge != Merge::Absent {
        if std::mem::take(&mut act.left) {
            ui.focus(Id::new("merge"));
        }
        let spec =
            Button::new(Kind::Primary, merging).enabled(free && act.offer.merge == Merge::Ready);
        if button(ui, styles, None, Id::new("merge"), spec) {
            act.confirm = Some(ui.now());
            act.asking = true;
            ui.request_frame();
        }
    }
}

/// The switch between the ways to merge, when there is a choice.
fn methods(ui: &mut Ui, styles: &Styles, act: &mut Act) {
    if act.offer.labels.len() > 1
        && let Some(at) = segmented(ui, styles, Id::new("method"), &act.offer.labels, act.method)
    {
        act.method = at;
        ui.request_frame();
    }
}

fn confirm(ui: &mut Ui, styles: &Styles, act: &mut Act, ready: bool, since: Time) {
    let until = since + SETTLE;
    let settled = ui.now() >= until;
    // Cancel holds the keyboard, so Enter and Escape both back out; a
    // second click on what is not settled yet must not take it away
    let cancel = Id::new("cancel");
    if !settled {
        if std::mem::take(&mut act.asking) || ui.focused().is_none() {
            ui.focus(cancel);
        }
        ui.request_frame_at(until);
    }
    let left = escaped(ui, cancel);
    let spec = Button::new(Kind::Secondary, "Cancel");
    if button(ui, styles, None, cancel, spec) || left {
        act.confirm = None;
        act.left = true;
        ui.request_frame();
        return;
    }
    let spec = Button::new(Kind::Primary, act.merge_label()).enabled(ready && settled);
    if button(ui, styles, None, Id::new("confirm"), spec) {
        act.merge();
        ui.request_frame();
    }
}

/// After a lost reply: ask about the same write, or leave it.
fn unsure(ui: &mut Ui, styles: &Styles, act: &mut Act, ready: bool) {
    let spec = Button::new(Kind::Ghost, "Dismiss");
    if button(ui, styles, None, Id::new("dismiss"), spec) {
        act.write = None;
        act.said = None;
        ui.request_frame();
    }
    let spec = Button::new(Kind::Secondary, "Check again").enabled(ready);
    if button(ui, styles, None, Id::new("again"), spec)
        && let Some(out) = act.write.as_mut()
    {
        out.stage = Stage::Queued;
        ui.request_frame();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope() -> Scope {
        Scope {
            repository: ev_protocol::git_review::GitHubRepository {
                web_url: "https://github.com".into(),
                owner: "example".into(),
                name: "ev".into(),
            },
            machine: Arc::from("alpha"),
            route: ev_live::DirectoryRoute::staged().0,
        }
    }

    fn offer(login: Option<&str>) -> Offer {
        mergeable(login, "clean")
    }

    fn mergeable(login: Option<&str>, state: &str) -> Offer {
        let read: PullConversation = serde_json::from_value(serde_json::json!({
            "repository":"example/ev",
            "item":{"number":42,"title":"A change","state":"open","author":{"login":"maya"},"body":"A description","base":{"ref":"main"},"mergeable_state":state,"actions":{"comment":true,"merge":true}},
            "viewer":login.map(|login|serde_json::json!({"login":login})),
            "head_sha":"a".repeat(40),"merge_methods":["rebase"],
            "comments":[],"reviews":[],"threads":[],"complete":true
        })).unwrap();
        Offer::new(&read)
    }

    #[test]
    fn a_merge_question_cannot_survive_a_changed_viewer() {
        let mut act = Act::default();
        act.offer(offer(Some("alice")), scope());
        act.confirm = Some(Time::default());
        act.offer(offer(Some("bob")), scope());
        assert!(act.confirm.is_none());
    }

    #[test]
    fn a_new_obstacle_is_said_over_what_went_well() {
        let read = |state| mergeable(Some("alice"), state);
        let posted = || {
            Some(Line::new(
                Icon::CircleCheck,
                role::SUCCESS,
                "Comment posted",
            ))
        };
        let mut act = Act::default();
        act.offer(read("clean"), scope());
        act.said = posted();
        act.offer(read("clean"), scope());
        assert!(act.said.is_some(), "nothing new to say");
        act.offer(read("dirty"), scope());
        assert!(act.said.is_none(), "Merge is off and nothing says why");
        // the reader knew of this one when the comment went out.
        act.said = posted();
        act.offer(read("dirty"), scope());
        assert!(act.said.is_some());
        // what did not go well stays until it is answered.
        act.said = Some(Line::new(
            Icon::CircleAlert,
            role::TEXT_2,
            "It may have been posted",
        ));
        act.offer(read("behind"), scope());
        assert!(act.said.is_some());
    }

    #[test]
    fn unidentified_viewer_cannot_be_offered_a_merge() {
        assert_eq!(offer(None).merge, Merge::Absent);
    }
}
