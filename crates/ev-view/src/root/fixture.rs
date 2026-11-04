//! Listings of sessions for the sidebar's checks and timings: about
//! 300 sessions in many projects, some waiting for the reader, some
//! running, a third archived.

use ev_client::{Client, Endpoint, Server, SessionInfo};

use crate::feed::MachineSessions;

pub const SESSIONS: usize = 300;
pub const PROJECTS: usize = 24;
/// The machines of [`machines`].
const MACHINES: [&str; 3] = ["mac", "xps", "gcp-tokyo-01"];

/// The id of the organizational project fixture project `p` stands for.
pub fn project_id(p: usize) -> String {
    format!("{:032x}", 0xc0de_0000 + p)
}

/// The organizational catalog naming every fixture project.
#[cfg(test)]
pub fn work_projects() -> Vec<ev_client::WorkProject> {
    (0..PROJECTS)
        .map(|p| ev_client::WorkProject {
            id: project_id(p),
            name: format!("x/project-{p}"),
            description: None,
            archived: false,
        })
        .collect()
}

/// A root with no session open and a closed feed: the sender drops
/// with the unbound `_`, so no listing ever arrives.
#[cfg(test)]
pub fn root(seen: crate::attention::Seen, cx: &mut ev_gui::Context<super::Root>) -> super::Root {
    let (_, rx) = async_channel::bounded(1);
    super::Root::with_feed(None, rx, seen, cx)
}

pub fn at(minutes_ago: i64) -> ev_protocol::Time {
    (chrono::Utc::now() - chrono::Duration::minutes(minutes_ago)).fixed_offset()
}

/// A session of a varied listing: a few wait for the reader, some run,
/// some finished unread, a third are archived, and the rest are idle.
pub fn session(i: usize) -> SessionInfo {
    let status = match i % 30 {
        0 => "approval",
        1 => "question",
        2..=4 => "running",
        _ if i.is_multiple_of(3) => "closed",
        _ => "idle",
    };
    let ended = i64::try_from(i).unwrap_or(0) + 1;
    let mut value = serde_json::json!({
        "id": format!("{i:032x}"),
        "cwd": format!("/Users/x/workspace/project-{}", i % PROJECTS),
        "repo": format!("github.com/x/project-{}", i % PROJECTS),
        // only an explicit association files a session under a project.
        "project_id": project_id(i % PROJECTS),
        "title": format!("Session {i} with a title long enough to truncate in the sidebar"),
        "status": status,
        "created": at(ended),
        "updated": at(ended),
        "controller": if i.is_multiple_of(7) { "ev-term-1" } else { "" },
        "model": "gpt-6", "effort": "high",
        "ended": {"time": at(ended), "status": if i.is_multiple_of(11) { "error" } else { "done" }},
        "plan": {"title": "Ship", "steps": [
            {"text": "Inspect existing layout", "status": "done"},
            {"text": "Build split-screen shell", "status": "done"},
            {"text": "test", "status": "in_progress"},
            {"text": "Capture native screenshots", "status": "pending"},
            {"text": "Review and merge", "status": "pending"},
        ]},
    });
    if status == "approval" {
        value["approval"] = serde_json::json!({
            "id": "a", "tool": "shell", "effect": "run make", "hint": "make test",
        });
    }
    if status == "question" {
        value["question"] = serde_json::json!({"id": "q", "call_id": "c", "questions": [
            {"question": "Which one?", "options": [{"title": "This"}, {"title": "That"}]},
        ]});
    }
    if status == "running" {
        value["turn"] = "t".into();
        value["started"] = serde_json::to_value(at(2)).unwrap();
    }
    serde_json::from_value(value).unwrap()
}

pub fn listing(sessions: impl Iterator<Item = SessionInfo>) -> Vec<MachineSessions> {
    let client = Client::new(
        Endpoint::Socket("/nonexistent/ev.sock".into()),
        "ev-view-perf",
    );
    vec![MachineSessions {
        server: Server {
            machine: "mac".into(),
            client,
            local: true,
            host: None,
            build: String::new(),
        },
        sessions: Ok(std::sync::Arc::new(sessions.collect())),
        work_projects: Err("fixture server has no organizational catalog".into()),
        stale: None,
        heard: Some(std::time::Instant::now()),
    }]
}

/// [`SESSIONS`] sessions spread over three machines.
#[cfg(feature = "perf")]
pub fn machines() -> Vec<MachineSessions> {
    machines_with(SESSIONS)
}

/// `sessions` sessions spread over three machines.
pub fn machines_with(sessions: usize) -> Vec<MachineSessions> {
    MACHINES
        .iter()
        .enumerate()
        .map(|(m, name)| {
            let mut listed = listing((m..sessions).step_by(MACHINES.len()).map(session));
            let mut one = listed.remove(0);
            one.server.machine = (*name).to_string();
            one.server.local = m == 0;
            one
        })
        .collect()
}
