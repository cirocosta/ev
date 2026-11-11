//! Keep a bounded recent transcript while replay reconstructs the shared fold.
use super::feed::{Block, Kind};
use std::collections::VecDeque;

const MAX_BYTES: usize = 256 << 10;
#[derive(Default)]
pub(super) struct Replay {
    // items leave from the front once over budget, so both ends move.
    turns: VecDeque<VecDeque<Block>>,
    bytes: usize,
    omitted: usize,
}
impl Replay {
    pub fn turn(&mut self) {
        self.turns.push_back(VecDeque::new());
        while self.turns.len() > 2 {
            if let Some(turn) = self.turns.pop_front() {
                self.bytes = self
                    .bytes
                    .saturating_sub(turn.iter().map(|block| block.text.len()).sum());
                self.omitted += turn.len();
            }
        }
    }
    #[cfg(test)]
    pub fn push(&mut self, text: String) {
        self.push_block(Block::new(Kind::Detail, text));
    }
    pub fn push_block(&mut self, block: Block) {
        if self.turns.is_empty() {
            self.turn();
        }
        self.bytes += block.text.len();
        self.turns
            .back_mut()
            .expect("current turn")
            .push_back(block);
        while self.bytes > MAX_BYTES {
            let Some(first) = self.turns.front_mut() else {
                break;
            };
            let Some(removed) = first.pop_front() else {
                self.turns.pop_front();
                continue;
            };
            self.bytes = self.bytes.saturating_sub(removed.text.len());
            self.omitted += 1;
        }
    }
    /// The kept lines, after a hint naming `session` when some were dropped.
    pub fn take(&mut self, session: &str) -> Vec<Block> {
        let mut lines = Vec::new();
        if self.omitted > 0 {
            lines.push(Block::new(Kind::Context, format!(
                "  [{} earlier transcript items not shown; ev view dump --full --live {session} shows the full visible history]",
                self.omitted
            )));
        }
        for turn in self.turns.drain(..) {
            lines.extend(turn);
        }
        self.bytes = 0;
        self.omitted = 0;
        lines
    }
    #[cfg(test)]
    pub fn take_text(&mut self, session: &str) -> Vec<String> {
        self.take(session)
            .into_iter()
            .map(|block| block.text)
            .collect()
    }
}

pub(super) fn clip(text: &str, bytes: usize) -> String {
    if text.len() <= bytes {
        return text.to_owned();
    }
    format!(
        "{}\n[terminal preview truncated; full content remains in the session]",
        &text[..text.floor_char_boundary(bytes)]
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replay_preserves_kinds_and_reconstructs_grouping_after_eviction() {
        let mut replay = Replay::default();
        for _ in 0..3 {
            replay.turn();
            for (kind, text) in [
                (Kind::Submission, "> human"),
                (Kind::Context, "· memory receipt"),
                (Kind::Detail, "· tool"),
                (Kind::Assistant, "  answer"),
            ] {
                let block = Block::new(kind, text.into());
                replay.push_block(block);
            }
        }
        let blocks = replay.take("session");
        assert_eq!(blocks.len(), 9);
        assert_eq!(blocks[0].kind, Kind::Context);
        assert_eq!(blocks[1].kind, Kind::Submission);
        assert_eq!(blocks[2].kind, Kind::Context);
        assert!(blocks.iter().all(|block| !block.text.contains('\x1b')));
        let mut resumed = super::super::feed::Grouping::default();
        let replay_rows: Vec<_> = blocks
            .iter()
            .map(|block| resumed.append(block, true))
            .collect();
        assert_eq!(
            replay_rows,
            [
                "\x1b[90m  [4 earlier transcript items not shown; ev view dump --full --live session shows the full visible history]\x1b[0m",
                "\n\x1b[38;2;38;38;38;48;2;248;248;248m> human\x1b[0m",
                "\n\x1b[90m· memory receipt\x1b[0m",
                "\x1b[90m·\x1b[0m tool",
                "\n  answer",
                "\n\x1b[38;2;38;38;38;48;2;248;248;248m> human\x1b[0m",
                "\n\x1b[90m· memory receipt\x1b[0m",
                "\x1b[90m·\x1b[0m tool",
                "\n  answer",
            ]
        );
        // draining replay does not erase the live grouping state.
        assert!(replay.take("session").is_empty());
        assert_eq!(
            resumed.append(&Block::new(Kind::Detail, "  notice".into()), false),
            "\n  notice"
        );
        assert_eq!(
            resumed.append(
                &Block::new(Kind::Submission, "> next live input".into()),
                true
            ),
            "\n\x1b[38;2;38;38;38;48;2;248;248;248m> next live input\x1b[0m"
        );
        let mut reset = super::super::feed::Grouping::default();
        assert_eq!(
            reset.append(&Block::new(Kind::Detail, "notice".into()), false),
            "notice"
        );
    }

    #[test]
    fn replay_retains_recent_turns_without_growing_with_history() {
        let mut replay = Replay::default();
        for turn in 0..100 {
            replay.turn();
            replay.push(format!("turn {turn}"));
        }
        replay.push("see ev view dump --live SESSION".into());
        let lines = replay.take_text("abc");
        assert_eq!(lines.len(), 4);
        assert!(
            lines[0].contains("dump --full --live abc shows"),
            "{lines:?}"
        );
        // transcript text keeps what it says.
        assert_eq!(
            &lines[1..],
            ["turn 98", "turn 99", "see ev view dump --live SESSION"]
        );
        assert_eq!(replay.take_text("abc"), Vec::<String>::new());
    }
    #[test]
    fn replay_bounds_one_long_turn_to_its_latest_items() {
        let mut replay = Replay::default();
        replay.turn();
        replay.push("earlier".into());
        replay.turn();
        for item in 0..100_000 {
            replay.push(format!("item {item:06}"));
        }
        assert!(replay.bytes <= MAX_BYTES);
        let lines = replay.take_text("abc");
        let kept = MAX_BYTES / "item 000000".len();
        assert_eq!(lines.len(), kept + 1);
        assert!(
            lines[0].starts_with(&format!("  [{} earlier", 100_001 - kept)),
            "{}",
            lines[0]
        );
        assert_eq!(lines[1], format!("item {:06}", 100_000 - kept));
        assert_eq!(lines[kept], "item 099999");
    }
    #[test]
    fn transcript_clipping_never_splits_a_utf8_character() {
        assert_eq!(clip("é", 2), "é");
        assert!(clip("éx", 1).starts_with('\n'));
    }
}

/// Whether `name` is the person at this terminal, who needs no echo of
/// what they did themselves.
pub(crate) fn is_me(name: &str) -> bool {
    ev_client::user().as_deref() == Some(name)
}

/// The lines that say who of `here` joined and who of `before` left,
/// leaving out the person at this terminal.
pub(crate) fn arrivals(before: &[String], here: &[String]) -> Vec<String> {
    let others = |name: &&String| !is_me(name);
    let joined = here.iter().filter(|name| !before.contains(name));
    let left = before.iter().filter(|name| !here.contains(name));
    joined
        .filter(others)
        .map(|name| format!("ev: {name} joined"))
        .chain(left.filter(others).map(|name| format!("ev: {name} left")))
        .collect()
}

/// How a turn that did not finish ended; an interrupt has no error to name.
/// It names who interrupted only among `several` people.
pub(crate) fn turn_outcome(end: &ev_protocol::TurnEnd, several: bool) -> String {
    if let Some(by) = end.by.as_ref().filter(|by| several && !is_me(&by.name)) {
        format!("turn {} by {}", end.status, by.name)
    } else if end.error.is_empty() {
        format!("turn {}", end.status)
    } else {
        format!("turn {}: {}", end.status, end.error)
    }
}

pub(crate) fn child_activity(activity: &ev_protocol::ChildActivity) -> String {
    let machine = if activity.machine.is_empty() {
        "this machine"
    } else {
        &activity.machine
    };
    let short = activity
        .child
        .get(..activity.child.len().min(12))
        .unwrap_or(&activity.child);
    format!(
        "subagent {short} on {machine}: {} ({}){}",
        activity.tool,
        if activity.failed { "failed" } else { "done" },
        if activity.hint.is_empty() {
            String::new()
        } else {
            format!(" {}", activity.hint)
        }
    )
}

pub(crate) fn unmark<'a>(text: &'a str, marks: &[ev_protocol::Mark]) -> std::borrow::Cow<'a, str> {
    let mut result = String::new();
    let mut at = 0;
    for mark in marks.iter().filter(|mark| mark.kind != "file") {
        let [start, end] = mark.src;
        let [words, words_end] = mark.text;
        if start < at || words < start || words_end < words || end < words_end {
            return text.into();
        }
        let (Some(prefix), Some(label)) = (text.get(at..start), text.get(words..words_end)) else {
            return text.into();
        };
        if text.get(end..).is_none() {
            return text.into();
        }
        result.push_str(prefix);
        result.push_str(label);
        at = end;
    }
    if at == 0 {
        return text.into();
    }
    result.push_str(&text[at..]);
    result.into()
}

#[cfg(test)]
mod marks {
    use super::*;
    #[test]
    fn labels_remain_plain_but_file_links_survive() {
        let text = "It [failed](ev:ref/sh1) in [x.go](x.go#L2) and [ok](ev:unsure \"a\").";
        let mark = |src, text| ev_protocol::Mark {
            kind: "ref".into(),
            src,
            text,
            ..ev_protocol::Mark::default()
        };
        assert_eq!(
            unmark(text, &[mark([3, 23], [4, 10]), mark([47, 66], [48, 50])]),
            "It failed in [x.go](x.go#L2) and ok."
        );
        assert_eq!(unmark(text, &[mark([3, 99], [4, 10])]), text);
        assert_eq!(unmark("é", &[mark([1, 2], [1, 2])]), "é");
    }
}
