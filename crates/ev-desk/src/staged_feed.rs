//! Staged feeds: hand-made journals that hold, in one screen each, the
//! rows of one part of the feed's parity page, for the showcase's poses
//! and the window tests that prove those rows (`tests/desk/feed_*.rs`).
//! [`Journal`] writes them event by event: each event gets the next
//! sequence number and a time `secs` after 10:00:00.

use ev_live::{SessionKey, SessionStatus};
use serde_json::{Value, json};

use crate::staged::Staged;

pub struct Journal {
    seq: u64,
    lines: Vec<String>,
}

/// The time `secs` seconds after 2026-10-18T10:00:00Z.
pub fn at(secs: u32) -> String {
    format!(
        "2026-10-18T{:02}:{:02}:{:02}Z",
        10 + secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

impl Journal {
    /// A call of `name` at `secs`, and its result one second later
    /// unless `result` is null (`role` and `tool_call_id` are filled in).
    pub fn call(
        &mut self,
        secs: u32,
        id: &str,
        name: &str,
        arguments: Value,
        result: Value,
    ) -> &mut Self {
        let mut call = json!({"id": id, "name": name});
        call["arguments"] = arguments;
        self.push(
            secs,
            "message",
            json!({"role": "assistant", "tool_calls": [call]}),
        );
        if !result.is_null() {
            let mut result = result;
            result["role"] = json!("tool");
            result["tool_call_id"] = json!(id);
            self.push(secs + 1, "message", result);
        }
        self
    }

    /// A session in `/w`; `extra` is merged into its payload.
    pub fn new(extra: Value) -> Self {
        let mut session = json!({"id": "0123456789abcdef0123456789abcdef", "cwd": "/w",
            "settings": {"model": "m", "permissions": "ask"}});
        if let (Some(into), Value::Object(from)) = (session.as_object_mut(), extra) {
            into.extend(from);
        }
        let mut journal = Self {
            seq: 0,
            lines: Vec::new(),
        };
        journal.push(0, "session", session);
        journal
    }

    /// The next event, of `kind`, at `secs`, with `payload` under the
    /// field the kind names.
    pub fn push(&mut self, secs: u32, kind: &str, payload: Value) -> &mut Self {
        self.seq += 1;
        let mut line = json!({"seq": self.seq, "time": at(secs), "type": kind});
        line[kind.replace('.', "_")] = payload;
        self.lines.push(line.to_string());
        self
    }

    /// An event with no payload (`close`, or one that cannot be read).
    pub fn bare(&mut self, secs: u32, kind: &str) -> &mut Self {
        self.seq += 1;
        let line = json!({"seq": self.seq, "time": at(secs), "type": kind});
        self.lines.push(line.to_string());
        self
    }

    /// A turn from `from` to `to` seconds: the prompt, the answer, and
    /// the end whose payload `end` gives (its `id` is filled in).
    pub fn turn(
        &mut self,
        n: u32,
        (from, to): (u32, u32),
        prompt: &str,
        answer: &str,
        end: Value,
    ) -> &mut Self {
        let (input, turn) = (format!("i{n}"), format!("t{n}"));
        self.push(
            from,
            "input",
            json!({"id": input, "text": prompt, "mode": "queue"}),
        );
        self.push(from, "turn.start", json!({"id": turn}));
        self.push(
            from,
            "message",
            json!({"role": "user", "text": prompt, "input": input}),
        );
        if !answer.is_empty() {
            self.push(to, "message", json!({"role": "assistant", "text": answer}));
        }
        let mut end = end;
        end["id"] = json!(turn);
        self.push(to, "turn.end", end)
    }

    pub fn text(&self) -> String {
        self.lines.join("\n")
    }
}

/// Which staged feed.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FeedWorld {
    /// The rows around turns: the workspace line, end lines with time,
    /// tokens, cost and an error, a missing key, and notes.
    Turns,
    /// Answers: one cut short by a stop, one of Markdown blocks, and a
    /// running turn whose answer streams.
    Answers,
    /// Tool calls: verbs by outcome, a skip, a diff open in place, remote
    /// tools, and the plan of a running turn.
    Tools,
}

/// The id of every staged feed's session.
pub const ID: &str = "0123456789abcdef0123456789abcdef";

/// The journal of `world`.
pub fn journal(world: FeedWorld) -> Journal {
    match world {
        FeedWorld::Turns => turns(),
        FeedWorld::Answers => answers(),
        FeedWorld::Tools => tools(),
    }
}

/// The staged source of `world`, and its session.
pub fn staged(world: FeedWorld) -> (Staged, SessionKey) {
    let text = journal(world).text();
    let (title, status) = match world {
        FeedWorld::Turns => ("Turns and notes", SessionStatus::Idle),
        FeedWorld::Answers => ("Answers", SessionStatus::Running),
        FeedWorld::Tools => ("Tool calls", SessionStatus::Running),
    };
    let (staged, key) = crate::staged::single(crate::staged::read(&text), title, status);
    match world {
        FeedWorld::Answers => (staged.streaming(STREAMING), key),
        FeedWorld::Turns | FeedWorld::Tools => (staged, key),
    }
}

fn turns() -> Journal {
    let mut j = Journal::new(json!({"title": "Turns and notes",
        "workspace": {"repository": "github.com/acme/deploy", "base_ref": "refs/heads/main",
        "path": "/work/deploy", "branch": "ev/task/rollback", "id": "s", "alias": "origin",
        "endpoint": "local", "endpoint_hash": "h", "request_hash": "h"}}));
    j.push(1, "workspace_base", json!({"commit": "abc"}));
    j.push(
        2,
        "workspace_ready",
        json!({"id": "s", "path": "/work/deploy", "branch": "ev/task/rollback", "commit": "abc"}),
    );
    j.turn(
        1,
        (3, 128),
        "Check that the rollback path restores the previous image.",
        "It does: `rollback.sh` pins the previous digest before it swaps.",
        json!({"status": "done", "usage": {"input_tokens": 45_800, "output_tokens": 152, "cost_usd": 0.12}}),
    );
    j.push(
        130,
        "input",
        json!({"id": "d", "text": "Also check staging", "mode": "queue"}),
    );
    j.push(
        131,
        "discard",
        json!({"input": "d", "reason": "the server restarted"}),
    );
    j.push(
        132,
        "mail",
        json!({"id": "m1", "key": "k", "text": "The staging deploy is frozen until Monday.",
            "from": {"machine": "", "session": "5d78c9487205aa0e5d78c9487205aa0e"},
            "to": {"machine": "", "session": ID}}),
    );
    j.turn(
        2,
        (200, 209),
        "Run the smoke test against staging.",
        "Starting the smoke test.",
        json!({"status": "error", "error": "model refused: the request was too large",
            "usage": {"input_tokens": 1200, "output_tokens": 7}}),
    );
    j.turn(
        3,
        (300, 301),
        "Try again with the other connection.",
        "",
        json!({"status": "error", "error": "no key", "reason": "credentials", "connection": "anthropic-work"}),
    );
    j.push(
        400,
        "compact",
        json!({"summary": "The user checked the rollback path.", "start": 2}),
    );
    // no close: a session closed when opened shows every turn folded
    j
}

/// What the running turn of [`FeedWorld::Answers`] has streamed so far.
const STREAMING: &str = "The previous image is still tagged `deploy:prev`, so the rollback \
    can pull it by digest. I am checking the runbook next";

fn answers() -> Journal {
    let mut j = Journal::new(json!({"title": "Answers"}));
    j.push(
        0,
        "input",
        json!({"id": "i1", "text": "Summarize the deploy log.", "mode": "queue"}),
    );
    j.push(0, "turn.start", json!({"id": "t1"}));
    j.push(
        0,
        "message",
        json!({"role": "user", "text": "Summarize the deploy log.", "input": "i1"}),
    );
    j.push(
        4,
        "message",
        json!({"role": "assistant", "text": "The log starts with three pulls of the", "interrupted": true}),
    );
    j.push(5, "turn.end", json!({"id": "t1", "status": "interrupted"}));
    let answer = "## Rollback\n\n\
        The script **pins** the digest with `docker pull` before it swaps.\n\n\
        - it pulls the previous image\n- it swaps the service\n\n\
        > The swap is atomic: the old task stops after the new one is healthy.\n\n\
        | Step | Time |\n|---|---|\n| pull | 3s |\n| swap | 1s |\n\n\
        ```sh\nrollback.sh --to previous\n```\n\n---\n\nNothing else changes.";
    j.turn(
        2,
        (60, 75),
        "How does the rollback work?",
        answer,
        json!({"status": "done", "usage": {"input_tokens": 3200, "output_tokens": 210}}),
    );
    j.push(
        120,
        "input",
        json!({"id": "i3", "text": "Is the previous image still there?", "mode": "queue"}),
    );
    j.push(120, "turn.start", json!({"id": "t3"}));
    j.push(
        120,
        "message",
        json!({"role": "user", "text": "Is the previous image still there?", "input": "i3"}),
    );
    j
}

fn tools() -> Journal {
    let mut j = Journal::new(json!({"title": "Tool calls", "cwd": "/work/deploy"}));
    j.push(
        0,
        "input",
        json!({"id": "i1", "text": "Pin the rollback image.", "mode": "queue"}),
    );
    j.push(0, "turn.start", json!({"id": "t1"}));
    j.push(
        0,
        "message",
        json!({"role": "user", "text": "Pin the rollback image.", "input": "i1"}),
    );
    let path = "/work/deploy/rollback.sh";
    j.call(
        2,
        "e1",
        "edit_file",
        json!({"path": path, "old": "pull", "new": "pull --digest"}),
        json!({"text": "ok", "facts": {
            "edit": {"path": path, "added": 2, "removed": 1},
            "diff": {"path": path, "hunks": [
                {"old_start": 10, "old_lines": 3, "new_start": 10, "new_lines": 4,
                 "lines": [" set -e", "-docker pull \"$IMAGE\"", "+digest=$(cat .previous)",
                    "+docker pull \"$IMAGE@$digest\"", " docker service update"]}]}}}),
    );
    j.call(
        4,
        "e2",
        "edit_file",
        json!({"path": "/work/deploy/missing.sh", "old": "a", "new": "b"}),
        json!({"text": "no such file", "failed": true}),
    );
    j.call(
        6,
        "r1",
        "read_file",
        json!({"path": "/work/deploy/README.md"}),
        json!({"text": "x", "skipped": true}),
    );
    j.push(
        8,
        "message",
        json!({"role": "assistant", "text": "The script pins the digest now."}),
    );
    j.call(
        10,
        "m1",
        "mcp__github__create_issue",
        json!({"title": "Pin rollback digests"}),
        json!({"text": "created #42"}),
    );
    j.call(
        12,
        "m2",
        "mcp_search",
        json!({"query": "deploy issues"}),
        json!({"text": "3 tools"}),
    );
    j.call(
        14,
        "p1",
        "plan",
        json!({"title": "Pin the rollback", "steps": [
            {"text": "pin the digest", "status": "done"},
            {"text": "file the follow-up", "status": "done"},
            {"text": "check staging", "status": "in_progress"}]}),
        json!({"text": "Plan recorded: 2 of 3 done.", "facts": {"plan": {"title": "Pin the rollback",
            "steps": [{"text": "pin the digest", "status": "done"},
                {"text": "file the follow-up", "status": "done"},
                {"text": "check staging", "status": "in_progress"}]}}}),
    );
    j
}
