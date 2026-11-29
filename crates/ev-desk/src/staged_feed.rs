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
    /// Shell calls whose lines preview their scripts.
    Shell,
    /// Activity groups and thoughts.
    Groups,
    /// Missing credentials on a prompt and a compaction request.
    Credentials,
    /// synthetic approval history and a current journal-waiting decision.
    Approvals,
    /// synthetic completed disclosures and a historical waiting question.
    Questions,
    /// synthetic MCP display labels and a colliding relayed approval.
    McpApprovals,
    /// A repeated historical recall with facts beyond the preview.
    Recalls,
}

/// The id of every staged feed's session.
pub const ID: &str = "0123456789abcdef0123456789abcdef";

/// The journal of `world`.
pub fn journal(world: FeedWorld) -> Journal {
    match world {
        FeedWorld::Turns => turns(),
        FeedWorld::Answers => answers(),
        FeedWorld::Tools => tools(),
        FeedWorld::Shell => shell(),
        FeedWorld::Groups => groups(),
        FeedWorld::Credentials => credentials(),
        FeedWorld::Approvals => approvals(),
        FeedWorld::Questions => questions(),
        FeedWorld::McpApprovals => mcp_approvals(),
        FeedWorld::Recalls => recalls(),
    }
}

/// The staged source of `world`, and its session.
pub fn staged(world: FeedWorld) -> (Staged, SessionKey) {
    let text = journal(world).text();
    let (title, status) = match world {
        FeedWorld::Turns => ("Turns and notes", SessionStatus::Idle),
        FeedWorld::Answers => ("Answers", SessionStatus::Running),
        FeedWorld::Tools => ("Tool calls", SessionStatus::Running),
        FeedWorld::Shell => ("Shell previews", SessionStatus::Idle),
        FeedWorld::Groups => ("Activity groups", SessionStatus::Running),
        FeedWorld::Credentials => ("Connection key recovery", SessionStatus::Idle),
        FeedWorld::Approvals => ("Approval states (synthetic)", SessionStatus::Running),
        FeedWorld::Questions => ("Question states (synthetic)", SessionStatus::Idle),
        FeedWorld::McpApprovals => ("Remote approvals (synthetic)", SessionStatus::Running),
        FeedWorld::Recalls => ("Recalled memories", SessionStatus::Idle),
    };
    let (staged, key) = crate::staged::single(crate::staged::read(&text), title, status);
    match world {
        FeedWorld::Answers => (staged.streaming(STREAMING), key),
        FeedWorld::Approvals => (staged.controlled_by("terminal").accepting_approvals(), key),
        FeedWorld::Turns
        | FeedWorld::Tools
        | FeedWorld::Shell
        | FeedWorld::Groups
        | FeedWorld::Credentials
        | FeedWorld::Questions
        | FeedWorld::McpApprovals
        | FeedWorld::Recalls => (staged, key),
    }
}

fn recalls() -> Journal {
    let mut journal = Journal::new(json!({"title": "Recalled memories"}));
    journal.push(1, "turn.start", json!({"id": "t1"}));
    let mut facts = vec![
        json!({"id": "memory-1", "level": "project", "text": "Run tests with TZ=UTC."}),
        json!({"id": "memory-2", "level": "machine", "text": "Reuse the Rust build cache."}),
        json!({"id": "memory-3", "level": "session", "text": "Check the narrow layout in both themes."}),
    ];
    for index in 4..256 {
        facts.push(json!({
            "id": format!("memory-{index}"),
            "level": "project",
            "text": format!("Recorded test note {index}."),
        }));
    }
    facts.push(json!({
        "id": "memory-256",
        "level": "machine",
        "text": format!("{} Final recorded byte.", "Full café recall. ".repeat(100)),
    }));
    let message = json!({
        "role": "user",
        "text": "[ev memory] Recorded synthetic facts.",
        "memory": {"facts": facts, "more": 13},
    });
    // a turn shows one recall line, so the two recalls are in two turns
    journal.push(1, "message", message.clone());
    journal.push(
        2,
        "message",
        json!({"role": "user", "text": "Review the changes."}),
    );
    journal.push(
        3,
        "message",
        json!({"role": "assistant", "text": "I checked the tests and the narrow layout."}),
    );
    journal.push(4, "turn.end", json!({"id": "t1", "status": "done"}));
    journal.push(5, "turn.start", json!({"id": "t2"}));
    journal.push(5, "message", message);
    journal.push(
        6,
        "message",
        json!({"role": "user", "text": "Check it once more."}),
    );
    journal.push(
        7,
        "message",
        json!({"role": "assistant", "text": "Still passing."}),
    );
    journal.push(8, "turn.end", json!({"id": "t2", "status": "done"}));
    journal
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

fn credentials() -> Journal {
    let mut j = Journal::new(json!({"title": "Connection key recovery"}));
    j.turn(
        1, (0, 1), "Deploy the staging build.", "",
        json!({"status": "error", "error": "no key", "reason": "credentials", "connection": "anthropic-work"}),
    );
    j.push(
        2,
        "input",
        json!({"id": "compact", "mode": "queue", "compact": true}),
    );
    j.push(2, "turn.start", json!({"id": "t2"}));
    j.push(
        2,
        "discard",
        json!({"input": "compact", "reason": "compaction requested"}),
    );
    j.push(
        3,
        "turn.end",
        json!({"id": "t2", "status": "error", "error": "no key",
        "reason": "credentials", "connection": "work-enterprise-connection-with-a-long-name"}),
    );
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

/// A turn's input, start and prompt.
fn opened(j: &mut Journal, prompt: &str) {
    j.push(
        0,
        "input",
        json!({"id": "i1", "text": prompt, "mode": "queue"}),
    );
    j.push(0, "turn.start", json!({"id": "t1"}));
    j.push(
        0,
        "message",
        json!({"role": "user", "text": prompt, "input": "i1"}),
    );
}

fn shell() -> Journal {
    let mut j = Journal::new(json!({"title": "Shell previews"}));
    opened(&mut j, "Check the deploy scripts.");
    let scripts = [
        "set -e\ncargo fmt --check\ncargo test -p ev-session",
        "rg needle src | head -20 && echo found",
        "sleep 1 &\ncargo test",
        "for f in *.sh; do shellcheck \"$f\"; done\necho checked",
        "cat <<'EOF' > notes.txt\nrollback pinned\nEOF\necho saved",
        "python3 -u - <<'PY'\nprint('hi')\nPY",
        "LONG_ENVIRONMENT=literal cargo test --all",
        "echo a\necho b\necho c\necho d\necho e",
        "for f in a b\ndo echo \"$f\"; done",
    ];
    for (n, script) in scripts.iter().enumerate() {
        j.call(
            1,
            &format!("c{n}"),
            "shell",
            json!({"action": "run", "command": script}),
            json!({"text": "{\"exit_code\":0,\"output\":\"ok\\n\"}",
                "facts": {"shell": {"id": format!("sh{n}"), "exit_code": 0, "output_lines": 1}}}),
        );
    }
    j.push(
        3,
        "message",
        json!({"role": "assistant", "text": "Every script checks out."}),
    );
    j.push(4, "turn.end", json!({"id": "t1", "status": "done"}));
    j
}

fn thought(j: &mut Journal, segment: &str, text: &str, end: Option<Value>) {
    j.push(
        1,
        "thinking",
        json!({"op": "delta", "turn": "t1", "segment": segment, "delta": text}),
    );
    if let Some(mut end) = end {
        end["op"] = json!("end");
        end["turn"] = json!("t1");
        end["segment"] = json!(segment);
        for flag in ["truncated", "interrupted"] {
            if end.get(flag).is_none() {
                end[flag] = json!(false);
            }
        }
        j.push(2, "thinking", end);
    }
}

fn groups() -> Journal {
    let mut j = Journal::new(json!({"title": "Activity groups"}));
    opened(&mut j, "Find why the nightly import fails.");
    thought(
        &mut j,
        "s0",
        "The import reads the ledger first.",
        Some(json!({"duration_ms": 3200})),
    );
    j.call(
        2,
        "e1",
        "edit_file",
        json!({"path": "/elsewhere/import.rs"}),
        json!({"text": "ok", "facts": {"edit": {"path": "/elsewhere/import.rs", "added": 5, "removed": 2}},
            "run": {"start": "2026-10-18T10:00:02Z", "duration_ms": 1500}}),
    );
    j.call(
        4,
        "c1",
        "shell",
        json!({"command": "cargo test -p import"}),
        json!({"text": "failed", "facts": {"shell": {"id": "", "exit_code": 1}},
            "run": {"start": "2026-10-18T10:00:10Z", "duration_ms": 2500}}),
    );
    j.push(
        14,
        "message",
        json!({"role": "assistant", "text": "The test fails on the ledger's time zone."}),
    );
    thought(
        &mut j,
        "s1",
        "Check the zone.",
        Some(json!({"duration_ms": 450})),
    );
    thought(
        &mut j,
        "s2",
        "A long thought.",
        Some(json!({"duration_ms": 5000, "truncated": true})),
    );
    j.push(
        16,
        "message",
        json!({"role": "assistant", "text": "Now running it under UTC."}),
    );
    j.call(
        18,
        "c2",
        "shell",
        json!({"command": "TZ=UTC cargo test -p import"}),
        json!({"text": "ok", "facts": {"shell": {"id": "", "exit_code": 0}}}),
    );
    j.call(
        20,
        "c3",
        "shell",
        json!({"command": "cargo test --all"}),
        Value::Null,
    );
    j
}

/// known synthetic history; no command is executed by this source.
fn approvals() -> Journal {
    let mut j = Journal::new(json!({"title":"Approval states (synthetic)"}));
    j.push(0, "turn.start", json!({"id":"old"}));
    j.push(
        0,
        "message",
        json!({"role":"user", "text":"Earlier approval."}),
    );
    j.call(
        1,
        "old-call",
        "shell",
        json!({"action":"run", "command":"echo old"}),
        Value::Null,
    );
    j.push(
        2,
        "approval",
        json!({"id":"old", "call_id":"old-call", "tool":"shell", "effect":"echo old in /w"}),
    );
    j.push(3, "turn.end", json!({"id":"old", "status":"interrupted"}));
    j.push(4, "turn.start", json!({"id":"current"}));
    j.push(
        4,
        "message",
        json!({"role":"user", "text":"Review pending work."}),
    );
    for (n, approved, reason) in [(0, true, ""), (1, false, ""), (2, false, "policy denied")] {
        let call = format!("finished-{n}");
        let command = format!("echo check-{n}");
        j.call(
            5 + n * 4,
            &call,
            "shell",
            json!({"action":"run", "command":command}),
            Value::Null,
        );
        j.push(
            6 + n * 4,
            "approval",
            json!({"id":call, "call_id":call, "tool":"shell", "effect":format!("{command} in /w")}),
        );
        j.push(
            7 + n * 4,
            "decision",
            json!({"approval":call, "approved":approved, "reason":reason}),
        );
        j.push(8 + n * 4, "message", json!({"role":"tool", "tool_call_id":call, "text":if approved { "done" } else { "not run" }, "skipped":!approved}));
    }
    j.call(
        18,
        "pending-call",
        "shell",
        json!({"action":"run", "command":"cargo test -p ev-desk"}),
        Value::Null,
    );
    j.push(19, "approval", json!({"id":"pending", "call_id":"pending-call", "tool":"shell",
        "effect":"cargo test -p ev-desk in /w\ncheck the composer behavior\ncheck stale approval targets\ncheck question disclosures\ninspect the resulting changes\nwait for review before publication"}));
    j
}

fn questions() -> Journal {
    let mut j = Journal::new(json!({"title":"Question states (synthetic)"}));
    j.push(0, "turn.start", json!({"id":"old"}));
    j.push(
        0,
        "message",
        json!({"role":"user", "text":"Earlier request."}),
    );
    let waiting = json!([{"question":"Should the earlier request continue?"}]);
    j.call(
        1,
        "old-question",
        "ask",
        json!({"questions":waiting}),
        Value::Null,
    );
    j.push(
        2,
        "question",
        json!({"id":"waiting", "call_id":"old-question", "questions":waiting}),
    );
    j.push(3, "turn.end", json!({"id":"old", "status":"interrupted"}));
    j.push(4, "turn.start", json!({"id":"current"}));
    j.push(
        4,
        "message",
        json!({"role":"user", "text":"Review the recorded answers."}),
    );
    for (n, id, queries, answers, reason) in [
        (
            0,
            "answered",
            json!([{"question":"Which implementation keeps the complete recovery guidance visible in the reading column?"}, {"question":"What else?"}]),
            json!([{"text":"Keep the existing implementation and preserve every part of this answer as it wraps within the narrow reading column."}, {}]),
            "",
        ),
        (
            1,
            "withdrawn",
            json!([{"question":"Should another run begin before these checks are reviewed?"}]),
            json!([]),
            "changed direction",
        ),
        (
            2,
            "empty",
            json!([{"question":"Should the final check run?"}]),
            json!([]),
            "",
        ),
    ] {
        j.call(
            5 + n * 4,
            id,
            "ask",
            json!({"questions":queries}),
            Value::Null,
        );
        j.push(
            6 + n * 4,
            "question",
            json!({"id":id, "call_id":id, "questions":queries}),
        );
        j.push(
            7 + n * 4,
            "answer",
            json!({"question":id, "answers":answers, "reason":reason}),
        );
        j.push(
            8 + n * 4,
            "message",
            json!({"role":"tool", "tool_call_id":id, "text":"recorded"}),
        );
    }
    j.push(18, "turn.end", json!({"id":"current", "status":"done"}));
    j
}

/// all commands remain refused; the last approval is genuinely pending.
fn mcp_approvals() -> Journal {
    let mut j = Journal::new(json!({"title":"Remote approvals (synthetic)"}));
    j.push(0, "turn.start", json!({"id":"old-mcp"}));
    j.call(
        1,
        "encoded",
        "mcp__warehouse__lookup",
        json!({}),
        Value::Null,
    );
    j.push(2, "approval", json!({"id":"encoded","call_id":"encoded","tool":"mcp__warehouse__lookup","effect":"MCP call"}));
    j.push(
        3,
        "turn.end",
        json!({"id":"old-mcp","status":"interrupted"}),
    );
    j.push(4, "turn.start", json!({"id":"current-mcp"}));
    j.call(
        5,
        "X",
        "mcp_select_tool",
        json!({"tool":"lookup","server":"warehouse"}),
        Value::Null,
    );
    j.push(
        6,
        "approval",
        json!({"id":"selection","call_id":"X","tool":"mcp_select_tool","effect":"MCP call"}),
    );
    j.push(
        7,
        "decision",
        json!({"approval":"selection","approved":true}),
    );
    j.push(
        8,
        "message",
        json!({"role":"tool","tool_call_id":"X","text":"selected"}),
    );
    j.push(9, "approval", json!({"id":"relay","delegation":"child","call_id":"X","tool":"mcp_select_tool","effect":"child MCP call"}));
    j.push(10, "decision", json!({"approval":"relay","approved":false}));
    j.call(11, "search", "mcp_search", json!({"query":"Find a remote tool that reviews every release regression and keeps the complete catalog search query available for inspection"}), Value::Null);
    j.push(12, "approval", json!({"id":"mcp-search","call_id":"search","tool":"mcp_search","effect":"MCP call: search the remote catalog"}));
    j
}
