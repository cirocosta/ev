//! The Summary of a pull request: what it shows, built once when the answer
//! arrives, and how it is drawn.
//!
//! Every string, list and order is settled on the worker that decoded the
//! reply, so a frame only declares nodes over them.

use std::{cell::OnceCell, fmt::Write as _, ops::Range, time::Duration};

use ev_draw::{color::Paint, text::TextStyle};
use ev_live::row::{
    RowBody, SpanStyle, document,
    model::{BlockKind, TextBlock},
};
use ev_protocol::github_pulls::{
    Comment, PullCheck, PullChecks, PullConversation, PullDescription, Thread,
};
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};

use super::page::{rule, text};
use crate::{
    chrome::{
        controls::{Button, Kind, button, icon_button},
        page_shell::typed,
    },
    feed::paint::{fmt, text::span_style},
    icons::{self, Icon, Mark},
    theme::{Styles, Type, height, icon, radius, role, space},
};

/// The bytes of Markdown one conversation derives; the rest reads as text.
const PROSE_BUDGET: usize = 128 * 1024;
/// How tall a description is before "View more" cuts it: ten lines.
const DESCRIPTION_CUT: f32 = 10.0 * Type::PROSE.line;
/// Below this width the branches take their own line.
const BRANCHES_WRAP: f32 = 640.0;
/// Labels shown by name before the rest are counted.
const LABELS_SHOWN: usize = 4;
/// How often a drawn summary rewrites its ages.
const AGE_STEP: Duration = Duration::from_secs(60);

/// What a state looks like wherever a pull request is named.
#[derive(Clone, Copy)]
pub(super) struct StateLook {
    pub word: &'static str,
    pub icon: Icon,
    pub ink: u8,
    pub tint: u8,
}

pub(super) fn state_look(state: &str) -> StateLook {
    let (word, icon, ink, tint) = match state {
        "draft" => (
            "Draft",
            Icon::GitPullRequestDraft,
            role::TEXT_2,
            role::FILL_1,
        ),
        "merged" => ("Merged", Icon::GitMerge, role::MERGED, role::FILL_1),
        "closed" => (
            "Closed",
            Icon::GitPullRequestClosed,
            role::DANGER,
            role::REMOVED_BG,
        ),
        _ => ("Open", Icon::GitPullRequest, role::SUCCESS, role::ADDED_BG),
    };
    StateLook {
        word,
        icon,
        ink,
        tint,
    }
}

/// Whether the ages drawn since `aged` are to be written again at `at`.
pub(super) fn age_due(aged: &mut Option<ev_host::Time>, at: ev_host::Time) -> bool {
    let due = aged.is_some_and(|last| at >= last + AGE_STEP);
    if due || aged.is_none() {
        *aged = Some(at);
    }
    due
}

/// A moment as a short age, with the whole date as its accessible name.
#[derive(Default)]
pub(super) struct Stamp {
    at: Option<i64>,
    pub short: String,
    pub full: String,
}

impl Stamp {
    pub(super) fn new(time: Option<&str>, now: i64) -> Self {
        let Some(at) = time.and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok()) else {
            return Self::default();
        };
        let mut stamp = Self {
            at: Some(at.timestamp_millis()),
            short: String::with_capacity(8),
            full: crate::zone::local(at, "%b %-d, %Y at %H:%M"),
        };
        stamp.age(now);
        stamp
    }

    /// Rewrites the age in the room it already has.
    pub(super) fn age(&mut self, now: i64) {
        if let Some(at) = self.at {
            crate::sidebar::age(now, at, &mut self.short);
        }
    }

    fn order(&self) -> Option<i64> {
        self.at
    }
}

pub(crate) fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// One block of a Markdown body, with what it draws already spelled.
enum Block {
    Words(Words),
    Item {
        marker: String,
        indent: f32,
        words: Words,
    },
    Code(Words),
    Quote(Words),
    Rule,
    /// A whole table: its consecutive rows.
    Table(Vec<TableRow>),
    Note(String),
}

struct TableRow {
    /// The row read aloud: its cells, barred.
    line: String,
    cells: Vec<String>,
    header: bool,
}

/// One run of text and the inline Markdown marks on it.
struct Words {
    text: std::sync::Arc<str>,
    kind: Type,
    ink: u8,
    ranges: Vec<Range<usize>>,
    spans: Vec<SpanStyle>,
    /// The marks in the window's fonts, spelled on the first draw: the
    /// worker that builds the words holds no styles.
    runs: OnceCell<Vec<TextStyle>>,
}

impl Words {
    fn plain(text: impl Into<std::sync::Arc<str>>, kind: Type, ink: u8) -> Self {
        Self {
            text: text.into(),
            kind,
            ink,
            ranges: Vec::new(),
            spans: Vec::new(),
            runs: OnceCell::new(),
        }
    }

    fn block(block: &TextBlock, kind: Type, ink: u8) -> Self {
        let mut words = Self::plain(block.text.clone(), kind, ink);
        for span in block.spans.iter() {
            let range = span.range.start as usize..span.range.end as usize;
            if range.start >= range.end || block.text.get(range.clone()).is_none() {
                continue;
            }
            words.ranges.push(range);
            words.spans.push(span.style);
        }
        words
    }

    fn show(&self, ui: &mut Ui, styles: &Styles) {
        let base = typed(styles, self.kind, self.ink);
        if self.ranges.is_empty() {
            ui.label(Id::new("body"), &self.text, &base, true);
            return;
        }
        let runs = self.runs.get_or_init(|| {
            self.spans
                .iter()
                .map(|span| span_style(styles, base, *span))
                .collect()
        });
        ui.label_styled(
            Id::new("body"),
            &self.text,
            &base,
            (&self.ranges, runs),
            true,
        );
    }
}

/// The blocks of one body; the raw words when it could not be derived. One
/// that shows nothing, as a template's comment alone, has none.
fn blocks(body: &str, budget: &mut usize, kind: Type) -> Vec<Block> {
    let doc = (!body.is_empty() && body.len() <= *budget)
        .then(|| {
            *budget -= body.len();
            document::derive_review_body(body).ok()
        })
        .flatten();
    let Some(doc) = doc else {
        if body.trim().is_empty() {
            return Vec::new();
        }
        return vec![Block::Words(Words::plain(body, kind, role::TEXT))];
    };
    let blocks = doc.pieces.iter().filter_map(|piece| match piece {
        document::Piece::Row(at) => {
            let RowBody::Text(block) = &*doc.rows.get(*at as usize)?.body else {
                return None;
            };
            Some(block_of(block, kind))
        }
        document::Piece::Field(field) => {
            Some(Block::Note(format!("{}: {}", field.key, field.value)))
        }
        document::Piece::Notice(_) => Some(Block::Note(
            "Source excerpt. Open the pull request on GitHub for the full text.".into(),
        )),
    });
    let mut joined: Vec<Block> = Vec::new();
    for block in blocks {
        match (joined.last_mut(), block) {
            (Some(Block::Table(rows)), Block::Table(more)) => rows.extend(more),
            (_, block) => joined.push(block),
        }
    }
    joined
}

fn block_of(block: &TextBlock, kind: Type) -> Block {
    match &block.kind {
        BlockKind::Rule => Block::Rule,
        BlockKind::ListItem {
            ordered,
            task,
            level,
        } => Block::Item {
            marker: match (task, ordered) {
                (Some(true), _) => "✓".into(),
                (Some(false), _) => "□".into(),
                (None, Some(n)) => format!("{n}."),
                (None, None) => "•".into(),
            },
            indent: f32::from(*level) * space::S16,
            words: Words::block(block, kind, role::TEXT),
        },
        BlockKind::TableRow { cells, header, .. } => {
            let cells: Vec<String> = cells
                .iter()
                .filter_map(|cell| block.text.get(cell.start as usize..cell.end as usize))
                .map(str::to_owned)
                .collect();
            Block::Table(vec![TableRow {
                line: cells.join(" | "),
                cells,
                header: *header,
            }])
        }
        BlockKind::Image { url } => {
            let label = if block.text.is_empty() {
                "Image"
            } else {
                &block.text
            };
            Block::Words(Words::plain(
                format!("{label}: {url}"),
                Type::UI,
                role::TEXT_2,
            ))
        }
        BlockKind::Heading(level) => {
            let size = if *level <= 2 {
                Type::TITLE
            } else {
                kind.weight(600)
            };
            Block::Words(Words::block(block, size, role::TEXT))
        }
        BlockKind::Code { .. } | BlockKind::Diagram { .. } => {
            Block::Code(Words::block(block, Type::MONO, role::TEXT))
        }
        BlockKind::Quote { .. } => Block::Quote(Words::block(block, kind, role::TEXT_2)),
        BlockKind::Paragraph => Block::Words(Words::block(block, kind, role::TEXT)),
    }
}

fn block_id(index: usize) -> Id {
    Id::new("block").with(index as u64)
}

/// Where the cut falls in a description as last laid out, and whether
/// anything lies below it: after the last block that fits, or after the
/// last whole line of the words that straddle it.
fn cut_at(ui: &mut Ui, body: &[Block]) -> Option<(f32, bool)> {
    let mut top = None;
    let mut fits = 0.0_f32;
    for (index, block) in body.iter().enumerate() {
        let rect = ui.rect(block_id(index))?;
        let origin = *top.get_or_insert(rect.y);
        let (start, end) = (rect.y - origin, rect.y - origin + rect.h);
        if end <= DESCRIPTION_CUT {
            fits = end;
            continue;
        }
        if let Block::Words(words) | Block::Item { words, .. } | Block::Quote(words) = block {
            let lines = ((DESCRIPTION_CUT - start) / words.kind.line).floor();
            if lines >= 1.0 {
                fits = start + lines * words.kind.line;
            }
        }
        return Some((if fits > 0.0 { fits } else { DESCRIPTION_CUT }, true));
    }
    Some((DESCRIPTION_CUT, false))
}

fn prose(ui: &mut Ui, styles: &Styles, body: &[Block]) {
    for (index, block) in body.iter().enumerate() {
        let own = Style::column().size(Sizing::GROW, Sizing::FIT);
        ui.container(block_id(index), &own, |ui| match block {
            Block::Words(words) => words.show(ui, styles),
            Block::Rule => rule(ui, "separator", false),
            Block::Item {
                marker,
                indent,
                words,
            } => {
                let row = Style::row()
                    .size(Sizing::GROW, Sizing::FIT)
                    .padding(Edges {
                        left: *indent + space::S4,
                        right: 0.0,
                        top: 0.0,
                        bottom: 0.0,
                    })
                    .gap(space::S8);
                ui.container(Id::new("item"), &row, |ui| {
                    text(
                        ui,
                        styles,
                        "marker",
                        marker,
                        words.kind,
                        role::TEXT_2,
                        false,
                    );
                    words.show(ui, styles);
                });
            }
            Block::Code(words) => {
                let code = Style::column()
                    .size(Sizing::GROW, Sizing::FIT)
                    .padding(Edges::xy(space::S12, space::S8))
                    .radius(radius::BLOCK)
                    .fill(Paint::indexed(role::FILL_1));
                ui.container(Id::new("code"), &code, |ui| words.show(ui, styles));
            }
            Block::Quote(words) => {
                let quote = Style::row().size(Sizing::GROW, Sizing::FIT).gap(space::S12);
                ui.container(Id::new("quote"), &quote, |ui| {
                    ui.container(
                        Id::new("edge"),
                        &Style::row()
                            .size(Sizing::Fixed(space::S2), Sizing::GROW)
                            .fill(Paint::indexed(role::LINE_STRONG)),
                        |_| {},
                    );
                    words.show(ui, styles);
                });
            }
            Block::Table(rows) => table(ui, styles, rows),
            Block::Note(note) => text(ui, styles, "note", note, Type::LABEL, role::TEXT_2, true),
        });
    }
}

/// A table's rows in equal columns, a hairline under each.
fn table(ui: &mut Ui, styles: &Styles, rows: &[TableRow]) {
    for (index, row) in rows.iter().enumerate() {
        let kind = if row.header {
            Type::UI.weight(600)
        } else {
            Type::UI
        };
        let id = Id::new("row").with(index as u64);
        let line = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(0.0, space::S4))
            .gap(space::S12);
        ui.group(id, Role::Label, &row.line, &line, |ui| {
            for (at, cell) in row.cells.iter().enumerate() {
                let column = Style::column().size(Sizing::GROW, Sizing::FIT);
                ui.container(Id::new("cell").with(at as u64), &column, |ui| {
                    text(ui, styles, "text", cell, kind, role::TEXT, true);
                });
            }
        });
        ui.scope(Id::new("edge").with(index as u64), |ui| {
            rule(ui, "line", false);
        });
    }
}

/// One row of the card: an icon, its words, and a list it may open.
struct Fact {
    icon: Icon,
    ink: u8,
    words: String,
    words_ink: u8,
}

struct CheckRow {
    icon: Icon,
    ink: u8,
    name: String,
    word: &'static str,
    url: Option<String>,
    /// What a screen reader says of the row.
    label: String,
}

struct Checks {
    line: Fact,
    rows: Vec<CheckRow>,
    /// Said when GitHub holds more checks than the server read.
    rest: Option<String>,
}

struct Labels {
    names: Vec<String>,
    more: Option<String>,
}

enum Kinded {
    /// A line of the timeline and nothing under it.
    Line,
    /// A comment or a written review: the line heads a card.
    Card(Vec<Block>),
    Thread(Box<ThreadView>),
}

struct Event {
    icon: Icon,
    ink: u8,
    words: String,
    stamp: Stamp,
    kind: Kinded,
}

struct ThreadView {
    anchor: String,
    status: &'static str,
    url: Option<String>,
    comments: Vec<(String, Stamp, Vec<Block>)>,
}

/// Everything the Summary draws.
pub struct Overview {
    look: StateLook,
    number: String,
    title: String,
    author: String,
    initial: String,
    /// When it was opened, for the line under the title.
    opened: Stamp,
    head: Option<String>,
    base: Option<String>,
    reviews: Option<Fact>,
    checks: Option<Checks>,
    labels: Option<Labels>,
    description: Vec<Block>,
    events: Vec<Event>,
    incomplete: bool,
    pub(super) totals: Option<(String, String)>,
    /// When the ages were last written.
    aged: Option<ev_host::Time>,
}

/// What the reader has opened and closed.
#[derive(Clone, Copy, Default)]
#[allow(clippy::struct_excessive_bools)] // four independent folds
pub(super) struct Folds {
    pub description_closed: bool,
    pub description_more: bool,
    /// Whether the description is taller than its cut, as last laid out.
    pub description_long: bool,
    pub activity_closed: bool,
    pub checks_open: bool,
}

fn login(author: Option<&str>) -> &str {
    author.unwrap_or("Unknown author")
}

impl Overview {
    pub(crate) fn new(detail: &PullConversation, now: i64) -> Self {
        let item = &detail.item;
        let summary = &item.summary;
        let author = login(summary.author.login.as_deref());
        let viewer = detail
            .viewer
            .as_ref()
            .and_then(|viewer| viewer.login.as_deref());
        let mut budget = PROSE_BUDGET;
        let mut description = blocks(&item.body, &mut budget, Type::PROSE);
        if description.is_empty() {
            description.push(Block::Words(Words::plain(
                "No description.",
                Type::PROSE,
                role::TEXT_2,
            )));
        }
        let name = detail
            .repository
            .split_once('/')
            .map_or(detail.repository.as_str(), |(_, name)| name);
        Self {
            look: state_look(&summary.state),
            number: format!("{name} #{}", summary.number),
            title: summary.title.clone(),
            author: author.to_owned(),
            initial: initial(author),
            opened: Stamp::new(summary.created_at.as_deref(), now),
            head: branch(item),
            base: item.base.as_ref().and_then(|base| base.name.clone()),
            reviews: reviews(detail),
            checks: detail.checks.as_ref().map(checks),
            labels: item.labels.as_ref().map(|labels| Labels {
                names: labels.iter().take(LABELS_SHOWN).cloned().collect(),
                more: (labels.len() > LABELS_SHOWN)
                    .then(|| format!("+{}", labels.len() - LABELS_SHOWN)),
            }),
            description,
            events: events(detail, viewer, &mut budget, now),
            incomplete: !detail.complete,
            totals: item.additions.zip(item.deletions).map(|(added, removed)| {
                // a count of zero is not drawn, as in the files below.
                let one = |sign: char, n: u64| {
                    if n == 0 {
                        String::new()
                    } else {
                        format!("{sign}{n}")
                    }
                };
                (one('+', added), one('−', removed))
            }),
            aged: None,
        }
    }

    /// Rewrites the ages once a minute, as frames happen to be drawn: a
    /// tab left open does not wake the window to count.
    pub(super) fn age(&mut self, at: ev_host::Time) {
        if !age_due(&mut self.aged, at) {
            return;
        }
        let now = now_ms();
        self.opened.age(now);
        for event in &mut self.events {
            event.stamp.age(now);
            if let Kinded::Thread(thread) = &mut event.kind {
                for (_, stamp, _) in &mut thread.comments {
                    stamp.age(now);
                }
            }
        }
    }
}

fn initial(login: &str) -> String {
    login
        .chars()
        .next()
        .map(|first| first.to_uppercase().collect())
        .unwrap_or_default()
}

/// The head branch; one from a fork keeps the fork's owner.
fn branch(item: &PullDescription) -> Option<String> {
    let head = item.head.as_ref()?;
    let base_owner = item
        .base
        .as_ref()
        .and_then(|base| base.label.as_deref()?.split_once(':'))
        .map(|(owner, _)| owner);
    match head
        .label
        .as_deref()
        .and_then(|label| label.split_once(':'))
    {
        Some((owner, _)) if base_owner.is_some_and(|base| base != owner) => head.label.clone(),
        _ => head.name.clone(),
    }
}

/// The reviews row: each reviewer's latest verdict and who is still asked.
/// Nothing when the answer does not say.
fn reviews(detail: &PullConversation) -> Option<Fact> {
    let author = detail.item.summary.author.login.as_deref();
    let mut verdicts: Vec<(&str, &str)> = Vec::new();
    for review in &detail.reviews {
        let Some(who) = review.author.login.as_deref() else {
            continue;
        };
        let Some(state) = review.state.as_deref() else {
            continue;
        };
        let prior = verdicts.iter().position(|(login, _)| *login == who);
        // a later comment does not take back an approval or a refusal
        match (state, prior) {
            ("APPROVED" | "CHANGES_REQUESTED", Some(at)) => verdicts[at].1 = state,
            ("DISMISSED", Some(at)) => verdicts[at].1 = "COMMENTED",
            ("APPROVED" | "CHANGES_REQUESTED" | "COMMENTED", None) if author != Some(who) => {
                verdicts.push((who, state));
            }
            _ => {}
        }
    }
    let asked = detail.item.requested_reviewers.as_deref();
    // asking again sets the earlier verdict aside, as GitHub does
    verdicts.retain(|(who, _)| asked.is_none_or(|asked| !asked.iter().any(|a| a == who)));
    let of = |state: &str| {
        verdicts
            .iter()
            .filter(|(_, verdict)| *verdict == state)
            .map(|(who, _)| *who)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (refused, approved) = (of("CHANGES_REQUESTED"), of("APPROVED"));
    let mut parts = Vec::new();
    if !refused.is_empty() {
        parts.push(format!("Changes requested by {refused}"));
    }
    if !approved.is_empty() {
        parts.push(format!("Approved by {approved}"));
    }
    if let Some(asked) = asked.filter(|asked| !asked.is_empty()) {
        parts.push(format!("Review requested from {}", asked.join(", ")));
    }
    let (icon, ink) = if !refused.is_empty() {
        (Icon::CircleX, role::DANGER)
    } else if !approved.is_empty() {
        (Icon::CircleCheck, role::SUCCESS)
    } else {
        (Icon::Users, role::TEXT_2)
    };
    let mut words_ink = role::TEXT;
    if parts.is_empty() {
        let commented = of("COMMENTED");
        if !commented.is_empty() {
            parts.push(format!("Reviewed by {commented}"));
        } else if asked.is_some() && detail.complete {
            parts.push("No reviews".to_owned());
            words_ink = role::TEXT_2;
        }
    }
    (!parts.is_empty()).then(|| Fact {
        icon,
        ink,
        words: parts.join(" · "),
        words_ink,
    })
}

/// An outcome's icon, ink, word and place in the list: what needs a look
/// comes first.
fn outcome(outcome: &str) -> (Icon, u8, &'static str, u8) {
    match outcome {
        "failed" => (Icon::CircleX, role::DANGER, "Failed", 0),
        "timed_out" => (Icon::CircleX, role::DANGER, "Timed out", 0),
        "cancelled" => (Icon::CircleX, role::DANGER, "Cancelled", 0),
        "action_required" => (Icon::CircleAlert, role::DANGER, "Action required", 0),
        "pending" => (Icon::Loader, role::ACCENT, "Running", 1),
        "passed" => (Icon::CircleCheck, role::SUCCESS, "Passed", 3),
        "skipped" => (Icon::Circle, role::TEXT_3, "Skipped", 4),
        "neutral" => (Icon::Circle, role::TEXT_3, "Neutral", 4),
        "stale" => (Icon::CircleAlert, role::TEXT_2, "Stale", 2),
        _ => (Icon::CircleAlert, role::TEXT_2, "Unknown", 2),
    }
}

fn checks(checks: &PullChecks) -> Checks {
    let mut sorted: Vec<&PullCheck> = checks.items.iter().collect();
    sorted.sort_by_key(|check| outcome(&check.outcome).3);
    let count = |rank: u8| {
        sorted
            .iter()
            .filter(|check| outcome(&check.outcome).3 == rank)
            .count() as u64
    };
    let total = checks.total;
    let (failed, running, unknown, passed) = (count(0), count(1), count(2), count(3));
    let skipped = count(4);
    let whole = total == sorted.len() as u64;
    let of_total = |n: u64| format!("{n} of {}", fmt::count(total, "check", "checks"));
    let (icon, ink, mut words) = if total == 0 {
        (Icon::Circle, role::TEXT_2, "No checks".to_owned())
    } else if failed > 0 {
        (
            Icon::CircleX,
            role::DANGER,
            format!("{} failed", of_total(failed)),
        )
    } else if running > 0 {
        (
            Icon::Loader,
            role::ACCENT,
            format!("{} running", of_total(running)),
        )
    } else if unknown > 0 || !whole {
        // a part of the list cannot say that everything passed
        (
            Icon::CircleAlert,
            role::TEXT_2,
            fmt::count(total, "check", "checks"),
        )
    } else if passed == 0 {
        (
            Icon::Circle,
            role::TEXT_2,
            format!("{} skipped", fmt::count(skipped, "check", "checks")),
        )
    } else {
        (
            Icon::CircleCheck,
            role::SUCCESS,
            format!("{} passed", fmt::count(passed, "check", "checks")),
        )
    };
    if passed > 0 && skipped > 0 && failed == 0 && running == 0 && unknown == 0 && whole {
        let _ = write!(words, ", {skipped} skipped");
    }
    let rows: Vec<CheckRow> = sorted
        .iter()
        .map(|check| {
            let (icon, ink, word, _) = outcome(&check.outcome);
            CheckRow {
                icon,
                ink,
                name: check.name.clone(),
                word,
                url: check
                    .url
                    .clone()
                    .filter(|url| url.starts_with("https://") || url.starts_with("http://")),
                label: format!("{}: {word}", check.name),
            }
        })
        .collect();
    // one check is its own summary: name it in the row
    if let [only] = rows.as_slice()
        && total == 1
    {
        words = format!("{} · {}", only.name, only.word.to_lowercase());
    }
    let words_ink = if total == 0 { role::TEXT_2 } else { role::TEXT };
    Checks {
        line: Fact {
            icon,
            ink,
            words,
            words_ink,
        },
        rest: (!whole).then(|| format!("{} more on GitHub", total - rows.len() as u64)),
        rows,
    }
}

/// Whether a review says something of its own. GitHub writes a review with
/// no body and the state `COMMENTED` for a batch of inline comments: its
/// words are the file threads, which the timeline shows themselves.
fn substantive(entry: &Comment) -> bool {
    !entry.body.trim().is_empty() || entry.state.as_deref() != Some("COMMENTED")
}

/// The whole activity, oldest first: opened, commits, comments, reviews,
/// file threads, then how it ended.
#[allow(clippy::too_many_lines)] // one arm for each kind of event
fn events(
    detail: &PullConversation,
    viewer: Option<&str>,
    budget: &mut usize,
    now: i64,
) -> Vec<Event> {
    let item = &detail.item;
    let author = item.summary.author.login.as_deref();
    let who = |login: Option<&str>| -> String {
        if login.is_some() && login == viewer {
            "You".to_owned()
        } else {
            self::login(login).to_owned()
        }
    };
    let line = |icon, ink, words, stamp| Event {
        icon,
        ink,
        words,
        stamp,
        kind: Kinded::Line,
    };
    let opened = line(
        state_look("open").icon,
        role::TEXT_2,
        format!("{} opened this pull request", who(author)),
        Stamp::new(item.summary.created_at.as_deref(), now),
    );
    let mut events = Vec::new();
    if let Some(commits) = &detail.commits {
        let earlier = commits.total.saturating_sub(commits.items.len() as u64);
        if earlier > 0 {
            events.push(line(
                Icon::GitCommit,
                role::TEXT_3,
                format!(
                    "{} not shown",
                    fmt::count(earlier, "earlier commit", "earlier commits")
                ),
                Stamp::default(),
            ));
        }
        events.extend(commits.items.iter().map(|commit| {
            line(
                Icon::GitCommit,
                role::TEXT_2,
                commit.subject.clone(),
                Stamp::new(commit.committed_at.as_deref(), now),
            )
        }));
    }
    for comment in &detail.comments {
        events.push(Event {
            icon: Icon::MessageSquareText,
            ink: role::TEXT_2,
            words: format!("{} commented", who(comment.author.login.as_deref())),
            stamp: Stamp::new(comment.time(), now),
            kind: Kinded::Card(blocks(&comment.body, budget, Type::UI)),
        });
    }
    for review in detail.reviews.iter().filter(|review| substantive(review)) {
        let (icon, ink, verb) = match review.state.as_deref() {
            Some("APPROVED") => (Icon::CircleCheck, role::SUCCESS, "approved these changes"),
            Some("CHANGES_REQUESTED") => (Icon::CircleX, role::DANGER, "requested changes"),
            Some("DISMISSED") => (Icon::Circle, role::TEXT_3, "had a review dismissed"),
            _ => (Icon::MessageSquareText, role::TEXT_2, "reviewed"),
        };
        let body = blocks(&review.body, budget, Type::UI);
        events.push(Event {
            icon,
            ink,
            words: format!("{} {verb}", who(review.author.login.as_deref())),
            stamp: Stamp::new(review.time(), now),
            kind: if body.is_empty() {
                Kinded::Line
            } else {
                Kinded::Card(body)
            },
        });
    }
    events.extend(
        detail
            .threads
            .iter()
            .map(|thread| thread_event(thread, budget, now)),
    );
    // oldest first; an entry with no time stays after the one before it
    let mut last = i64::MIN;
    let mut keyed: Vec<(i64, Event)> = events
        .into_iter()
        .map(|event| {
            last = event.stamp.order().unwrap_or(last);
            (last, event)
        })
        .collect();
    keyed.sort_by_key(|(at, _)| *at);
    let mut events: Vec<Event> = std::iter::once(opened)
        .chain(keyed.into_iter().map(|(_, event)| event))
        .collect();
    let merged_by = item.merged_by.as_ref().and_then(|by| by.login.as_deref());
    match item.summary.state.as_str() {
        "merged" => events.push(line(
            Icon::GitMerge,
            role::MERGED,
            merged_by.map_or_else(
                || "This pull request was merged".to_owned(),
                |by| format!("{} merged this pull request", who(Some(by))),
            ),
            Stamp::new(item.merged_at.as_deref(), now),
        )),
        "closed" => events.push(line(
            Icon::GitPullRequestClosed,
            role::DANGER,
            "This pull request was closed".to_owned(),
            Stamp::new(item.closed_at.as_deref(), now),
        )),
        _ => {}
    }
    events
}

fn thread_event(thread: &Thread, budget: &mut usize, now: i64) -> Event {
    let status = match (thread.resolved, thread.outdated) {
        (Some(true), false) => "Resolved",
        (Some(true), true) => "Resolved · Outdated",
        (Some(false), false) => "Unresolved",
        (Some(false), true) => "Unresolved · Outdated",
        (None, false) => "Resolution unknown",
        (None, true) => "Outdated",
    };
    let anchor = thread.line.or(thread.original_line).map_or_else(
        || thread.path.clone(),
        |line| format!("{}:{line}", thread.path),
    );
    let comments: Vec<_> = thread
        .comments
        .iter()
        .map(|comment| {
            (
                login(comment.author.login.as_deref()).to_owned(),
                Stamp::new(comment.time(), now),
                blocks(&comment.body, budget, Type::UI),
            )
        })
        .collect();
    let stamp = Stamp::new(thread.comments.first().and_then(Comment::time), now);
    Event {
        icon: Icon::FileText,
        ink: role::TEXT_2,
        words: String::new(),
        stamp,
        kind: Kinded::Thread(Box::new(ThreadView {
            anchor,
            status,
            url: thread.html_url.clone(),
            comments,
        })),
    }
}

/// Thread links are offered only when they lead to this pull request.
pub(super) fn source_matches(raw: &str, expected: &str) -> bool {
    let Some((mut url, _, _, _)) = ev_protocol::github_pull_url(raw) else {
        return false;
    };
    url.set_fragment(None);
    url.set_query(None);
    url.username().is_empty()
        && url.password().is_none()
        && url.as_str().eq_ignore_ascii_case(expected)
}

impl Overview {
    /// Keeps only the thread links that lead to the pull request at `url`.
    pub(super) fn keep_links(&mut self, url: &str) {
        for event in &mut self.events {
            if let Kinded::Thread(thread) = &mut event.kind {
                thread.url.take_if(|link| !source_matches(link, url));
            }
        }
    }
}

fn card() -> Style {
    Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .radius(radius::FLOAT)
        .border(1.0, Paint::indexed(role::LINE))
}

fn line_row(gap: f32) -> Style {
    Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .align(Align::Start, Align::Center)
        .gap(gap)
}

fn section() -> Style {
    Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S12)
}

/// The rest of a row, its one label in the middle of the row's height.
fn filler() -> Style {
    Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .align(Align::Start, Align::Center)
}

/// The chip that names a state: its icon and word on its tint.
fn chip(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, look: StateLook) {
    let style = Style::row()
        .size(Sizing::FIT, Sizing::Fixed(height::SMALL))
        .padding(Edges::xy(space::S8, 0.0))
        .gap(space::S4)
        .radius(height::SMALL / 2.0)
        .fill(Paint::indexed(look.tint))
        .align(Align::Center, Align::Center);
    ui.container(Id::new("state-chip"), &style, |ui| {
        icons::declare(ui, marks, Id::new("i"), look.icon, icon::SMALL, look.ink);
        text(
            ui,
            styles,
            "status",
            look.word,
            Type::LABEL.weight(600),
            look.ink,
            false,
        );
    });
}

/// A short age that says its whole date to a screen reader.
pub(super) fn age(ui: &mut Ui, styles: &Styles, id: Id, stamp: &Stamp) {
    if stamp.short.is_empty() {
        return;
    }
    let style = Style::row().size(Sizing::FIT, Sizing::FIT);
    ui.group(id, Role::Label, &stamp.full, &style, |ui| {
        text(
            ui,
            styles,
            "short",
            &stamp.short,
            Type::LABEL,
            role::TEXT_3,
            false,
        );
    });
}

fn avatar(ui: &mut Ui, styles: &Styles, initial: &str) {
    let side = height::INLINE;
    let style = Style::row()
        .size(Sizing::Fixed(side), Sizing::Fixed(side))
        .radius(side / 2.0)
        .fill(Paint::indexed(role::FILL_2))
        .align(Align::Center, Align::Center);
    ui.container(Id::new("avatar"), &style, |ui| {
        text(
            ui,
            styles,
            "initial",
            initial,
            Type::CAPTION.weight(600),
            role::TEXT_2,
            false,
        );
    });
}

fn header(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, overview: &Overview, width: f32) {
    ui.container(Id::new("identity"), &section(), |ui| {
        ui.container(Id::new("identity-line"), &line_row(space::S8), |ui| {
            chip(ui, styles, marks, overview.look);
            text(
                ui,
                styles,
                "number",
                &overview.number,
                Type::LABEL,
                role::TEXT_2,
                false,
            );
        });
        text(
            ui,
            styles,
            "title",
            &overview.title,
            Type::DISPLAY,
            role::TEXT,
            true,
        );
        let wrap = width < BRANCHES_WRAP;
        ui.container(Id::new("meta"), &line_row(space::S8), |ui| {
            avatar(ui, styles, &overview.initial);
            text(
                ui,
                styles,
                "author",
                &overview.author,
                Type::UI.weight(600),
                role::TEXT,
                false,
            );
            age(ui, styles, Id::new("opened"), &overview.opened);
            if !wrap && overview.base.is_some() {
                text(ui, styles, "dot", "·", Type::LABEL, role::TEXT_3, false);
                branches(ui, styles, marks, overview);
            }
        });
        if wrap && overview.base.is_some() {
            ui.container(Id::new("branches"), &line_row(space::S8), |ui| {
                branches(ui, styles, marks, overview);
            });
        }
    });
}

fn branches(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, overview: &Overview) {
    let Some(base) = &overview.base else {
        return;
    };
    if let Some(head) = &overview.head {
        text(ui, styles, "head", head, Type::LABEL, role::TEXT_2, false);
        icons::declare(
            ui,
            marks,
            Id::new("into"),
            Icon::ArrowRight,
            icon::SMALL,
            role::TEXT_3,
        );
    }
    text(ui, styles, "base", base, Type::LABEL, role::TEXT_2, false);
}

/// The height of a row of the card, and the least of the reviews' row.
const FACT_ROW: f32 = height::LIST + space::S8;

/// The padding of one row of the card.
fn fact_row() -> Style {
    Style::row()
        .size(Sizing::GROW, Sizing::Fixed(FACT_ROW))
        .padding(Edges::xy(space::S12, 0.0))
        .gap(space::S8)
        .align(Align::Start, Align::Center)
}

fn divider(ui: &mut Ui, id: &str) {
    let inset = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(space::S12, 0.0));
    ui.container(Id::new(id), &inset, |ui| rule(ui, "line", false));
}

fn fact(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, fact: &Fact, wrap: bool) {
    icons::declare(ui, marks, Id::new("i"), fact.icon, icon::ROW, fact.ink);
    ui.container(Id::new("words"), &filler(), |ui| {
        text(
            ui,
            styles,
            "text",
            &fact.words,
            Type::UI,
            fact.words_ink,
            wrap,
        );
    });
}

/// The read only card: reviews, checks and labels, each only when known.
fn facts(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    overview: &Overview,
    folds: &mut Folds,
) {
    // most pull requests have no label, and that asks nothing of anyone
    let labels = overview.labels.as_ref().filter(|l| !l.names.is_empty());
    if overview.reviews.is_none() && overview.checks.is_none() && labels.is_none() {
        return;
    }
    ui.container(Id::new("facts"), &card(), |ui| {
        if let Some(reviews) = &overview.reviews {
            // the names of many reviewers take more than a line
            let row = fact_row()
                .size(
                    Sizing::GROW,
                    Sizing::Fit {
                        min: FACT_ROW,
                        max: f32::MAX,
                    },
                )
                .padding(Edges::xy(space::S12, space::S8));
            ui.container(Id::new("reviews"), &row, |ui| {
                fact(ui, styles, marks, reviews, true);
            });
        }
        if let Some(checks) = &overview.checks {
            if overview.reviews.is_some() {
                divider(ui, "above-checks");
            }
            check_rows(ui, styles, marks, checks, folds);
        }
        if let Some(labels) = labels {
            if overview.reviews.is_some() || overview.checks.is_some() {
                divider(ui, "above-labels");
            }
            ui.container(Id::new("labels"), &fact_row(), |ui| {
                let ink = role::TEXT;
                icons::declare(ui, marks, Id::new("i"), Icon::Tag, icon::ROW, role::TEXT_2);
                for (index, name) in labels.names.iter().enumerate() {
                    let tag = Style::row()
                        .size(Sizing::FIT, Sizing::Fixed(height::INLINE))
                        .padding(Edges::xy(space::S8, 0.0))
                        .radius(height::INLINE / 2.0)
                        .fill(Paint::indexed(role::FILL_1))
                        .align(Align::Center, Align::Center);
                    ui.container(Id::new("label").with(index as u64), &tag, |ui| {
                        text(ui, styles, "name", name, Type::LABEL, ink, false);
                    });
                }
                if let Some(more) = &labels.more {
                    text(ui, styles, "more", more, Type::LABEL, role::TEXT_2, false);
                }
            });
        }
    });
}

/// A row of the card that can be pressed: the fill follows the pointer.
fn pressable(ui: &Ui, id: Id, style: Style) -> Style {
    if ui.hovered() == Some(ui.scoped(id)) {
        style.fill(Paint::indexed(role::FILL_1))
    } else {
        style
    }
}

#[allow(clippy::too_many_lines)] // one row, read top to bottom
fn check_rows(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    checks: &Checks,
    folds: &mut Folds,
) {
    let id = Id::new("checks");
    let single = checks.rows.len() == 1 && checks.rest.is_none();
    let url = checks.rows.first().and_then(|row| row.url.as_deref());
    let opens = !checks.rows.is_empty() && (!single || url.is_some());
    let style = fact_row().radius(radius::CONTROL);
    if !opens {
        ui.container(id, &style, |ui| {
            fact(ui, styles, marks, &checks.line, false);
        });
        return;
    }
    let style = pressable(ui, id, style);
    let mark = if single {
        Icon::ExternalLink
    } else if folds.checks_open {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    let clicked = ui
        .control(id, Role::Button, &checks.line.words, &style, |ui, _| {
            fact(ui, styles, marks, &checks.line, false);
            icons::declare(ui, marks, Id::new("open"), mark, icon::SMALL, role::TEXT_2);
        })
        .clicked();
    if single {
        if clicked && let Some(url) = url {
            crate::app::open_url(url);
        }
        return;
    }
    if clicked {
        folds.checks_open = !folds.checks_open;
        ui.request_frame();
    }
    // what was on screen when the click landed stays for this frame
    if !(folds.checks_open ^ clicked) {
        return;
    }
    for (index, row) in checks.rows.iter().enumerate() {
        let id = Id::new("check").with(index as u64);
        let style = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
            .padding(Edges {
                left: space::S12 + space::S24,
                right: space::S12,
                top: 0.0,
                bottom: 0.0,
            })
            .gap(space::S8)
            .radius(radius::CONTROL)
            .align(Align::Start, Align::Center);
        let body = |ui: &mut Ui, marks: &mut Vec<Mark>| {
            icons::declare(ui, marks, Id::new("i"), row.icon, icon::SMALL, row.ink);
            ui.container(Id::new("words"), &filler(), |ui| {
                text(
                    ui,
                    styles,
                    "name",
                    &row.name,
                    Type::LABEL,
                    role::TEXT,
                    false,
                );
            });
            text(
                ui,
                styles,
                "word",
                row.word,
                Type::LABEL,
                role::TEXT_2,
                false,
            );
            if row.url.is_none() {
                // the words stay in one column with or without a link
                ui.container(
                    Id::new("open"),
                    &Style::row().size(Sizing::Fixed(icon::SMALL), Sizing::Fixed(icon::SMALL)),
                    |_| {},
                );
            } else {
                icons::declare(
                    ui,
                    marks,
                    Id::new("open"),
                    Icon::ExternalLink,
                    icon::SMALL,
                    role::TEXT_3,
                );
            }
        };
        if let Some(url) = &row.url {
            let style = pressable(ui, id, style);
            if ui
                .control(id, Role::Button, &row.label, &style, |ui, _| {
                    body(ui, marks);
                })
                .clicked()
            {
                crate::app::open_url(url);
            }
        } else {
            ui.group(id, Role::Label, &row.label, &style, |ui| body(ui, marks));
        }
    }
    if let Some(rest) = &checks.rest {
        ui.container(Id::new("rest"), &fact_row(), |ui| {
            text(ui, styles, "text", rest, Type::LABEL, role::TEXT_2, false);
        });
    }
    // the last row's fill ends above the card's next line
    ui.spacer(Sizing::GROW, Sizing::Fixed(space::S4));
}

/// A section's heading that opens and closes it. Returns whether it was
/// clicked.
fn disclosure(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    id: Id,
    title: &str,
    name: &str,
    closed: bool,
) -> bool {
    let style = Style::row()
        .size(Sizing::FIT, Sizing::Fixed(height::CONTROL))
        .gap(space::S8)
        .radius(radius::CONTROL)
        .align(Align::Start, Align::Center);
    let chevron = if closed {
        Icon::ChevronRight
    } else {
        Icon::ChevronDown
    };
    ui.control(id, Role::Button, name, &style, |ui, _| {
        icons::declare(ui, marks, Id::new("i"), chevron, icon::SMALL, role::TEXT_2);
        text(
            ui,
            styles,
            "title",
            title,
            Type::UI.weight(600),
            role::TEXT,
            false,
        );
    })
    .clicked()
}

fn description(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    overview: &Overview,
    folds: &mut Folds,
) {
    ui.container(Id::new("description"), &section(), |ui| {
        let closed = folds.description_closed;
        let name = if closed {
            "Show description"
        } else {
            "Hide description"
        };
        if disclosure(
            ui,
            styles,
            marks,
            Id::new("description-disclosure"),
            "Description",
            name,
            closed,
        ) {
            folds.description_closed = !closed;
            ui.request_frame();
        }
        if closed {
            return;
        }
        let more = folds.description_more;
        // one frame behind: the blocks' places are the last layout's
        let mut found = None;
        ui.scope(Id::new("cut"), |ui| {
            ui.scope(Id::new("whole"), |ui| {
                found = cut_at(ui, &overview.description);
            });
        });
        // nothing is laid out on the first frame: ask for one that measures
        if found.is_none() {
            ui.request_frame();
        }
        let limit = match found {
            _ if more => f32::INFINITY,
            Some((at, true)) => at,
            _ => DESCRIPTION_CUT,
        };
        if let Some((_, long)) = found
            && long != folds.description_long
        {
            folds.description_long = long;
            ui.request_frame();
        }
        let cut = Style::column()
            .size(Sizing::GROW, Sizing::fit(0.0, limit))
            .clip();
        ui.container(Id::new("cut"), &cut, |ui| {
            let whole = Style::column()
                .size(Sizing::GROW, Sizing::FIT)
                .gap(space::S12);
            ui.container(Id::new("whole"), &whole, |ui| {
                prose(ui, styles, &overview.description);
            });
        });
        if folds.description_long {
            let label = if more { "View less" } else { "View more" };
            let chevron = if more {
                Icon::ChevronUp
            } else {
                Icon::ChevronDown
            };
            if button(
                ui,
                styles,
                Some(marks),
                Id::new("view-more"),
                Button::new(Kind::Ghost, label)
                    .flush(true)
                    .icon_after(chevron)
                    .small_icon(),
            ) {
                folds.description_more = !more;
                ui.request_frame();
            }
        }
    });
}

/// One entry of the timeline: its icon on the rail, then what it says.
fn event(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, event: &Event, last: bool) {
    let row = Style::row().size(Sizing::GROW, Sizing::FIT).gap(space::S12);
    ui.container(Id::new("row"), &row, |ui| {
        // a card's first line sits a padding lower than a bare line
        let drop = if matches!(event.kind, Kinded::Line) {
            0.0
        } else {
            space::S8
        };
        let rail = Style::column()
            .size(Sizing::Fixed(icon::ROW), Sizing::GROW)
            .padding(Edges {
                left: 0.0,
                right: 0.0,
                top: drop + 1.0,
                bottom: 0.0,
            })
            .gap(space::S4)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("rail"), &rail, |ui| {
            icons::declare(ui, marks, Id::new("i"), event.icon, icon::ROW, event.ink);
            if !last {
                ui.container(
                    Id::new("line"),
                    &Style::row()
                        .size(Sizing::Fixed(1.0), Sizing::GROW)
                        .fill(Paint::indexed(role::LINE)),
                    |_| {},
                );
            }
        });
        let body = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges {
                left: 0.0,
                right: 0.0,
                top: 0.0,
                bottom: if last { 0.0 } else { space::S16 },
            });
        ui.container(Id::new("body"), &body, |ui| match &event.kind {
            Kinded::Line => {
                ui.container(Id::new("line"), &line_row(space::S8), |ui| {
                    text(
                        ui,
                        styles,
                        "words",
                        &event.words,
                        Type::UI,
                        role::TEXT,
                        false,
                    );
                    age(ui, styles, Id::new("age"), &event.stamp);
                });
            }
            Kinded::Card(body) => {
                let inner = card()
                    .padding(Edges::xy(space::S12, space::S8))
                    .gap(space::S8);
                ui.container(Id::new("card"), &inner, |ui| {
                    ui.container(Id::new("head"), &line_row(space::S8), |ui| {
                        text(
                            ui,
                            styles,
                            "words",
                            &event.words,
                            Type::UI.weight(600),
                            role::TEXT,
                            false,
                        );
                        age(ui, styles, Id::new("age"), &event.stamp);
                    });
                    prose(ui, styles, body);
                });
            }
            Kinded::Thread(thread) => thread_card(ui, styles, marks, thread),
        });
    });
}

fn thread_card(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, thread: &ThreadView) {
    ui.container(Id::new("card"), &card(), |ui| {
        let head = line_row(space::S8)
            .height(Sizing::Fixed(height::CONTROL + space::S8))
            .padding(Edges {
                left: space::S12,
                right: if thread.url.is_some() {
                    space::S4
                } else {
                    space::S12
                },
                top: 0.0,
                bottom: 0.0,
            });
        ui.container(Id::new("head"), &head, |ui| {
            ui.container(Id::new("anchor"), &filler(), |ui| {
                text(
                    ui,
                    styles,
                    "path",
                    &thread.anchor,
                    Type::MONO,
                    role::TEXT,
                    false,
                );
            });
            text(
                ui,
                styles,
                "status",
                thread.status,
                Type::LABEL,
                role::TEXT_2,
                false,
            );
            if let Some(url) = &thread.url
                && icon_button(
                    ui,
                    marks,
                    Id::new("source"),
                    "Open on GitHub",
                    Icon::ExternalLink,
                    crate::chrome::controls::IconButton::CONTROL,
                )
            {
                crate::app::open_url(url);
            }
        });
        rule(ui, "edge", false);
        let words = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(space::S12, space::S8))
            .gap(space::S12);
        ui.container(Id::new("comments"), &words, |ui| {
            for (index, (author, stamp, body)) in thread.comments.iter().enumerate() {
                let style = Style::column()
                    .size(Sizing::GROW, Sizing::FIT)
                    .padding(Edges {
                        left: if index == 0 { 0.0 } else { space::S16 },
                        right: 0.0,
                        top: 0.0,
                        bottom: 0.0,
                    })
                    .gap(space::S4);
                ui.container(Id::new("comment").with(index as u64), &style, |ui| {
                    ui.container(Id::new("head"), &line_row(space::S8), |ui| {
                        text(
                            ui,
                            styles,
                            "author",
                            author,
                            Type::UI.weight(600),
                            role::TEXT,
                            false,
                        );
                        age(ui, styles, Id::new("age"), stamp);
                    });
                    prose(ui, styles, body);
                });
            }
        });
    });
}

/// The Summary's column: identity, facts, description and activity.
pub(super) fn show(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    overview: &Overview,
    folds: &mut Folds,
    width: f32,
) {
    header(ui, styles, marks, overview, width);
    facts(ui, styles, marks, overview, folds);
    description(ui, styles, marks, overview, folds);
    ui.container(Id::new("activity"), &section(), |ui| {
        let closed = folds.activity_closed;
        let name = if closed {
            "Show activity"
        } else {
            "Hide activity"
        };
        if disclosure(
            ui,
            styles,
            marks,
            Id::new("activity-disclosure"),
            "Activity",
            name,
            closed,
        ) {
            folds.activity_closed = !closed;
            ui.request_frame();
        }
        if closed {
            return;
        }
        if overview.incomplete {
            text(
                ui,
                styles,
                "partial",
                "The server returned only part of this conversation.",
                Type::LABEL,
                role::TEXT_2,
                true,
            );
        }
        let timeline = Style::column().size(Sizing::GROW, Sizing::FIT);
        ui.container(Id::new("timeline"), &timeline, |ui| {
            for (index, entry) in overview.events.iter().enumerate() {
                ui.scope(Id::new("event").with(index as u64), |ui| {
                    event(ui, styles, marks, entry, index + 1 == overview.events.len());
                });
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conversation(extra: &serde_json::Value) -> PullConversation {
        let mut value = serde_json::json!({
            "repository": "example/ev",
            "item": {
                "number": 42,
                "title": "Keep the route",
                "state": "open",
                "author": {"login": "maya"},
                "body": "The description.",
                "created_at": "2026-10-18T10:00:00Z",
            },
            "comments": [{"author": {"login": "eli"}, "body": "A note.",
                          "created_at": "2026-10-18T12:00:00Z"}],
            "reviews": [
                {"author": {"login": "riley"}, "state": "COMMENTED", "body": "",
                 "submitted_at": "2026-10-18T13:00:00Z"},
                {"author": {"login": "sam"}, "state": "CHANGES_REQUESTED", "body": "",
                 "submitted_at": "2026-10-18T11:00:00Z"},
            ],
            "threads": [],
            "complete": true,
        });
        for (key, field) in extra.as_object().expect("fields") {
            if key == "item" {
                for (key, field) in field.as_object().expect("item fields") {
                    value["item"][key] = field.clone();
                }
            } else {
                value[key] = field.clone();
            }
        }
        serde_json::from_value(value).expect("a conversation")
    }

    fn words(extra: &serde_json::Value) -> Overview {
        Overview::new(&conversation(extra), 1_792_000_000_000)
    }

    fn check_line(items: &[&str], total: usize) -> String {
        let items: Vec<_> = items
            .iter()
            .map(|outcome| serde_json::json!({"name": "ci", "outcome": outcome}))
            .collect();
        words(&serde_json::json!({"checks": {"total": total, "items": items}}))
            .checks
            .expect("known checks")
            .line
            .words
    }

    #[test]
    fn a_side_that_changed_no_lines_is_not_counted() {
        let totals = |added: u64, removed: u64| {
            let item = serde_json::json!({"additions": added, "deletions": removed});
            words(&serde_json::json!({"item": item})).totals.unwrap()
        };
        assert_eq!(totals(24, 3), ("+24".into(), "−3".into()));
        assert_eq!(totals(24, 0), ("+24".into(), String::new()));
        assert_eq!(totals(0, 3), (String::new(), "−3".into()));
    }

    #[test]
    fn checks_are_summed_in_one_line_and_never_claimed_when_unknown() {
        assert!(words(&serde_json::json!({})).checks.is_none());
        assert_eq!(check_line(&[], 0), "No checks");
        assert_eq!(check_line(&["passed", "passed"], 2), "2 checks passed");
        assert_eq!(
            check_line(&["passed", "failed", "pending"], 3),
            "1 of 3 checks failed"
        );
        assert_eq!(
            check_line(&["passed", "pending"], 2),
            "1 of 2 checks running"
        );
        assert_eq!(
            check_line(&["passed", "skipped"], 2),
            "1 check passed, 1 skipped"
        );
        assert_eq!(check_line(&["passed"], 1), "ci · passed");
        assert_eq!(
            check_line(&["passed", "passed"], 140),
            "140 checks",
            "an unread rest cannot be called passed"
        );
    }

    #[test]
    fn the_reviews_row_keeps_the_latest_verdict_and_says_nothing_it_does_not_know() {
        let line = |extra| words(&extra).reviews.map(|fact| fact.words);
        assert_eq!(
            line(serde_json::json!({})).as_deref(),
            Some("Changes requested by sam")
        );
        assert_eq!(
            line(serde_json::json!({"item": {"requested_reviewers": ["sam"]}})).as_deref(),
            Some("Review requested from sam")
        );
        assert_eq!(
            line(serde_json::json!({"reviews": []})),
            None,
            "an older server does not say who is asked"
        );
        assert_eq!(
            line(serde_json::json!({"reviews": [], "item": {"requested_reviewers": []}}))
                .as_deref(),
            Some("No reviews")
        );
        assert_eq!(
            line(serde_json::json!({
                "reviews": [], "complete": false, "item": {"requested_reviewers": []}
            })),
            None
        );
    }

    #[test]
    fn the_timeline_reads_oldest_first_and_skips_bodyless_wrappers() {
        let overview = words(&serde_json::json!({
            "viewer": {"login": "maya"},
            "commits": {"total": 3, "items": [
                {"sha": "a", "subject": "first change", "committed_at": "2026-10-18T09:00:00Z"},
            ]},
            "item": {"state": "merged", "merged_by": {"login": "sam"},
                     "merged_at": "2026-10-19T09:00:00Z"},
        }));
        let lines: Vec<_> = overview
            .events
            .iter()
            .map(|event| event.words.as_str())
            .collect();
        assert_eq!(
            lines,
            [
                "You opened this pull request",
                "2 earlier commits not shown",
                "first change",
                "sam requested changes",
                "eli commented",
                "sam merged this pull request",
            ]
        );
    }

    #[test]
    fn an_age_is_short_and_keeps_the_whole_date() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-10-18T10:12:30Z")
            .expect("a time")
            .timestamp_millis();
        let stamp = Stamp::new(Some("2026-10-18T10:00:00Z"), now);
        assert_eq!(stamp.short, "12m");
        assert!(stamp.full.starts_with("Oct 18, 2026 at "), "{}", stamp.full);
        assert_eq!(Stamp::new(Some("yesterday"), now).short, "");
    }

    #[test]
    fn a_template_comment_is_not_part_of_the_words() {
        let words = |body: &str| -> Vec<String> {
            blocks(body, &mut PROSE_BUDGET.clone(), Type::UI)
                .iter()
                .filter_map(|block| match block {
                    Block::Words(words) => Some(words.text.to_string()),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(
            words("<!-- Say why.\n\nThen how. -->\n\nIt was slow.\n"),
            ["It was slow."]
        );
        assert_eq!(words("<!-- Say why. -->\n"), [] as [&str; 0]);
        assert_eq!(
            words("<details>\n<summary>Full log</summary>\n\nline\n\n</details>"),
            ["Full log", "line"]
        );
    }

    #[test]
    fn a_styled_block_keeps_the_marks_the_parser_makes() {
        let mut budget = PROSE_BUDGET;
        let body = blocks(
            "The `select` check reads [the route](https://example.com).",
            &mut budget,
            Type::UI,
        );
        let [Block::Words(words)] = body.as_slice() else {
            panic!("one paragraph");
        };
        assert_eq!(&*words.text, "The select check reads the route.");
        assert!(words.spans.iter().any(|span| span.has(SpanStyle::CODE)));
        assert!(words.spans.iter().any(|span| span.has(SpanStyle::LINK)));
    }
}
