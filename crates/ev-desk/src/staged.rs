//! Staged worlds for the screenshots: a source that lists the sessions
//! it is given and replays hand-made journals into them. The firehose
//! writes plausible sessions; these are the ones that show a feature (a
//! long prompt, a tall older answer, marks in the sidebar) in a known
//! state.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use ev_live::{
    BoxFuture, DirectoryUpdate, MachineStatus, SessionKey, SessionStatus, Signal, Source, Summary,
};
use serde_json::json;
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

/// The id of the one session of the messages world that has a journal.
pub const MESSAGES_ID: &str = "0123456789abcdef0123456789abcdef";

/// A source of a directory and of journals.
pub struct Staged {
    updates: Vec<DirectoryUpdate>,
    journals: HashMap<String, Vec<ev_protocol::Event>>,
}

impl Staged {
    /// A source that lists `updates` and replays `journals` by session id.
    pub fn new(
        updates: Vec<DirectoryUpdate>,
        journals: HashMap<String, Vec<ev_protocol::Event>>,
    ) -> Self {
        Self { updates, journals }
    }
}

impl Source for Staged {
    fn follow(
        &self,
        session: SessionKey,
        _after: u64,
        cancel: CancellationToken,
        out: Sender<ev_live::Batch>,
    ) -> BoxFuture<'static, ()> {
        let events = self.journals.get(&*session.id).cloned();
        Box::pin(async move {
            let Some(events) = events else {
                let _ = out.send(ev_live::Batch::now(vec![Signal::Missing])).await;
                cancel.cancelled().await;
                return;
            };
            let mut signals = vec![Signal::Connected];
            signals.extend(events.into_iter().map(|e| Signal::Event(Box::new(e))));
            let live = serde_json::from_value(json!({
                "seq": 0, "time": "2026-10-18T12:00:00+02:00", "type": "live",
                "live": {"status": {"activity": ""}, "controller": "", "text": ""}}))
            .expect("a live frame");
            signals.push(Signal::Event(Box::new(live)));
            let _ = out.send(ev_live::Batch::now(signals)).await;
            cancel.cancelled().await;
        })
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        let updates = self.updates.clone();
        Box::pin(async move {
            for update in updates {
                let _ = out.send(update).await;
            }
            cancel.cancelled().await;
        })
    }
}

/// The events of a journal of `turns` (prompt, answer), as the server
/// writes them.
fn journal(turns: &[(String, String)]) -> Vec<ev_protocol::Event> {
    let mut lines = vec![
        json!({"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{
        "id": MESSAGES_ID, "cwd": "/work/deploy", "title": "Review the deploy script",
        "settings": {"model": "gpt-6.1-sol", "effort": "high", "permissions": "ask"}}}),
    ];
    let mut seq = 1;
    for (n, (prompt, answer)) in turns.iter().enumerate() {
        let (input, turn) = (format!("i{n}"), format!("t{n}"));
        let minute = 10 + n;
        let mut push = |kind: &str, body: serde_json::Value| {
            seq += 1;
            let mut line =
                json!({"seq": seq, "time": format!("2026-10-18T10:{minute:02}:00Z"), "type": kind});
            line[kind.replace('.', "_")] = body;
            lines.push(line);
        };
        push(
            "input",
            json!({"id": input, "text": prompt, "mode": "queue"}),
        );
        push("turn.start", json!({"id": turn}));
        push(
            "message",
            json!({"role": "user", "text": prompt, "input": input}),
        );
        push("message", json!({"role": "assistant", "text": answer}));
        push(
            "turn.end",
            json!({"id": turn, "status": "done", "usage": {"input_tokens": 2400, "output_tokens": 310}}),
        );
    }
    lines
        .into_iter()
        .map(|line| serde_json::from_value(line).expect("an event"))
        .collect()
}

fn summary(
    machine: &str,
    id: &str,
    title: &str,
    status: SessionStatus,
    updated_ms: i64,
) -> Summary {
    Summary {
        key: SessionKey::new(machine, id),
        title: title.into(),
        status,
        updated_ms,
        parent: None,
        depth: 0,
        cwd: "".into(),
        activity: "".into(),
    }
}

/// A long answer: a heading, a list, and paragraphs that talk of the
/// deploy script, so a search finds it often.
fn long_answer() -> String {
    let mut text = String::from("## What the deploy script does\n\n");
    text.push_str("The deploy script builds the image, pushes it and restarts the service. ");
    text.push_str("I read it top to bottom and found these things:\n\n");
    for item in [
        "it never checks the exit code of the deploy step",
        "the rollback path is untested, so a failed deploy leaves the service down",
        "the image tag comes from the branch name, which can collide",
        "secrets are read from the environment of the deploy host",
    ] {
        text.push_str("- ");
        text.push_str(item);
        text.push('\n');
    }
    for n in 1..=8 {
        let _ = write!(
            text,
            "\nStep {n} of the deploy: the script runs `make release` and waits for the health check to \
             pass before it moves on to the next host, which takes about a minute on each of them.\n"
        );
    }
    text
}

/// The messages world: one session of three turns. The first answer is
/// long, the second turn is short, and the last prompt is long: a reader
/// who opens it lands on a prompt that is cut, with an older answer taller
/// than 240 px above it.
pub fn messages() -> (Staged, SessionKey) {
    let prompt: String = [
        "The deploy failed on the third host. This is what I see in the log:",
        "",
        "  host-3: pushing image registry.example/app:feature-x",
        "  host-3: restarting service app",
        "  host-3: health check failed (attempt 1 of 5)",
        "  host-3: health check failed (attempt 2 of 5)",
        "  host-3: health check failed (attempt 3 of 5)",
        "  host-3: health check failed (attempt 4 of 5)",
        "  host-3: health check failed (attempt 5 of 5)",
        "  host-3: rollback started",
        "",
        "Why did it not roll back to the previous image, and what should the deploy script do?",
    ]
    .join("\n");
    let turns = vec![
        ("Review the deploy script".to_owned(), long_answer()),
        ("Thanks. Is the health check enough?".to_owned(), "Not on its own: it only proves the process answers, not that the new image serves traffic.".to_owned()),
        (prompt, "The rollback needs the previous tag, and the script does not save it. Save it before the push, and roll back to it when the deploy step fails.".to_owned()),
    ];
    let key = SessionKey::new("alpha", MESSAGES_ID);
    let listing = DirectoryUpdate::Listing {
        machine: "alpha".into(),
        sessions: vec![
            summary(
                "alpha",
                MESSAGES_ID,
                "Review the deploy script",
                SessionStatus::Idle,
                crate::showcase::NOW_MS - 3_600_000,
            ),
            summary(
                "alpha",
                "aaaa0001",
                "Explain the retry policy",
                SessionStatus::Idle,
                crate::showcase::NOW_MS - 7_200_000,
            ),
        ],
    };
    let mut journals = HashMap::new();
    journals.insert(MESSAGES_ID.to_owned(), journal(&turns));
    (Staged::new(vec![listing], journals), key)
}

/// The roster world: sessions in every mark of the sidebar, on a machine
/// that answers and one that does not.
pub fn roster() -> Staged {
    let now = crate::showcase::NOW_MS;
    let mut child = summary(
        "alpha",
        "c0000001",
        "Check the flaky test on CI",
        SessionStatus::Running,
        now - 60_000,
    );
    child.parent = Some(SessionKey::new("alpha", "p0000001"));
    child.depth = 1;
    let alpha = DirectoryUpdate::Listing {
        machine: "alpha".into(),
        sessions: vec![
            summary(
                "alpha",
                "p0000001",
                "Fix the flaky scheduler test",
                SessionStatus::Running,
                now - 30_000,
            ),
            child,
            summary(
                "alpha",
                "p0000002",
                "Approve the schema migration",
                SessionStatus::Approval,
                now - 600_000,
            ),
            summary(
                "alpha",
                "p0000003",
                "Which database for the queue?",
                SessionStatus::Question,
                now - 900_000,
            ),
            summary(
                "alpha",
                "p0000004",
                "Write the release notes",
                SessionStatus::Idle,
                now - 2_400_000,
            ),
            summary(
                "alpha",
                "p0000005",
                "Refactor the auth middleware",
                SessionStatus::Idle,
                now - 3 * 86_400_000,
            ),
            summary(
                "alpha",
                "p0000006",
                "Explore the profiler output",
                SessionStatus::Idle,
                now - 5_400_000,
            ),
        ],
    };
    let beta = DirectoryUpdate::Listing {
        machine: "beta".into(),
        sessions: vec![
            summary(
                "beta",
                "q0000001",
                "Tune the build cache",
                SessionStatus::Idle,
                now - 4_000_000,
            ),
            summary(
                "beta",
                "q0000002",
                "Port the importer to async",
                SessionStatus::Running,
                now - 1_200_000,
            ),
        ],
    };
    let lost = DirectoryUpdate::Machine {
        machine: "beta".into(),
        status: MachineStatus::Lost(Arc::from("connection refused")),
    };
    Staged::new(vec![alpha, beta, lost], HashMap::new())
}

/// The id of the session of the approval worlds.
pub const ASK_ID: &str = "fedcba9876543210fedcba9876543210";

/// A session that waits for an approval: a shell command about 300
/// characters long, with pipes and a long path (`edit` false), or an
/// edit of a file with a long path (`edit` true).
pub fn approval(edit: bool) -> (Staged, SessionKey) {
    let command = "cd /Users/dev/workspace/platform/services/billing-gateway && grep -rhoE 'host-[0-9]+: (pushing|restarting|rollback)[^\\n]*' /var/log/deploy/2026-11/*.log | sort | uniq -c | sort -rn | awk '$1 > 3 {print $2, $3}' | head -n 50 | xargs -I{} sh -c 'echo checking {}; ssh {} uptime'";
    let (prompt, call, effect) = if edit {
        (
            "Rename the retry helper everywhere it is used.",
            json!({"id": "call_edit", "name": "edit_file", "arguments": {
                "path": "/Users/dev/workspace/platform/services/billing-gateway/internal/retry/backoff_policy_test_helpers.go",
                "old_string": "func retryWithBackoff(", "new_string": "func retryWithJitter("}}),
            "edit /Users/dev/workspace/platform/services/billing-gateway/internal/retry/backoff_policy_test_helpers.go".to_owned(),
        )
    } else {
        (
            "Find out which hosts the failed deploy touched.",
            json!({"id": "call_shell", "name": "shell", "arguments": {"action": "run", "command": command,
                "yield_ms": 1000}}),
            format!("run {command} in /Users/dev/workspace/platform/services/billing-gateway"),
        )
    };
    let lines = vec![
        json!({"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{
            "id": ASK_ID, "cwd": "/Users/dev/workspace/platform",
            "settings": {"model": "gpt-6.1-sol", "effort": "high", "permissions": "ask"}}}),
        json!({"seq":2,"time":"2026-10-18T10:00:00Z","type":"input","input":{"id":"i0","text":prompt,"mode":"queue"}}),
        json!({"seq":3,"time":"2026-10-18T10:00:00Z","type":"turn.start","turn_start":{"id":"t0"}}),
        json!({"seq":4,"time":"2026-10-18T10:00:00Z","type":"message","message":{"role":"user","text":prompt,"input":"i0"}}),
        json!({"seq":5,"time":"2026-10-18T10:00:05Z","type":"message","message":{"role":"assistant",
            "tool_calls":[call.clone()]}}),
        json!({"seq":6,"time":"2026-10-18T10:00:06Z","type":"approval","approval":{
            "id":"a0","call_id": call["id"], "tool": call["name"], "effect": effect}}),
    ];
    let events: Vec<ev_protocol::Event> = lines
        .into_iter()
        .map(|line| serde_json::from_value(line).expect("an event"))
        .collect();
    let key = SessionKey::new("alpha", ASK_ID);
    let listing = DirectoryUpdate::Listing {
        machine: "alpha".into(),
        sessions: vec![summary(
            "alpha",
            ASK_ID,
            prompt,
            SessionStatus::Approval,
            crate::showcase::NOW_MS - 60_000,
        )],
    };
    let mut journals = HashMap::new();
    journals.insert(ASK_ID.to_owned(), events);
    (Staged::new(vec![listing], journals), key)
}
