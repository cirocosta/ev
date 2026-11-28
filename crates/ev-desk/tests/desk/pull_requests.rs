use ev_host::{Key, Modifiers, code};

use std::sync::Arc;
use std::time::Duration;

use ev_client::Endpoint;
use ev_desk::app::Setup;
use ev_live::{ClientConfig, ClientSource, Firehose, SessionKey, Source, Status};
use serde_json::json;

use crate::common::{Rig, calm, journal};
use crate::fake_server::{FakeServer, machine, session};

const ID: &str = "0123456789abcdef0123456789abcdef";
const CREATE: &str = "/v1/volume-sessions";

fn repo(server: &FakeServer, name: &str) -> String {
    let path = format!("/v1/github/repos/example/{name}/pulls");
    server.set_route(
        "POST",
        "/v1/git/review",
        200,
        json!({"kind":"repository","value":{"root":format!("/{name}"),"refs":[]}}),
    );
    // the fixture routes the two git-review operations by their request body
    server.set_git_hub_repository(json!({"kind":"git_hub_repository","value":{"web_url":"https://github.com","owner":"example","name":name}}));
    let item =
        json!({"number":42,"title":format!("Fix {name}"),"state":"open","author":{"login":"maya"}});
    server.set_route(
        "GET",
        &path,
        200,
        json!({"repository":format!("example/{name}"),"items":[item],"next":null}),
    );
    let mut detail = item;
    detail["body"] = json!(format!("Discussion on {name}"));
    server.set_route("GET", &format!("{path}/42"), 200, json!({"repository":format!("example/{name}"),"item":detail,"comments":[],"reviews":[],"threads":[],"complete":true}));
    server.set_route(
        "POST",
        CREATE,
        403,
        json!({"code":"forbidden","error":"Fixture records the create without creating a volume"}),
    );
    server.set_sessions(&[session(ID, name, "idle", "2026-10-18T10:00:03Z")]);
    server.set_journal(
        ID,
        journal(&[("hello", "hi")])
            .replace("\"/w\"", &format!("\"/{name}\""))
            .lines()
            .map(str::to_owned)
            .collect(),
    );
    path
}

fn wait_label(rig: &mut Rig, label: &str) {
    for _ in 0..250 {
        rig.nudge();
        if rig.center_of(label).is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("missing {label}");
}

#[test]
fn late_same_number_detail_does_not_cross_worktrees() {
    let a = FakeServer::start("alpha");
    let b = FakeServer::start("ssh:beta");
    a.set_machines(vec![
        machine("alpha", true, None),
        machine("ssh:beta", false, Some(b.path())),
    ]);
    let pulls_a = repo(&a, "alpha-only");
    let pulls_b = repo(&b, "beta-only");
    let detail_a = format!("{pulls_a}/42");
    let detail_b = format!("{pulls_b}/42");
    let held = a.hold_next_route(&detail_a);
    let local = SessionKey::new("alpha", ID);
    let remote = SessionKey::new("ssh:beta", ID);
    let mut config = ClientConfig::new("pull-requests-fixture");
    config.local = Endpoint::Socket(a.path().to_path_buf());
    let mut setup = Setup::new(Arc::new(ClientSource::new(config)));
    setup.open = vec![local.clone()];
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(calm())));
    rig.resize(1280.0, 720.0);
    for (key, server, title, detail) in [
        (&local, &a, "#42 Fix alpha-only", &detail_a),
        (&remote, &b, "#42 Fix beta-only", &detail_b),
    ] {
        rig.desk().open_session(key);
        rig.settle("selected session is live", |desk| {
            desk.active_key() == Some(key)
                && desk.feed().is_some_and(|feed| {
                    feed.snapshot().status == Status::Live && feed.snapshot().events >= 6
                })
        });
        rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
        rig.click_label("Pull Requests");
        wait_label(&mut rig, title);
        assert!(server.seen_where("GET", detail).is_empty());
        rig.click_label(title);
        if key == &local {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while a.seen_where("GET", &detail_a).is_empty() {
                assert!(std::time::Instant::now() < deadline);
                rig.nudge();
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
    wait_label(&mut rig, "Start session");
    a.block_on(async {
        tokio::time::timeout(Duration::from_secs(3), held.entered)
            .await
            .unwrap()
            .unwrap();
    });
    let inbox = Arc::clone(rig.desk().inbox());
    let waker = ev_host::Waker::new(
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        Arc::new(|| {}),
    );
    held.release.send(()).unwrap();
    let mut mail = a.block_on(async {
        tokio::time::timeout(Duration::from_secs(3), async {
            let mut mail = Vec::new();
            loop {
                inbox.wait_for_mail().await;
                while let Some(reply) = inbox.pop() {
                    let late = match &reply {
                        ev_desk::wiring::Mail::Pulls(_, _, answer) => matches!(
                            &answer.reply,
                            Ok(shared) if matches!(
                                &**shared,
                                ev_live::github_pulls::Reply::Conversation(detail)
                                    if detail.repository == "example/alpha-only"
                            )
                        ),
                        _ => false,
                    };
                    mail.push(reply);
                    if late {
                        return mail;
                    }
                }
            }
        })
        .await
        .expect("A's late conversation arrived")
    });
    for reply in mail.drain(..) {
        inbox.push(reply, &waker);
    }
    wait_label(&mut rig, "Discussion on beta-only");
    assert!(rig.center_of("Discussion on alpha-only").is_none());
    assert_eq!(a.seen_where("GET", &detail_a).len(), 1);
    assert_eq!(b.seen_where("GET", &detail_b).len(), 1);
    assert!(a.seen_where("POST", CREATE).is_empty());
    assert!(b.seen_where("POST", CREATE).is_empty());
    rig.click_label("Start session");
    assert!(b.seen_where("POST", CREATE).is_empty());
    inspect_pinned_sources(&mut rig);
    rig.type_text("Address the review");
    rig.enter(false);
    rig.settle("preparation reached B", |_| {
        !b.seen_where("POST", CREATE).is_empty()
    });
    assert!(a.seen_where("POST", CREATE).is_empty());
    let attempts = b.seen_where("POST", CREATE);
    assert_eq!(attempts.len(), 1);
    assert!(
        attempts[0]
            .body
            .to_string()
            .contains("https://github.com/example/beta-only/pull/42")
    );
}

fn inspect_pinned_sources(rig: &mut Rig) {
    rig.click_label("Sources (1)");
    rig.click_label("Advanced");
    rig.click_label("Edit batch");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
}

#[test]
fn staged_start_cannot_cross_a_replaced_endpoint() {
    let local = FakeServer::start("alpha");
    let old = FakeServer::start("ssh:beta");
    let replacement = FakeServer::start("ssh:beta");
    let advertise = |endpoint: &FakeServer| {
        local.set_machines(vec![
            machine("alpha", true, None),
            machine("ssh:beta", false, Some(endpoint.path())),
        ]);
    };
    advertise(&old);
    let pulls = repo(&old, "old-endpoint");
    repo(&replacement, "replacement");
    let key = SessionKey::new("ssh:beta", ID);
    let mut config = ClientConfig::new("pull-replacement-fixture").socket(local.path());
    config.discover_interval = Duration::from_millis(50);
    let source = Arc::new(ClientSource::new(config));
    let mut setup = Setup::new(source.clone());
    setup.open = vec![key.clone()];
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(calm())));
    rig.resize(1280.0, 720.0);
    rig.settle("old endpoint is live", |desk| {
        desk.active_key() == Some(&key)
            && desk.feed().is_some_and(|feed| {
                feed.snapshot().status == Status::Live && feed.snapshot().events >= 6
            })
    });
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    rig.click_label("Pull Requests");
    wait_label(&mut rig, "#42 Fix old-endpoint");
    assert_eq!(
        old.seen_where("GET", &pulls)[0].path,
        format!("{pulls}?page=1&warm=1")
    );
    rig.click_label("#42 Fix old-endpoint");
    wait_label(&mut rig, "Start session");
    rig.click_label("Start session");
    let route = source.directory_route("ssh:beta").unwrap();
    assert!(route.is_current());
    advertise(&replacement);
    rig.settle("old route retired and replacement listed", |_| {
        !route.is_current() && !replacement.seen_where("GET", "/v1/sessions").is_empty()
    });
    rig.type_text("Address the review");
    rig.enter(false);
    wait_label(
        &mut rig,
        "The pull request target changed. Open it again in Changes.",
    );
    assert!(old.seen_where("POST", CREATE).is_empty());
    assert!(replacement.seen_where("POST", CREATE).is_empty());
}

#[test]
fn changes_has_a_pull_requests_mode() {
    let (mut rig, _) = Rig::with_bus(&journal(&[("hello", "hi")]));
    rig.resize(1100.0, 720.0);
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    assert!(rig.center_of("Pull Requests").is_some());
}

#[test]
fn a_warm_page_without_a_hint_offers_explicit_revalidation() {
    let server = FakeServer::start("alpha");
    let pulls = repo(&server, "warm");
    server.set_route(
        "GET",
        &pulls,
        200,
        json!({
            "repository":"example/warm","source":"warm","next":null,
            "items":[{"number":42,"title":"Fix warm","state":"open","author":{"login":"maya"}}],
        }),
    );
    let key = SessionKey::new("alpha", ID);
    let config = ClientConfig::new("pull-no-hint").socket(server.path());
    let mut setup = Setup::new(Arc::new(ClientSource::new(config)));
    setup.open = vec![key.clone()];
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(calm())));
    rig.resize(1280.0, 720.0);
    rig.settle("fixture is live", |desk| {
        desk.active_key() == Some(&key)
            && desk.feed().is_some_and(|feed| {
                feed.snapshot().status == Status::Live && feed.snapshot().events >= 6
            })
    });
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    rig.click_label("Pull Requests");
    wait_label(&mut rig, "#42 Fix warm");
    assert_eq!(server.seen_where("GET", &pulls).len(), 1);
    rig.click_label("Load More");
    rig.settle("Load More revalidates page one", |_| {
        server.seen_where("GET", &pulls).len() == 2
    });
    assert_eq!(
        server.seen_where("GET", &pulls)[1].path,
        format!("{pulls}?page=1&warm=1&refresh=1")
    );
}

fn open_pulls(server: &FakeServer) -> Rig {
    let key = SessionKey::new("alpha", ID);
    let mut setup = Setup::new(Arc::new(ClientSource::new(
        ClientConfig::new("pull-paging").socket(server.path()),
    )));
    setup.open = vec![key.clone()];
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(calm())));
    rig.resize(1280.0, 720.0);
    rig.settle("fixture is live", |desk| {
        desk.active_key() == Some(&key)
            && desk.feed().is_some_and(|feed| {
                feed.snapshot().status == Status::Live && feed.snapshot().events >= 6
            })
    });
    rig.key(Key::char('c'), Modifiers::META | Modifiers::SHIFT, code::C);
    rig.click_label("Pull Requests");
    rig
}

#[test]
fn a_narrow_reader_keeps_navigation_and_session_action_on_one_row() {
    let server = FakeServer::start("alpha");
    let path = repo(&server, "narrow");
    let detail = format!("{path}/42");
    server.set_route("GET", &detail, 200, json!({
        "repository": "example/narrow", "item": {"number": 42, "title": "Fix narrow", "state": "open", "author": {"login": "maya"}, "body": "## Discussion on narrow\n\n- A readable list item.\n\n| Name | Count |\n| --- | --- |\n| Test | 1 |\n\n![](https://example.com/capture.png)"},
        "comments": [{"author": {"login": "maya"}, "body": "## Follow-up comment"}],
        "reviews": [], "threads": [], "complete": true,
    }));
    let mut rig = open_pulls(&server);
    rig.resize(640.0, 720.0);
    wait_label(&mut rig, "#42 Fix narrow");
    rig.click_label("#42 Fix narrow");
    wait_label(&mut rig, "Discussion on narrow");
    wait_label(&mut rig, "A readable list item.");
    wait_label(&mut rig, "Test | 1");
    wait_label(&mut rig, "Image: https://example.com/capture.png");
    wait_label(&mut rig, "Follow-up comment");
    let (bx, by, bw, bh) = rig.rect_of("Back to pull requests").expect("back");
    let (sx, sy, sw, sh) = rig.rect_of("Start session").expect("start");
    assert!(bx >= 0.0 && bx + bw <= sx && sx + sw <= 640.0);
    assert!(by < sy + sh && sy < by + bh, "actions share a row");
    rig.click_label("Back to pull requests");
    wait_label(&mut rig, "#42 Fix narrow");
    assert!(rig.rect_of("Start session").is_none());
    rig.click_label("#42 Fix narrow");
    wait_label(&mut rig, "Follow-up comment");
    assert_eq!(
        server.seen_where("GET", &detail).len(),
        1,
        "revisiting uses the scoped cache"
    );
}

#[test]
fn a_cold_page_checks_again_without_a_click() {
    let server = FakeServer::start("alpha");
    let pulls = repo(&server, "cold");
    server.set_route(
        "GET",
        &pulls,
        200,
        json!({"repository":"example/cold","page":1,"source":"loading","items":[]}),
    );
    let mut rig = open_pulls(&server);
    wait_label(&mut rig, "GitHub is loading pull requests…");
    assert_eq!(server.seen_where("GET", &pulls).len(), 1);
    repo(&server, "cold");
    rig.script.advance(Duration::from_secs(1));
    wait_label(&mut rig, "#42 Fix cold");
    assert_eq!(server.seen_where("GET", &pulls).len(), 2);
}

#[test]
fn selection_does_not_retire_the_inflight_tail() {
    check_parallel_replies(false, false);
}

#[test]
fn failure_in_one_lane_keeps_the_other_result() {
    check_parallel_replies(true, false);
    check_parallel_replies(false, true);
}

fn check_parallel_replies(page_fails: bool, detail_fails: bool) {
    for page_first in [false, true] {
        let server = FakeServer::start("alpha");
        let pulls = repo(&server, "paging");
        let detail = format!("{pulls}/42");
        server.set_route("GET", &pulls, 200, json!({"repository":"example/paging","page":1,"source":"live","paging":"run","next":2,"items":[{"number":42,"title":"Fix paging","state":"open","author":{"login":"maya"}}]}));
        let mut rig = open_pulls(&server);
        wait_label(&mut rig, "#42 Fix paging");
        server.set_route("GET", &pulls, 200, json!({"repository":"example/paging","page":2,"source":"live","items":[{"number":41,"title":"From the tail","state":"open","author":{"login":"eli"}}]}));
        let page_label = if page_fails {
            server.set_route(
                "GET",
                &pulls,
                502,
                json!({"code":"unavailable","error":"Tail read failed"}),
            );
            "Tail read failed"
        } else {
            "#41 From the tail"
        };
        let detail_label = if detail_fails {
            server.set_route(
                "GET",
                &detail,
                502,
                json!({"code":"unavailable","error":"Conversation read failed"}),
            );
            "Conversation read failed"
        } else {
            "Discussion on paging"
        };
        let mut tail = server.hold_next_route(&pulls);
        let mut conversation = server.hold_next_route(&detail);
        rig.click_label("Load More");
        rig.settle("tail held", |_| tail.entered.try_recv().is_ok());
        rig.click_label("#42 Fix paging");
        rig.settle("conversation held", |_| {
            conversation.entered.try_recv().is_ok()
        });
        if page_first {
            tail.release.send(()).unwrap();
            wait_label(&mut rig, page_label);
            conversation.release.send(()).unwrap();
        } else {
            conversation.release.send(()).unwrap();
            wait_label(&mut rig, detail_label);
            tail.release.send(()).unwrap();
        }
        wait_label(&mut rig, page_label);
        wait_label(&mut rig, detail_label);
        assert!(rig.center_of("#42 Fix paging").is_some());
        assert!(rig.center_of(page_label).is_some());
        assert!(rig.center_of(detail_label).is_some());
    }
}

#[test]
fn changing_checkouts_retires_the_old_cold_page_timer() {
    let server = FakeServer::start("alpha");
    let old = repo(&server, "cold");
    server.set_route(
        "GET",
        &old,
        200,
        json!({"repository":"example/cold","page":1,"source":"loading","items":[]}),
    );
    let mut rig = open_pulls(&server);
    wait_label(&mut rig, "GitHub is loading pull requests…");
    let new = repo(&server, "new-checkout");
    rig.click_label("cold");
    rig.type_text("/new-checkout");
    rig.enter(false);
    wait_label(&mut rig, "#42 Fix new-checkout");
    rig.script.advance(Duration::from_secs(5));
    rig.pump();
    assert_eq!(server.seen_where("GET", &old).len(), 1);
    assert_eq!(server.seen_where("GET", &new).len(), 1);
}

#[test]
fn retry_revalidates_after_a_paging_conflict() {
    let server = FakeServer::start("alpha");
    let pulls = repo(&server, "paging");
    server.set_route("GET", &pulls, 200, json!({"repository":"example/paging","page":1,"source":"live","paging":"old-run","next":2,"items":[{"number":42,"title":"Fix paging","state":"open","author":{"login":"maya"}}]}));
    let mut rig = open_pulls(&server);
    wait_label(&mut rig, "#42 Fix paging");
    rig.click_label("#42 Fix paging");
    wait_label(&mut rig, "Discussion on paging");
    server.set_route(
        "GET",
        &pulls,
        409,
        json!({"code":"conflict","error":"Paging snapshot moved"}),
    );
    rig.click_label("Load More");
    wait_label(&mut rig, "Retry list");
    assert!(rig.center_of("Discussion on paging").is_some());
    repo(&server, "paging");
    rig.click_label("Retry list");
    rig.settle("retry reached server", |_| {
        server
            .seen_where("GET", &pulls)
            .iter()
            .filter(|seen| !seen.path.starts_with(&format!("{pulls}/")))
            .count()
            == 3
    });
    let calls = server.seen_where("GET", &pulls);
    assert_eq!(
        calls.last().unwrap().path,
        format!("{pulls}?page=1&warm=1&refresh=1")
    );
    assert!(rig.center_of("Discussion on paging").is_some());
}

/// A page of two pulls: a revisit needs no narrow layout's Back row.
fn two_pulls(server: &FakeServer, name: &str) -> (String, String) {
    let pulls = format!("/v1/github/repos/example/{name}/pulls");
    server.set_route(
        "GET",
        &pulls,
        200,
        json!({
            "repository": format!("example/{name}"),
            "source": "live",
            "items": [
                {"number":42,"title":format!("Fix {name}"),"state":"open","author":{"login":"maya"}},
                {"number":41,"title":format!("Other {name}"),"state":"open","author":{"login":"eli"}},
            ],
        }),
    );
    let first = format!("{pulls}/42");
    let second = format!("{pulls}/41");
    (first, second)
}

fn conversation(
    name: &str,
    number: u64,
    title: &str,
    body: &str,
    comments: &[&str],
) -> serde_json::Value {
    json!({
        "repository": format!("example/{name}"),
        "item": {
            "number": number,
            "title": title,
            "state": "open",
            "author": {"login": "maya"},
            "body": body,
        },
        "comments": comments
            .iter()
            .map(|body| json!({"author":{"login":"maya"},"body":body}))
            .collect::<Vec<_>>(),
        "reviews": [],
        "threads": [],
        "complete": true,
    })
}

#[test]
fn a_cached_conversation_revalidates_only_after_it_ages() {
    let server = FakeServer::start("alpha");
    repo(&server, "revisit");
    let (detail, other) = two_pulls(&server, "revisit");
    server.set_route(
        "GET",
        &detail,
        200,
        conversation(
            "revisit",
            42,
            "Fix revisit",
            "Discussion on revisit",
            &["First note"],
        ),
    );
    server.set_route(
        "GET",
        &other,
        200,
        conversation(
            "revisit",
            41,
            "Other revisit",
            "Discussion on the other pull",
            &[],
        ),
    );
    let mut rig = open_pulls(&server);
    wait_label(&mut rig, "#42 Fix revisit");
    rig.click_label("#42 Fix revisit");
    wait_label(&mut rig, "First note");
    rig.click_label("#41 Other revisit");
    wait_label(&mut rig, "Discussion on the other pull");
    // a revisit inside the freshness window is answered by the cache
    rig.click_label("#42 Fix revisit");
    wait_label(&mut rig, "First note");
    rig.pump();
    assert_eq!(
        server.seen_where("GET", &detail).len(),
        1,
        "a fresh revisit uses the scoped cache"
    );
    // the same conversation, now with the comment that arrived on GitHub
    server.set_route(
        "GET",
        &detail,
        200,
        conversation(
            "revisit",
            42,
            "Fix revisit",
            "Discussion on revisit",
            &["First note", "Second note"],
        ),
    );
    rig.click_label("#41 Other revisit");
    wait_label(&mut rig, "Discussion on the other pull");
    // any freshness window worth having is shorter than five minutes
    rig.script.advance(Duration::from_secs(300));
    rig.pump();
    assert_eq!(
        server.seen_where("GET", &other).len(),
        1,
        "a conversation on screen is not polled"
    );
    let mut aged = server.hold_next_route(&detail);
    rig.click_label("#42 Fix revisit");
    rig.settle("aged conversation asked for again", |_| {
        aged.entered.try_recv().is_ok()
    });
    assert!(
        rig.center_of("First note").is_some(),
        "the cached conversation stays readable while it revalidates"
    );
    assert!(
        rig.center_of("Loading conversation…").is_none(),
        "the reader is not reset to a loading row"
    );
    aged.release.send(()).unwrap();
    wait_label(&mut rig, "Second note");
    assert!(
        rig.center_of("#42 Fix revisit").is_some(),
        "the list was never reset"
    );
    assert_eq!(
        server.seen_where("GET", &detail).len(),
        2,
        "an aged conversation is asked for once, and only then"
    );
}

#[test]
fn a_held_conversation_never_adopts_over_a_newer_selection() {
    let server = FakeServer::start("alpha");
    repo(&server, "held");
    let (held_detail, newer_detail) = two_pulls(&server, "held");
    server.set_route(
        "GET",
        &held_detail,
        200,
        conversation("held", 42, "Fix held", "Body of the held pull", &[]),
    );
    server.set_route(
        "GET",
        &newer_detail,
        200,
        conversation("held", 41, "Other held", "Body of the newer pull", &[]),
    );
    let mut rig = open_pulls(&server);
    wait_label(&mut rig, "#42 Fix held");
    let mut held = server.hold_next_route(&held_detail);
    rig.click_label("#42 Fix held");
    rig.settle("held conversation entered", |_| {
        held.entered.try_recv().is_ok()
    });
    rig.click_label("#41 Other held");
    wait_label(&mut rig, "Body of the newer pull");
    // the held reply reaches the mailbox only after the worker decoded it and
    // derived its bodies: the mailbox is the worker boundary
    let inbox = Arc::clone(rig.desk().inbox());
    let waker = ev_host::Waker::new(
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        Arc::new(|| {}),
    );
    held.release.send(()).unwrap();
    let (earlier, held_mail) = server.block_on(async {
        tokio::time::timeout(Duration::from_secs(3), async {
            let mut earlier = Vec::new();
            loop {
                inbox.wait_for_mail().await;
                while let Some(reply) = inbox.pop() {
                    let held = matches!(
                        &reply,
                        ev_desk::wiring::Mail::Pulls(_, _, answer)
                            if matches!(
                                &answer.reply,
                                Ok(shared) if matches!(
                                    &**shared,
                                    ev_live::github_pulls::Reply::Conversation(detail)
                                        if detail.repository == "example/held"
                                            && detail.item.summary.number == 42
                                )
                            )
                    );
                    if held {
                        return (earlier, reply);
                    }
                    earlier.push(reply);
                }
            }
        })
        .await
        .expect("the held conversation arrived")
    });
    let ev_desk::wiring::Mail::Pulls(_, _, held_answer) = &held_mail else {
        unreachable!("the mailbox reply was matched as a conversation")
    };
    assert!(
        held_answer.prose.len() == 1 && held_answer.prose[0].is_some(),
        "the held conversation's body was derived in the frame, after delivery"
    );
    for reply in earlier {
        inbox.push(reply, &waker);
    }
    inbox.push(held_mail, &waker);
    rig.pump();
    assert!(
        rig.center_of("Body of the held pull").is_none(),
        "the held answer adopted over the newer selection"
    );
    assert!(rig.center_of("Body of the newer pull").is_some());
    assert_eq!(server.seen_where("GET", &held_detail).len(), 1);
    assert_eq!(server.seen_where("GET", &newer_detail).len(), 1);
}
