//! Offscreen pictures of the pull request list and tab: every state, loading
//! and failure, the Changes tab, wide and narrow, light and dark.
use super::offscreen::Window;
use crate::app::Setup;
use ev_host::{Button, Event, Modifiers, Pointer, PointerKind, Scroll, ScrollUnit};
use ev_live::{
    Batch, BoxFuture, DirectoryUpdate, RequestError, SessionKey, Source,
    github_pulls::{ConversationFailure, ConversationFailureKind, Reply, Request, Scope},
};
use ev_protocol::{
    git_review::{Answer, GitHubRepository, Operation, Query, Repository},
    github_pulls::{PullChange, PullOperation, PullPhase, PullRefusal},
};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc, time::Duration};
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

fn ago(minutes: i64) -> String {
    (chrono::Utc::now() - chrono::Duration::minutes(minutes)).to_rfc3339()
}

const LONG: &str = "Tracks #2019. Manager shutdown now signals every loaded session before \
waiting for any one of them. It still settles and closes each session in order. The bug-worker \
shutdown order and the single-session deletion sequence are unchanged.\n\n## Evidence on XPS Linux\n\n\
Base `bdcfcb7bd6e40b1bdda80233e205f6106543d337`; head `7bf48aa7534bf0d0cbd8a98e60f690e2031c98de`.\n\n\
- **Red:** the regression failed with unchanged production code (exit 101, \"not all sessions were \
cancelled before settling\"). It deliberately keeps the first session busy.\n\
- **Green:** all 15 shutdown tests passed with the fix.\n- [x] strict Clippy\n\n\
```sh\ncargo test --locked -p ev-session --lib shutdown\n```\n\n\
> The pinned `main` revision is the one that was tested.\n\n\
| Suite | Result |\n| --- | --- |\n| session | 1115 passed |\n| server | 7 passed |\n\n\
A last paragraph that only shows once the whole description is open.";

fn title(number: u64) -> &'static str {
    match number {
        42 => "session: cancel every loaded session before waiting for shutdown",
        41 => "desk: keep the selected worktree on refresh",
        40 => "server: bound the warm pull request page",
        39 => "docs: describe the monitor window",
        38 => "protocol: name the head branch of a pull request",
        _ => "voice: split admission and journal handling",
    }
}

fn state_of(number: u64) -> &'static str {
    match number {
        41 => "draft",
        40 => "merged",
        39 => "closed",
        _ => "open",
    }
}

fn item(number: u64) -> Value {
    json!({
        "number": number, "title": title(number), "state": state_of(number),
        "author": {"login": if number == 41 { "maya" } else { "cirocosta" }},
        "created_at": ago(12 + (42 - number.cast_signed()) * 900),
        "updated_at": ago(4 + (42 - number.cast_signed()) * 700),
    })
}

fn conversation(number: u64) -> Value {
    let mut item = item(number);
    let rich = number == 42;
    item["body"] = json!(if rich {
        LONG
    } else {
        "Keeps the change small."
    });
    item["head"] = json!({"ref": "dot/2019-shutdown-cancel-all", "label": "cirocosta:dot/2019-shutdown-cancel-all"});
    item["base"] = json!({"ref": "main", "label": "cirocosta:main"});
    item["additions"] = json!(51);
    item["mergeable_state"] = json!(if rich { "unstable" } else { "blocked" });
    item["actions"] = json!({"comment": true, "approve": matches!(number, 41 | 36), "merge": matches!(number, 42 | 36)});
    item["deletions"] = json!(3);
    item["labels"] = json!(if rich { vec!["desk", "server"] } else { vec![] });
    item["requested_reviewers"] = json!(if number == 41 { vec!["riley"] } else { vec![] });
    if number == 40 {
        item["merged_at"] = json!(ago(90));
        item["merged_by"] = json!({"login": "cirocosta"});
    }
    if number == 39 {
        item["closed_at"] = json!(ago(200));
    }
    let checks = match number {
        42 => json!({"total": 5, "items": [
            {"name": "fmt and clippy", "outcome": "passed", "url": "https://github.com/x/y/actions/1"},
            {"name": "test (linux)", "outcome": "failed", "url": "https://github.com/x/y/actions/2"},
            {"name": "test (macos)", "outcome": "pending", "url": "https://github.com/x/y/actions/3"},
            {"name": "docs", "outcome": "passed", "url": null},
            {"name": "release build", "outcome": "skipped", "url": null},
        ]}),
        40 => {
            json!({"total": 12, "items": (0..12).map(|n| json!({"name": format!("job {n}"), "outcome": "passed", "url": null})).collect::<Vec<_>>()})
        }
        _ => json!({"total": 0, "items": []}),
    };
    let commits = json!({"total": 2, "items": [
        {"sha": "a".repeat(40), "subject": "session: signal all loaded sessions before shutdown waits", "author": "cirocosta", "committed_at": ago(11)},
        {"sha": "b".repeat(40), "subject": "session: cover a busy first session", "author": "cirocosta", "committed_at": ago(9)},
    ]});
    let (comments, reviews, threads) = if rich {
        (
            json!([
                {"author":{"login":"eli"},"body":"Verified the same order on both machines. The `select` check needs [the route](https://example.com/route) to stay current.","created_at":ago(8)},
            ]),
            json!([
                {"author":{"login":"riley"},"state":"COMMENTED","body":"","submitted_at":ago(7)},
                {"author":{"login":"riley"},"state":"APPROVED","body":"","submitted_at":ago(3)},
                {"author":{"login":"sam"},"state":"CHANGES_REQUESTED","body":"Please cover the narrow layout.","submitted_at":ago(5)},
            ]),
            json!([
                {"path":"crates/ev-session/src/manager/shutdown.rs","line":42,"resolved":false,"outdated":false,"html_url":"https://github.com/example/ev/pull/42#discussion_r123","comments":[
                    {"author":{"login":"riley"},"body":"Keep this check tied to the selected route.","created_at":ago(6)},
                    {"author":{"login":"cirocosta"},"body":"Covered by the route fence in `select`.","created_at":ago(4)},
                ]},
                {"path":"docs/desk.md","original_line":12,"resolved":true,"outdated":true,"comments":[
                    {"author":{"login":"sam"},"body":"An outdated anchor stays readable.","created_at":ago(10)},
                ]},
            ]),
        )
    } else {
        (json!([]), json!([]), json!([]))
    };
    json!({
        "repository": "example/ev", "item": item, "complete": true,
        "viewer": {"login": "cirocosta"}, "merge_methods": ["squash", "merge", "rebase"],
        "head_sha": "1".repeat(40), "base_sha": "2".repeat(40),
        "commits": commits, "checks": checks,
        "comments": comments, "reviews": reviews, "threads": threads,
    })
}

fn files() -> Value {
    let patch = "@@ -40,6 +40,9 @@ impl Manager {\n     pub fn shutdown(&self) {\n         let sessions = self.loaded();\n-        for session in &sessions {\n-            session.cancel();\n+        // signal every session before waiting on any of them\n+        for session in &sessions {\n+            session.cancel();\n+        }\n+        for session in &sessions {\n             session.settle();\n         }\n     }";
    let file = |path: &str, status: &str, added: u64, removed: u64| {
        json!({"path": path, "status": status, "additions": added, "deletions": removed,
               "patch_state": "available", "patch": patch})
    };
    json!({
        "repository": "example/ev", "number": 42, "page": 1, "next": null,
        "head_sha": "1".repeat(40), "base_sha": "2".repeat(40),
        "items": [
            file("crates/ev-session/src/manager/shutdown.rs", "modified", 6, 3),
            file("crates/ev-session/src/manager/tests.rs", "added", 45, 0),
            file("docs/sessions.md", "modified", 2, 1),
        ]
    })
}

/// GitHub as the pictures need it; `refused`: it does not list.
struct Fixture {
    refused: bool,
}

impl Source for Fixture {
    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let _ = out
                .send(DirectoryUpdate::Listing {
                    machine: "".into(),
                    sessions: Vec::new(),
                })
                .await;
            cancel.cancelled().await;
        })
    }

    fn follow(
        &self,
        _: SessionKey,
        _: u64,
        cancel: CancellationToken,
        _: Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }

    fn git_review(
        &self,
        _: Arc<str>,
        query: Query,
    ) -> BoxFuture<'static, Result<Answer, RequestError>> {
        let answer = match query.operation {
            Operation::Discover => Answer::Repository(Repository {
                root: query.root,
                branch: Some("refs/heads/main".into()),
                head: Some("1".repeat(40)),
                ..Repository::default()
            }),
            _ => return Box::pin(async { Err(RequestError::new("not staged")) }),
        };
        Box::pin(async { Ok(answer) })
    }

    fn github_pulls(
        &self,
        machine: Arc<str>,
        request: Request,
    ) -> BoxFuture<'static, Result<Reply, RequestError>> {
        let reply = match request {
            Request::Resolve(_) => Reply::Resolved(Scope {
                repository: GitHubRepository {
                    web_url: "https://github.com".into(),
                    owner: "example".into(),
                    name: "ev".into(),
                },
                machine,
                route: ev_live::DirectoryRoute::staged().0,
            }),
            Request::Page(..) if self.refused => {
                return Box::pin(async {
                    Err(RequestError::new(
                        "GitHub is not configured on this server; add github.json to its configuration directory",
                    ))
                });
            }
            Request::Page(..) => Reply::Page(
                serde_json::from_value(json!({
                    "repository": "example/ev", "source": "warm", "has_more": false,
                    "items": (36..=42).rev().map(item).collect::<Vec<_>>(),
                }))
                .expect("page"),
            ),
            Request::Conversation(_, 38) => return Box::pin(std::future::pending()),
            Request::Conversation(_, 37) => Reply::ConversationFailed(ConversationFailure {
                kind: ConversationFailureKind::Transient,
                message: "GitHub did not answer in time. Try again in a moment.".into(),
            }),
            Request::Conversation(_, number) => {
                Reply::Conversation(serde_json::from_value(conversation(number)).expect("detail"))
            }
            Request::Operation(_, id) => Reply::Written(ev_protocol::github_pulls::PullOperation {
                id,
                phase: ev_protocol::github_pulls::PullPhase::Unknown,
                error: None,
            }),
            Request::Write(_, write) => {
                let (phase, error) = match write.change {
                    PullChange::Comment { .. } => (PullPhase::Unknown, None),
                    _ => (
                        PullPhase::Rejected,
                        Some(PullRefusal {
                            message: "the pull request has new commits; nothing was sent".into(),
                        }),
                    ),
                };
                Reply::Written(PullOperation {
                    id: write.id,
                    phase,
                    error,
                })
            }
            Request::Files(..) => Reply::Files(serde_json::from_value(files()).expect("files")),
        };
        Box::pin(async { Ok(reply) })
    }
}

fn settle(window: &mut Window) {
    for _ in 0..30 {
        window.draw();
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// Clicks the last node with `label`, when there is one.
fn click(window: &mut Window, label: &str) -> bool {
    let Some(rect) = window
        .script
        .handler()
        .geometry()
        .iter()
        .filter(|node| node.label() == label)
        .last()
        .map(|node| node.rect())
    else {
        return false;
    };
    for kind in [PointerKind::Down, PointerKind::Up] {
        window.send(Event::Pointer(Pointer {
            kind,
            position: (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0),
            button: Some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: ev_host::Time::default(),
        }));
        window.draw();
    }
    window.send(Event::Pointer(Pointer {
        kind: PointerKind::Moved,
        position: (1.0, 1.0),
        button: None,
        clicks: 0,
        modifiers: Modifiers::NONE,
        time: ev_host::Time::default(),
    }));
    settle(window);
    true
}

fn open(width: u16, height: u16, dark: bool) -> Window {
    listed(width, height, dark, false)
}

fn listed(width: u16, height: u16, dark: bool, refused: bool) -> Window {
    let source = Arc::new(Fixture { refused });
    let mut window = Window::new(Setup::new(source), width, height, dark);
    window.desk().open_local_review("/work/ev".into());
    settle(&mut window);
    assert!(click(&mut window, "Pull Requests"));
    window
}

fn pull(width: u16, height: u16, dark: bool, number: u64) -> Window {
    let mut window = open(width, height, dark);
    assert!(click(&mut window, &format!("#{number} {}", title(number))));
    window
}

/// Every scene in one size and ink. Each has its own test, so the four
/// draw side by side.
#[allow(clippy::too_many_lines)] // one scene after another
fn capture(size: &str, width: u16, ink: &str, dark: bool) {
    let output = std::env::var_os("EV_PULLS_CAPTURE").expect("capture directory");
    let output = Path::new(&output);
    std::fs::create_dir_all(output).unwrap();
    let save = |window: &mut Window, name: &str| {
        window.save(output, &format!("{size}-{ink}-{name}"));
    };
    let mut window = open(width, 760, dark);
    save(&mut window, "01-list");
    let mut window = pull(width, 760, dark, 42);
    save(&mut window, "02-open");
    if click(&mut window, "1 of 5 checks failed") {
        save(&mut window, "03-checks");
        click(&mut window, "1 of 5 checks failed");
    }
    let mut window = pull(width, 1900, dark, 42);
    save(&mut window, "04-open-whole");
    if click(&mut window, "View more") {
        save(&mut window, "05-more");
    }
    let mut window = pull(width, 760, dark, 42);
    window.send(Event::Scroll(
        Scroll::new((0.0, -600.0), ScrollUnit::Pixels)
            .with_position((f32::from(width) / 2.0, 500.0)),
    ));
    settle(&mut window);
    save(&mut window, "06-scrolled");
    for (name, number) in [
        ("07-draft", 41),
        ("08-merged", 40),
        ("09-closed", 39),
        ("10-loading", 38),
        ("11-failed", 37),
    ] {
        let mut window = pull(width, 760, dark, number);
        save(&mut window, name);
    }
    let mut window = pull(width, 760, dark, 42);
    assert!(click(&mut window, "Changes"));
    save(&mut window, "12-changes");
    let mut window = listed(width, 760, dark, true);
    save(&mut window, "13-list-failed");
    let mut window = pull(width, 760, dark, 42);
    assert!(click(&mut window, "Write a comment…"));
    window.send(Event::Text(
        ev_host::TextEvent::Commit(
            "The shutdown order reads well now.\n\nOne question: does the bug worker still \
             close last when the first session never settles, or does it wait behind it?"
                .into(),
        ),
        ev_host::Time::default(),
    ));
    settle(&mut window);
    save(&mut window, "14-comment");
    assert!(click(&mut window, "Comment"));
    save(&mut window, "15-lost");
    let mut window = pull(width, 760, dark, 42);
    assert!(click(&mut window, "Squash and merge"));
    window.script.advance(Duration::from_millis(600));
    settle(&mut window);
    save(&mut window, "16-confirm");
    assert!(click(&mut window, "Squash and merge"));
    save(&mut window, "17-refused");
    let mut window = pull(width, 760, dark, 36);
    save(&mut window, "18-blocked");
}

#[test]
#[ignore = "explicit offscreen Metal capture; EV_PULLS_CAPTURE names the output directory"]
fn pulls_captures_wide_light() {
    capture("wide", 1180, "light", false);
}

#[test]
#[ignore = "explicit offscreen Metal capture; EV_PULLS_CAPTURE names the output directory"]
fn pulls_captures_wide_dark() {
    capture("wide", 1180, "dark", true);
}

#[test]
#[ignore = "explicit offscreen Metal capture; EV_PULLS_CAPTURE names the output directory"]
fn pulls_captures_narrow_light() {
    capture("narrow", 620, "light", false);
}

#[test]
#[ignore = "explicit offscreen Metal capture; EV_PULLS_CAPTURE names the output directory"]
fn pulls_captures_narrow_dark() {
    capture("narrow", 620, "dark", true);
}
