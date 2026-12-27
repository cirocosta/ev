//! A review's inline comments, and what is checked before one is sent:
//! before a person is asked, and again just before the request.
use super::files::File;
use super::writes::{positive_number, valid_path};
use super::{Access, OperationRequest, Service, pull_pins, text};
use crate::{Result, SessionError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::ops::RangeInclusive;

const MAX_COMMENTS: usize = 50;
/// The encoded comments of one review: what a tool call can carry, and far
/// below what an operation record can be read back at.
const MAX_BATCH: usize = 128 << 10;
/// GitHub's largest page; it lists at most 3000 changed files.
const FILES_PER_PAGE: usize = 100;
const FILE_PAGES: u32 = 30;
/// How many hunks a refusal lists for a misplaced comment.
const LISTED_HUNKS: usize = 12;

/// One inline comment of a review, on source lines of one side of the diff.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewComment {
    pub path: String,
    /// `LEFT` or `RIGHT` in the diff.
    pub side: String,
    /// The first line of a range that ends at `line`, on the same side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<u64>,
    pub line: u64,
    pub body: String,
}

impl ReviewComment {
    pub(super) fn upstream(&self) -> Value {
        let mut value = json!(self);
        if self.start_line.is_some() {
            value["start_side"] = json!(self.side);
        }
        value
    }

    fn lines(&self) -> String {
        self.start_line.map_or_else(
            || self.line.to_string(),
            |start| format!("{start}-{}", self.line),
        )
    }

    /// Why GitHub would not place this comment on `hunks`, if it would not.
    fn misplaced(&self, hunks: &Hunks) -> Option<String> {
        let hunks = match hunks {
            Hunks::Listed(hunks) => hunks,
            Hunks::NoPatch => {
                return Some(
                    "GitHub gives no patch for this file; put the finding in the summary".into(),
                );
            }
        };
        let side = |hunk: &Hunk| {
            if self.side == "LEFT" {
                hunk.left.clone()
            } else {
                hunk.right.clone()
            }
        };
        let start = self.start_line.unwrap_or(self.line);
        let holds = |line| hunks.iter().any(|hunk| side(hunk).contains(&line));
        if hunks
            .iter()
            .any(|hunk| side(hunk).contains(&start) && side(hunk).contains(&self.line))
        {
            return None;
        }
        if holds(start) && holds(self.line) {
            return Some("a range must stay inside one hunk".into());
        }
        let mut shown: Vec<_> = hunks
            .iter()
            .map(side)
            .filter(|lines| !lines.is_empty())
            .map(|lines| {
                if lines.start() == lines.end() {
                    lines.start().to_string()
                } else {
                    format!("{}-{}", lines.start(), lines.end())
                }
            })
            .collect();
        if shown.is_empty() {
            return Some(format!("the diff has no {} lines there", self.side));
        }
        if shown.len() > LISTED_HUNKS {
            shown.truncate(LISTED_HUNKS);
            shown.push("more".into());
        }
        Some(format!(
            "outside the diff; {} lines there are {}",
            self.side,
            shown.join(", ")
        ))
    }
}

/// Checks what can be told without GitHub.
pub(super) fn validate_comments(comments: &[ReviewComment], max_body: usize) -> Result<()> {
    if comments.is_empty() || comments.len() > MAX_COMMENTS {
        return Err(SessionError::invalid(format!(
            "comments has 1 to {MAX_COMMENTS} inline comments; leave it out for none"
        )));
    }
    for (index, comment) in comments.iter().enumerate() {
        let problem = if !valid_path(&comment.path) {
            "needs path"
        } else if !matches!(comment.side.as_str(), "LEFT" | "RIGHT") {
            "needs side LEFT or RIGHT"
        } else if comment.line == 0 {
            "needs line"
        } else if comment
            .start_line
            .is_some_and(|start| start == 0 || start >= comment.line)
        {
            "needs start_line before line"
        } else if comment.body.trim().is_empty() || comment.body.chars().count() > max_body {
            "needs a body within the size limit"
        } else {
            continue;
        };
        return Err(SessionError::invalid(format!(
            "comments[{index}] {problem}"
        )));
    }
    if serde_json::to_vec(comments)?.len() > MAX_BATCH {
        return Err(SessionError::invalid(format!(
            "comments are too large together; keep them under {} KiB of JSON, or send two reviews",
            MAX_BATCH >> 10
        )));
    }
    Ok(())
}

struct Hunk {
    left: RangeInclusive<u64>,
    right: RangeInclusive<u64>,
}

enum Hunks {
    Listed(Vec<Hunk>),
    /// Binary, too large, or renamed without a change.
    NoPatch,
}

impl Hunks {
    /// The line ranges of a patch, from its hunk headers. Every other line
    /// of a patch starts with a space, `+`, `-` or a backslash.
    fn of(patch: Option<&str>) -> Self {
        let Some(patch) = patch.filter(|patch| !patch.is_empty()) else {
            return Self::NoPatch;
        };
        Self::Listed(
            patch
                .lines()
                .filter_map(|line| {
                    let mut ranges = line.strip_prefix("@@ ")?.split(' ');
                    Some(Hunk {
                        left: range(ranges.next()?.strip_prefix('-')?)?,
                        right: range(ranges.next()?.strip_prefix('+')?)?,
                    })
                })
                .collect(),
        )
    }
}

/// The lines of `start,count`; a count left out is one, and zero is none.
fn range(text: &str) -> Option<RangeInclusive<u64>> {
    let (start, count) = text.split_once(',').unwrap_or((text, "1"));
    let (start, count) = (start.parse::<u64>().ok()?, count.parse::<u64>().ok()?);
    Some(match count.checked_sub(1) {
        Some(rest) => start..=start.checked_add(rest)?,
        None => RangeInclusive::new(1, 0),
    })
}

impl Service {
    /// Refuses a review GitHub would refuse or that names a revision the
    /// pull request has left. `current` tells the head that replaced it.
    pub(super) async fn check_review(
        &self,
        access: &Access,
        request: &OperationRequest,
        current: &mut Value,
    ) -> Result<()> {
        let number = request.number.unwrap_or_default();
        let path = format!("/pulls/{number}");
        let pull = self.get(access, &path, &[], "pull request").await?;
        if positive_number(&pull.body) != Some(number)
            || !text(&pull.body["base"]["repo"], "full_name")
                .eq_ignore_ascii_case(&access.repository())
        {
            return Err(SessionError::unavailable(
                "could not verify the GitHub pull request; nothing was sent",
            ));
        }
        let head = text(&pull.body["head"], "sha");
        if text(&pull.body, "state") != "open" || Some(head) != request.commit_id.as_deref() {
            *current = json!({"head_sha": head});
            return Err(SessionError::conflict(
                "pull request is closed or its reviewed head changed; nothing was sent",
            ));
        }
        if request.event.as_deref() != Some("COMMENT")
            && text(&pull.body["user"], "login").eq_ignore_ascii_case(&access.login)
        {
            return Err(SessionError::invalid(
                "GitHub takes only a COMMENT review of your own pull request; nothing was sent",
            ));
        }
        let Some(comments) = &request.comments else {
            return Ok(());
        };
        let pins = pull_pins(&pull.body)?;
        if Some(pins.1) != request.base_sha.as_deref() {
            *current = json!({"head_sha": head, "base_sha": pins.1});
            return Err(SessionError::conflict(
                "the pull request's base changed since its diff was reviewed; read list_pull_files again; nothing was sent",
            ));
        }
        self.check_anchors(access, &path, comments).await?;
        self.check_pull_pins(
            access,
            &path,
            pins,
            "the pull request changed while its diff was read; nothing was sent",
        )
        .await
    }

    async fn check_anchors(
        &self,
        access: &Access,
        path: &str,
        comments: &[ReviewComment],
    ) -> Result<()> {
        let mut files: HashMap<String, Hunks> = HashMap::new();
        let mut page = Some(1);
        while let Some(read) = page.filter(|page| *page <= FILE_PAGES) {
            if comments.iter().all(|c| files.contains_key(&c.path)) {
                break;
            }
            let (next, rows) = self
                .read_files(
                    access,
                    &format!("{path}/files"),
                    read,
                    FILES_PER_PAGE,
                    |file: &File| (file.filename.clone(), Hunks::of(file.patch.as_deref())),
                )
                .await?;
            files.extend(rows);
            page = next;
        }
        let mut problems = String::new();
        for (index, comment) in comments.iter().enumerate() {
            let problem = match files.get(&comment.path) {
                Some(hunks) => comment.misplaced(hunks),
                None => Some("not a changed file; put the finding in the summary".into()),
            };
            if let Some(problem) = problem {
                let _ = write!(
                    problems,
                    "\ncomments[{index}] {} {} {}: {problem}",
                    comment.path,
                    comment.side,
                    comment.lines()
                );
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(SessionError::invalid(format!(
                "GitHub cannot place these inline comments; nothing was sent{problems}"
            )))
        }
    }
}
