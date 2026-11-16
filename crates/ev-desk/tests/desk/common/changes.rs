//! The server's side of Changes for the fixture: each request for a
//! session's changes waits until the test answers it.

use std::sync::{Arc, Mutex};

use ev_live::{FileChange, RequestError, SessionKey};

type Reply = tokio::sync::oneshot::Sender<Result<Vec<FileChange>, RequestError>>;

/// The changes requests asked for and not answered: the session, and where
/// to answer.
pub type Asks = Arc<Mutex<Vec<(String, Option<Reply>)>>>;

/// A request the fixture took: it waits for [`super::Bus::answer_changes`].
pub fn ask(
    asks: &Asks,
    session: &SessionKey,
) -> ev_live::BoxFuture<'static, Result<Vec<FileChange>, RequestError>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    asks.lock()
        .expect("changes")
        .push((session.id.to_string(), Some(tx)));
    Box::pin(async move {
        rx.await
            .unwrap_or_else(|_| Err(RequestError::new("nobody answered")))
    })
}

impl super::Bus {
    /// The sessions whose changes were asked for, in order.
    pub fn changes_calls(&self) -> Vec<String> {
        let asks = self.changes.lock().expect("changes");
        asks.iter().map(|(id, _)| id.clone()).collect()
    }

    /// Answers the `n`th changes request.
    pub fn answer_changes(&self, n: usize, answer: Result<Vec<FileChange>, &str>) {
        let tx = self.changes.lock().expect("changes")[n]
            .1
            .take()
            .expect("answered once");
        let _ = tx.send(answer.map_err(RequestError::new));
    }
}

/// A net change of `path` that turns `old` into `new`, one line each.
pub fn net(path: &str, old: &str, new: &str) -> FileChange {
    FileChange {
        path: path.into(),
        edits: 1,
        added: 1,
        removed: 1,
        net: Some(ev_protocol::DiffFacts {
            path: path.into(),
            hunks: vec![ev_protocol::Hunk {
                old_start: 1,
                old_lines: 1,
                new_start: 1,
                new_lines: 1,
                section: String::new(),
                lines: vec![format!("-{old}"), format!("+{new}")],
            }],
            more: 0,
        }),
        ..FileChange::default()
    }
}

/// A finished session in `/w` called `title` whose one turn edits each of
/// `edits` (a path under `/w`, lines added) with `edit_file`, each with
/// a one-hunk diff.
pub fn journal(title: &str, edits: &[(&str, u64)]) -> String {
    use serde_json::json;
    let mut lines = vec![
        json!({"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{
            "id":"0123456789abcdef0123456789abcdef","cwd":"/w","title":title,
            "settings":{"model":"m","permissions":"ask"}}})
        .to_string(),
    ];
    let mut seq = 1;
    let mut push = |kind: &str, body: serde_json::Value| {
        seq += 1;
        let mut line = json!({"seq": seq, "time": "2026-10-18T10:00:00Z", "type": kind});
        line[kind.replace('.', "_")] = body;
        lines.push(line.to_string());
    };
    push(
        "input",
        json!({"id": "i0", "text": "change things", "mode": "queue"}),
    );
    push("turn.start", json!({"id": "t0"}));
    push(
        "message",
        json!({"role": "user", "text": "change things", "input": "i0"}),
    );
    for (n, (path, added)) in edits.iter().enumerate() {
        let id = format!("e{n}");
        let path = format!("/w/{path}");
        push(
            "message",
            json!({"role": "assistant", "tool_calls": [{"id": id, "name": "edit_file",
                "arguments": {"path": path, "old": "a", "new": "b"}}]}),
        );
        let added_lines: Vec<String> = (0..*added).map(|i| format!("+line {i}")).collect();
        let mut hunk = vec!["-old".to_owned()];
        hunk.extend(added_lines);
        push(
            "message",
            json!({"role": "tool", "tool_call_id": id, "text": "edited",
                "facts": {"edit": {"path": path, "added": added, "removed": 1},
                    "diff": {"path": path, "hunks": [{"old_start": 1, "old_lines": 1,
                        "new_start": 1, "new_lines": added, "lines": hunk}]}}}),
        );
    }
    push("message", json!({"role": "assistant", "text": "done"}));
    push(
        "turn.end",
        json!({"id": "t0", "status": "done", "usage": {"input_tokens": 10, "output_tokens": 5}}),
    );
    lines.join("\n")
}

/// A net change of `path` that adds `lines` lines of code: a long diff.
pub fn long_net(path: &str, lines: usize) -> FileChange {
    let added: Vec<String> = (0..lines)
        .map(|n| format!("+    let value_{n} = compute({n}, &table); // line {n}"))
        .collect();
    FileChange {
        path: path.into(),
        edits: 1,
        added: lines as u64,
        removed: 0,
        net: Some(ev_protocol::DiffFacts {
            path: path.into(),
            hunks: vec![ev_protocol::Hunk {
                old_start: 0,
                old_lines: 0,
                new_start: 1,
                new_lines: lines as u64,
                section: String::new(),
                lines: added,
            }],
            more: 0,
        }),
        ..FileChange::default()
    }
}
