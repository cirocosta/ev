//! A review of anything in a session: comments anchored to a diff line or
//! range, a part of an answer, a prompt, a tool call, a test, a plan step,
//! or a question. Comments are a draft until the reader sends them as one
//! input; the server keeps the sent ones in that input, so every viewer
//! shows them at their anchors.
//!
//! An anchor names its place by ids that every viewer of the log agrees
//! on, a turn's or a tool call's, as a locator such as `diff:CALL:3-5`.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use ev_protocol::{
    COMMENT_DIFF, COMMENT_PLAN, COMMENT_PROMPT, COMMENT_QUESTION, COMMENT_TEST, COMMENT_TEXT,
    COMMENT_TOOL, Comment, Entry, Item, Transcript,
};
use serde::{Deserialize, Serialize};

use crate::markdown::{self, Block};

/// The part of an item an anchor is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Part {
    /// The whole item: a prompt, a call, a question.
    Whole,
    /// A line of a call's diff; a range ends at it.
    Line(usize),
    /// A block of an answer, or an item of a list block.
    Block(usize, Option<usize>),
    /// A file of a test run, or a case of it.
    Test(usize, Option<usize>),
    /// A step of the turn's plan.
    Step(usize),
}

/// Where a comment shows: an item of the transcript, by entry and item,
/// and the part of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Spot {
    pub entry: usize,
    pub item: usize,
    pub part: Part,
}

/// The row of the transcript list that holds a spot: an item's row
/// holds its blocks and plan steps; a diff line and a test have rows of
/// their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RowPart {
    Item,
    Line(usize),
    Test(usize, Option<usize>),
}

impl Spot {
    pub fn row(self) -> (usize, usize, RowPart) {
        let part = match self.part {
            Part::Whole | Part::Block(..) | Part::Step(_) => RowPart::Item,
            Part::Line(line) => RowPart::Line(line),
            Part::Test(file, case) => RowPart::Test(file, case),
        };
        (self.entry, self.item, part)
    }
}

/// The ids of turns and calls, so that anchors find their items.
#[derive(Default)]
pub struct Index {
    /// Each turn's entry, and the items in it that anchors do not count:
    /// none in most turns, so nothing is allocated for them.
    turns: HashMap<String, (usize, Vec<usize>)>,
    calls: HashMap<String, (usize, usize)>,
}

impl Index {
    pub fn new(t: &Transcript) -> Self {
        let mut index = Self::default();
        for (entry, e) in t.entries.iter().enumerate() {
            let Entry::Turn(turn) = e else { continue };
            let mut skipped = Vec::new();
            for (item, i) in turn.items.iter().enumerate() {
                if !review_item(i) {
                    skipped.push(item);
                }
                if let Item::Tool(tool) = i {
                    index.calls.insert(tool.call.id.clone(), (entry, item));
                }
            }
            index.turns.insert(turn.id.clone(), (entry, skipped));
        }
        index
    }
}

// new presentation notes must not renumber persisted review targets.
fn review_item(item: &Item) -> bool {
    !matches!(item, Item::Note(ev_protocol::Note::ModeTransition { .. }))
}

fn number(text: &str) -> Option<usize> {
    text.parse().ok()
}

/// A sub-index such as the `2` of `3.2`.
fn sub(text: &str) -> Option<(usize, Option<usize>)> {
    match text.split_once('.') {
        Some((a, b)) => Some((number(a)?, Some(number(b)?))),
        None => Some((number(text)?, None)),
    }
}

/// The entry of spots on a file's net diff, which the Changes view shows
/// rather than the transcript.
pub const NET: usize = usize::MAX;

/// The item of a file's net diff spots, from its path.
pub fn path_key(path: &str) -> usize {
    let mut hasher = std::hash::DefaultHasher::new();
    path.hash(&mut hasher);
    #[allow(clippy::cast_possible_truncation)] // a key, not a count
    let key = hasher.finish() as usize;
    key
}

/// The path and range of an anchor on a file's net diff,
/// `net:PATH:3-5`.
pub fn net_anchor(anchor: &str) -> Option<(&str, usize, usize)> {
    let rest = anchor.strip_prefix("net:")?;
    let (path, range) = rest.rsplit_once(':')?;
    let (a, b) = lines(range)?;
    Some((path, a, b))
}

/// The first and last line of a range, `3-5`, or of one line, `4`.
fn lines(range: &str) -> Option<(usize, usize)> {
    let (a, b) = range.split_once('-').unwrap_or((range, range));
    Some((number(a)?, number(b)?))
}

/// Where an anchor shows, and the first line of a diff range.
pub fn resolve(index: &Index, anchor: &str) -> Option<(Spot, Option<usize>)> {
    if let Some((path, a, b)) = net_anchor(anchor) {
        let spot = Spot {
            entry: NET,
            item: path_key(path),
            part: Part::Line(b),
        };
        return Some((spot, Some(a)));
    }
    let mut parts = anchor.splitn(4, ':');
    let kind = parts.next()?;
    let id = parts.next()?;
    let rest: Vec<&str> = parts.collect();
    let call = || index.calls.get(id).copied();
    let turn = |ordinal: &str| {
        let (entry, skipped) = index.turns.get(id)?;
        // the ordinal counts the items before it that anchors count.
        let mut item = number(ordinal)?;
        for skipped in skipped {
            if *skipped <= item {
                item += 1;
            }
        }
        Some((*entry, item))
    };
    let spot = |(entry, item), part| Spot { entry, item, part };
    match (kind, rest.as_slice()) {
        ("diff", [range]) => {
            let (a, b) = lines(range)?;
            Some((spot(call()?, Part::Line(b)), Some(a)))
        }
        ("tool", []) => Some((spot(call()?, Part::Whole), None)),
        ("test", [file]) => {
            let (file, case) = sub(file)?;
            Some((spot(call()?, Part::Test(file, case)), None))
        }
        ("text", [item, block]) => {
            let (block, list) = sub(block)?;
            Some((spot(turn(item)?, Part::Block(block, list)), None))
        }
        ("prompt" | "question", [item]) => Some((spot(turn(item)?, Part::Whole), None)),
        ("plan", [item, step]) => Some((spot(turn(item)?, Part::Step(number(step)?)), None)),
        _ => None,
    }
}

/// The locator of a spot, from the ids of its turn and call.
pub fn locator(t: &Transcript, spot: Spot, from: Option<usize>) -> Option<String> {
    let Some(Entry::Turn(turn)) = t.entries.get(spot.entry) else {
        return None;
    };
    let call = || match turn.items.get(spot.item) {
        Some(Item::Tool(tool)) => Some(tool.call.id.clone()),
        _ => None,
    };
    let at = |list: Option<usize>| list.map_or(String::new(), |l| format!(".{l}"));
    let ordinal = || {
        if !review_item(turn.items.get(spot.item)?) {
            return None;
        }
        Some(
            turn.items[..spot.item]
                .iter()
                .filter(|item| review_item(item))
                .count(),
        )
    };
    Some(match spot.part {
        Part::Line(end) => format!("diff:{}:{}-{end}", call()?, from.unwrap_or(end)),
        Part::Test(file, case) => format!("test:{}:{file}{}", call()?, at(case)),
        Part::Block(block, list) => format!("text:{}:{}:{block}{}", turn.id, ordinal()?, at(list)),
        Part::Step(step) => format!("plan:{}:{}:{step}", turn.id, ordinal()?),
        Part::Whole => match turn.items.get(spot.item)? {
            Item::Tool(tool) => format!("tool:{}", tool.call.id),
            Item::User { .. } => format!("prompt:{}:{}", turn.id, ordinal()?),
            Item::Question { .. } => format!("question:{}:{}", turn.id, ordinal()?),
            _ => return None,
        },
    })
}

/// The comment kind of a spot.
pub fn kind(t: &Transcript, spot: Spot) -> &'static str {
    match spot.part {
        Part::Line(_) => COMMENT_DIFF,
        Part::Block(..) => COMMENT_TEXT,
        Part::Test(..) => COMMENT_TEST,
        Part::Step(_) => COMMENT_PLAN,
        Part::Whole => match t.entries.get(spot.entry) {
            Some(Entry::Turn(turn)) => match turn.items.get(spot.item) {
                Some(Item::User { .. }) => COMMENT_PROMPT,
                Some(Item::Question { .. }) => COMMENT_QUESTION,
                _ => COMMENT_TOOL,
            },
            _ => COMMENT_TOOL,
        },
    }
}

/// Whether a comment waits to be sent, or went with an input.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum State {
    /// A draft, by its place in the drafts.
    Draft(usize),
    /// Sent with the input of this id.
    Sent(String),
}

/// A comment at its spot.
pub struct Placed {
    pub comment: Comment,
    /// The comment's Markdown, parsed here so that a card's draw does not.
    pub blocks: Vec<Block>,
    pub state: State,
    /// The first line of a diff range.
    pub from: Option<usize>,
}

/// The comments of a session at their spots, built when the transcript or
/// the drafts change.
#[derive(Default)]
pub struct Placement {
    pub at: HashMap<Spot, Vec<Placed>>,
    /// What each row shows of comments, so that only rows that gain or
    /// lose a card are measured again.
    rows: HashMap<(usize, usize, RowPart), u64>,
    /// The diff ranges of each call, as the first and last line.
    pub ranges: HashMap<(usize, usize), Vec<(usize, usize)>>,
}

impl Placement {
    pub fn new(t: &Transcript, drafts: &[Comment]) -> Self {
        let mut placement = Self::default();
        if drafts.is_empty() && t.reviews.is_empty() {
            return placement;
        }
        let index = Index::new(t);
        let sent = t.reviews.iter().flat_map(|(input, review)| {
            review
                .comments
                .iter()
                .map(move |c| (c, State::Sent(input.clone())))
        });
        let drafted = drafts.iter().enumerate().map(|(i, c)| (c, State::Draft(i)));
        for (comment, state) in sent.chain(drafted) {
            let Some((spot, from)) = resolve(&index, &comment.anchor) else {
                continue;
            };
            if let (Part::Line(end), Some(start)) = (spot.part, from) {
                placement
                    .ranges
                    .entry((spot.entry, spot.item))
                    .or_default()
                    .push((start, end));
            }
            placement.at.entry(spot).or_default().push(Placed {
                comment: comment.clone(),
                blocks: markdown::parse(&comment.comment),
                state,
                from,
            });
        }
        for (spot, placed) in &placement.at {
            let mut hasher = std::hash::DefaultHasher::new();
            for p in placed {
                (&p.comment, &p.state, p.from).hash(&mut hasher);
            }
            spot.hash(&mut hasher);
            let slot = placement.rows.entry(spot.row()).or_default();
            *slot ^= hasher.finish();
        }
        placement
    }

    /// Whether no row shows a comment.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The shape comments give a row; zero when it has none.
    pub fn row_shape(&self, row: (usize, usize, RowPart)) -> u64 {
        self.rows.get(&row).copied().unwrap_or(0)
    }

    pub fn get(&self, spot: Spot) -> &[Placed] {
        self.at.get(&spot).map_or(&[], Vec::as_slice)
    }

    /// Whether line `line` of a call's diff is in a commented range.
    pub fn in_range(&self, entry: usize, item: usize, line: usize) -> bool {
        self.ranges
            .get(&(entry, item))
            .is_some_and(|r| r.iter().any(|(a, b)| (*a..=*b).contains(&line)))
    }
}

/// The draft comments of one session, kept beside the viewer's other
/// state so that they survive a restart.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Drafts {
    pub comments: Vec<Comment>,
    #[serde(skip)]
    path: Option<PathBuf>,
}

impl Drafts {
    /// The drafts of a session in `$EV_STATE/view-reviews`, or none.
    pub fn load(machine: &str, session: &str) -> Self {
        let name = format!("{}-{session}.json", file_name(machine));
        let path = crate::record::path(Path::new("view-reviews").join(name));
        Self::load_from(path)
    }

    pub fn load_from(path: Option<PathBuf>) -> Self {
        let mut drafts: Drafts = crate::record::load(path.as_deref()).unwrap_or_default();
        drafts.path = path;
        drafts
    }

    /// What to write and where; no drafts removes the file.
    pub fn snapshot(&self) -> Option<(PathBuf, Option<Vec<u8>>)> {
        let path = self.path.clone()?;
        if self.comments.is_empty() {
            return Some((path, None));
        }
        Some((path, serde_json::to_vec(self).ok()))
    }
}

/// Writes a snapshot of drafts; a failure only loses drafts on restart.
pub fn save((path, bytes): (PathBuf, Option<Vec<u8>>)) {
    match bytes {
        Some(bytes) => crate::record::save((path, bytes)),
        None => {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// A machine name safe in a file name.
fn file_name(machine: &str) -> String {
    machine
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Text cut to `limit` characters, with `...` when cut.
pub fn short(text: &str, limit: usize) -> String {
    let text = text.trim();
    match text.char_indices().nth(limit) {
        Some((at, _)) => format!("{}...", text[..at].trim_end()),
        None => text.to_string(),
    }
}

/// How many comments, in words.
pub fn count(n: usize) -> String {
    crate::tools::plural(n, "comment", "comments")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transcript() -> Transcript {
        Transcript::from_events(&crate::session::diff_events(2, 1))
    }

    #[test]
    fn mode_separators_preserve_pre_upgrade_review_anchors() {
        use serde_json::json;
        let events: Vec<ev_protocol::Event> = [
            json!({"type":"session","session":{"id":"s","cwd":"/synthetic"}}),
            json!({"type":"turn.start","turn_start":{"id":"t"}}),
            json!({"type":"message","message":{"role":"assistant","text":"Answer A"}}),
            json!({"type":"goal","goal":{"action":"set","id":"g","objective":"Scope"}}),
            json!({"type":"message","message":{"role":"assistant","text":"Answer B"}}),
            json!({"type":"message","message":{"role":"assistant","text":"Answer C"}}),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, mut value)| {
            value["seq"] = serde_json::json!(i + 1);
            value["time"] = serde_json::json!("2026-11-08T12:00:00Z");
            serde_json::from_value(value).unwrap()
        })
        .collect();
        let transcript = Transcript::from_events(&events);
        let index = Index::new(&transcript);
        let (spot, _) = resolve(&index, "text:t:2:0").unwrap();
        assert!(
            matches!(transcript.item(spot.entry, spot.item), Some(Item::Assistant { text, .. }) if text == "Answer C")
        );
        assert_eq!(
            locator(&transcript, spot, None).as_deref(),
            Some("text:t:2:0")
        );
        for (anchor, part) in [
            ("prompt:t:2", Part::Whole),
            ("question:t:2", Part::Whole),
            ("plan:t:2:4", Part::Step(4)),
        ] {
            assert_eq!(resolve(&index, anchor), Some((Spot { part, ..spot }, None)));
        }
        let drafts = [Comment {
            kind: COMMENT_TEXT.into(),
            anchor: "text:t:2:0".into(),
            quote: "Answer C".into(),
            comment: "Keep C's context".into(),
            ..Default::default()
        }];
        let placement = Placement::new(&transcript, &drafts);
        assert_eq!(placement.at[&spot][0].comment.comment, "Keep C's context");
        let mut sent = transcript.clone();
        sent.reviews.push((
            "sent".into(),
            ev_protocol::Review {
                comments: drafts.to_vec(),
                ..Default::default()
            },
        ));
        let placement = Placement::new(&sent, &[]);
        assert_eq!(placement.at[&spot][0].comment, drafts[0]);
        assert_eq!(placement.at[&spot][0].state, State::Sent("sent".into()));
    }

    #[test]
    fn locators_find_their_spots_again() {
        let t = transcript();
        let index = Index::new(&t);
        let Some(Entry::Turn(turn)) = t.entries.iter().find(|e| matches!(e, Entry::Turn(_))) else {
            panic!("no turn");
        };
        let entry = t
            .entries
            .iter()
            .position(|e| matches!(e, Entry::Turn(_)))
            .unwrap();
        let call = turn
            .items
            .iter()
            .position(|i| matches!(i, Item::Tool(_)))
            .unwrap();
        let answer = turn
            .items
            .iter()
            .position(|i| matches!(i, Item::Assistant { .. }))
            .unwrap();
        let mut shifted = t.clone();
        let Entry::Turn(shifted_turn) = &mut shifted.entries[entry] else {
            panic!("turn");
        };
        shifted_turn.items.insert(
            0,
            Item::Note(ev_protocol::Note::ModeTransition {
                time: ev_protocol::Time::default(),
                transition: ev_protocol::ModeTransition::GoalStarted,
            }),
        );
        let shifted_index = Index::new(&shifted);
        for (item, part, from) in [
            (call, Part::Line(7), Some(3)),
            (call, Part::Whole, None),
            (call, Part::Test(1, Some(2)), None),
            (answer, Part::Block(2, Some(1)), None),
            (answer, Part::Block(0, None), None),
            (0, Part::Whole, None),
            (answer, Part::Step(4), None),
        ] {
            let spot = Spot { entry, item, part };
            let anchor = locator(&t, spot, from).unwrap();
            assert_eq!(resolve(&index, &anchor), Some((spot, from)), "{anchor}");
            let shifted_spot = Spot {
                item: spot.item + 1,
                ..spot
            };
            assert_eq!(
                resolve(&shifted_index, &anchor),
                Some((shifted_spot, from)),
                "{anchor}"
            );
            assert_eq!(
                locator(&shifted, shifted_spot, from).as_deref(),
                Some(anchor.as_str())
            );
        }
        assert_eq!(resolve(&index, "diff:missing:1-2"), None);
        let net = resolve(&index, "net:/w/a:b.rs:2-4").unwrap();
        assert_eq!(net.0.entry, NET);
        assert_eq!(
            (net.0.item, net.0.part, net.1),
            (path_key("/w/a:b.rs"), Part::Line(4), Some(2))
        );
        assert_eq!(resolve(&index, "nonsense"), None);
    }

    #[test]
    fn only_rows_with_comments_change_shape() {
        let t = transcript();
        let index = Index::new(&t);
        let (spot, _) = resolve(&index, "diff:c0:2-4").unwrap();
        let drafts = vec![Comment {
            kind: COMMENT_DIFF.into(),
            anchor: "diff:c0:2-4".into(),
            comment: "why".into(),
            ..Comment::default()
        }];
        let placement = Placement::new(&t, &drafts);
        assert_ne!(placement.row_shape(spot.row()), 0);
        let other = Spot {
            part: Part::Line(3),
            ..spot
        };
        assert_eq!(placement.row_shape(other.row()), 0);
        assert!(placement.in_range(spot.entry, spot.item, 3));
        assert!(!placement.in_range(spot.entry, spot.item, 5));
        assert_eq!(Placement::new(&t, &[]).row_shape(spot.row()), 0);
    }

    #[test]
    fn drafts_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("ev-view-drafts-{}", std::process::id()));
        let path = dir.join("m-s.json");
        let mut drafts = Drafts::load_from(Some(path.clone()));
        assert_eq!(drafts.comments, []);
        drafts.comments.push(Comment {
            kind: COMMENT_TOOL.into(),
            comment: "again".into(),
            ..Comment::default()
        });
        save(drafts.snapshot().unwrap());
        assert_eq!(Drafts::load_from(Some(path.clone())).comments.len(), 1);
        drafts.comments.clear();
        save(drafts.snapshot().unwrap());
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
