//! Keep a bounded recent transcript while replay reconstructs the shared fold.
use super::feed::{Block, Kind};
use crate::args::Args;
use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};

/// Suppress duplicate scrollback after a reset only if the same prefix
/// rendered identically. The fold and output caches always rebuild.
#[derive(Default)]
pub(super) struct DisplayHistory {
    hash: DefaultHasher,
    seq: u64,
    invalid: bool,
    recording: bool,
    displayed: Option<(u64, u64)>,
}

impl DisplayHistory {
    pub fn reset(&mut self, was_live: bool) {
        // A second reset during replay still compares against the last live view.
        let displayed = if was_live {
            (!self.invalid && self.seq > 0).then(|| (self.seq, self.hash.finish()))
        } else {
            self.displayed
        };
        *self = Self {
            displayed,
            ..Self::default()
        };
    }

    pub fn unreadable(&mut self) {
        self.invalid = true;
        self.displayed = None;
        self.recording = false;
    }

    pub fn event(&mut self, event: &ev_protocol::Event) {
        self.recording = event.persisted() && !self.invalid;
        if !self.recording {
            return;
        }
        if self.seq.checked_add(1) != Some(event.seq) {
            self.unreadable();
            return;
        }
        self.seq = event.seq;
        (event.seq, &event.kind).hash(&mut self.hash);
        if let Some(session) = &event.session {
            session.incarnation.hash(&mut self.hash);
        }
    }

    pub fn block(&mut self, block: &Block) {
        if self.recording {
            (block.kind, &block.text).hash(&mut self.hash);
        }
    }

    pub fn finish(&mut self) -> bool {
        std::mem::take(&mut self.recording)
            && self
                .displayed
                .is_some_and(|(seq, hash)| self.seq == seq && self.hash.finish() == hash)
    }

    pub fn live(&mut self) {
        self.displayed = None;
    }

    pub fn complete(&self) -> bool {
        !self.invalid && self.seq > 0
    }
}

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
    pub fn take(&mut self, session: &str, args: &Args) -> Vec<Block> {
        let mut lines = Vec::new();
        if self.omitted > 0 {
            let count = self.omitted;
            let noun = if count == 1 { "item" } else { "items" };
            let command = crate::app::session_command("show --transcript", args, session);
            lines.push(Block::new(
                Kind::Context,
                format!("  [{count} earlier {noun} omitted]\n  {command}"),
            ));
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
        self.take(session, &Args::default())
            .into_iter()
            .map(|block| block.text)
            .collect()
    }
}

pub(super) const TRUNCATED: &str =
    "[terminal preview truncated; full content remains in the session]";

pub(super) fn clip(text: &str, bytes: usize) -> String {
    if text.len() <= bytes {
        return text.to_owned();
    }
    format!("{}\n{TRUNCATED}", &text[..text.floor_char_boundary(bytes)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(seq: u64, text: &str) -> ev_protocol::Event {
        serde_json::from_value(serde_json::json!({
            "seq": seq, "time": "2026-01-01T00:00:00Z", "type": "message",
            "message": {"role": "user", "text": text}
        }))
        .unwrap()
    }

    #[test]
    fn incomplete_or_unreadable_prefix_never_proves_replay() {
        let mut history = DisplayHistory::default();
        history.event(&event(1, "first"));
        history.finish();
        history.event(&event(2, "second"));
        history.finish();
        history.reset(true);
        history.event(&event(1, "first"));
        history.finish();
        history.live();
        history.event(&event(2, "second"));
        assert!(!history.finish());
        history.reset(true);
        history.event(&event(1, "first"));
        history.unreadable();
        history.event(&event(2, "second"));
        assert!(!history.finish());
    }

    #[test]
    fn another_reset_during_replay_keeps_the_displayed_prefix() {
        let mut history = DisplayHistory::default();
        for seq in 1..=2 {
            history.event(&event(seq, "old"));
            history.block(&Block::new(Kind::User, format!("old {seq}")));
            assert!(!history.finish());
        }
        history.reset(true);
        history.event(&event(1, "old"));
        history.block(&Block::new(Kind::User, "old 1".into()));
        assert!(!history.finish());
        history.reset(false);
        for seq in 1..=2 {
            history.event(&event(seq, "old"));
            history.block(&Block::new(Kind::User, format!("old {seq}")));
            assert_eq!(history.finish(), seq == 2);
        }
        history.event(&event(3, "new"));
        history.block(&Block::new(Kind::User, "new".into()));
        assert!(!history.finish());
    }

    /// Split the work in `print_block` for the narrow replay PTY fixture.
    /// Report timings in release builds without imposing host-specific limits.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "release timing, run with --ignored --nocapture"]
    fn profile_markdown_replay() {
        use crate::terminal::feed;
        use nix::sys::termios::{SetArg, cfmakeraw, tcgetattr, tcsetattr};
        use std::fs::File;
        use std::io::{self, Write as _};
        use std::time::{Duration, Instant};

        let sample = include_str!("../../tests/fixtures/replay.md");
        let body = sample.repeat(16384 / sample.len() + 1);
        let mut replay = Replay::default();
        for turn in ["first", "second"] {
            replay.turn();
            for index in 0..3 {
                let (kind, text) =
                    feed::assistant(&format!("## Reply {turn}-{index}\n\n{body}"), false);
                replay.push_block(Block::new(kind, text));
            }
        }
        let blocks = replay.take("fixture", &Args::default());
        assert_eq!(blocks.len(), 6);
        let pty = nix::pty::openpty(None, None).unwrap();
        let mut mode = tcgetattr(&pty.slave).unwrap();
        cfmakeraw(&mut mode);
        tcsetattr(&pty.slave, SetArg::TCSANOW, &mode).unwrap();
        let drain = std::thread::spawn(move || {
            let mut master = File::from(pty.master);
            if let Err(e) = io::copy(&mut master, &mut io::sink()) {
                // Linux returns EIO after the last slave closes.
                assert_eq!(e.raw_os_error(), Some(libc::EIO));
            }
        });
        let mut out = io::LineWriter::new(File::from(pty.slave));
        let mut layout = Vec::new();
        let mut writes = Vec::new();
        for pass in 0..=40 {
            let mut grouping = feed::Grouping::default();
            let mut render = Duration::ZERO;
            let mut write = Duration::ZERO;
            for block in &blocks {
                let start = Instant::now();
                let text = grouping.append_at(block, false, Some(36));
                render += start.elapsed();
                let start = Instant::now();
                write!(out, "{}\r\n", text.replace('\n', "\r\n")).unwrap();
                out.flush().unwrap();
                write += start.elapsed();
            }
            if pass != 0 {
                layout.push(render);
                writes.push(write);
            }
        }
        drop(out);
        drain.join().unwrap();
        for (label, mut samples) in [("Markdown layout", layout), ("PTY write and flush", writes)] {
            samples.sort_unstable();
            eprintln!(
                "{label} for six replies: p50 {:?}, p95 {:?}",
                samples[19], samples[37]
            );
        }
    }

    #[test]
    fn replay_preserves_kinds_and_reconstructs_grouping_after_eviction() {
        let mut replay = Replay::default();
        for _ in 0..3 {
            replay.turn();
            for (kind, text) in [
                (Kind::Submission, "> human"),
                (Kind::Context, "· memory receipt"),
                (Kind::Detail, "· tool"),
                (
                    Kind::Assistant {
                        source_bytes: 6,
                        commentary: false,
                    },
                    "answer",
                ),
            ] {
                let block = Block::new(kind, text.into());
                replay.push_block(block);
            }
        }
        let blocks = replay.take("session", &Args::default());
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
                "\x1b[90m  [4 earlier items omitted]\x1b[0m\n\x1b[90m  ev show --transcript session\x1b[0m",
                "\n\x1b[1;36m>\x1b[0m human",
                "\n\x1b[90m· memory receipt\x1b[0m",
                "\x1b[90m·\x1b[0m tool",
                "\n  answer",
                "\n\x1b[1;36m>\x1b[0m human",
                "\n\x1b[90m· memory receipt\x1b[0m",
                "\x1b[90m·\x1b[0m tool",
                "\n  answer",
            ]
        );
        // draining replay does not erase the live grouping state.
        assert!(replay.take("session", &Args::default()).is_empty());
        assert_eq!(
            resumed.append(&Block::new(Kind::Detail, "  notice".into()), false),
            "\n  notice"
        );
        assert_eq!(
            resumed.append(
                &Block::new(Kind::Submission, "> next live input".into()),
                true
            ),
            "\n\x1b[1;36m>\x1b[0m next live input"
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
            lines[0].ends_with("\n  ev show --transcript abc"),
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
    fn history_hint_follows_the_remote_without_taking_control() {
        let mut replay = Replay::default();
        for _ in 0..3 {
            replay.turn();
            replay.push("item".into());
        }
        let mut args = Args::promptless(&["--observe".into()], &[], &["observe"]).unwrap();
        args.set_remote("vm:/some path".into());
        assert_eq!(
            replay.take("abc", &args)[0].text,
            "  [1 earlier item omitted]\n  ev show --transcript --remote 'vm:/some path' abc"
        );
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

/// How a turn that did not finish ended; an interrupt has no error to name.
pub(crate) fn turn_outcome(end: &ev_protocol::TurnEnd) -> String {
    if end.error.is_empty() {
        format!("turn {}", end.status)
    } else {
        format!("turn {}: {}", end.status, end.error)
    }
}

pub(super) fn short_child(id: &str) -> &str {
    &id[..id.floor_char_boundary(12)]
}

pub(crate) fn child_activity(activity: &ev_protocol::ChildActivity) -> String {
    let machine = if activity.machine.is_empty() {
        "this machine"
    } else {
        &activity.machine
    };
    let short = short_child(&activity.child);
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
