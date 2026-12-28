use super::*;
use crate::github::mcp::GithubMcp;
use ev_mcp::Builtin as _;
use sha2::{Digest, Sha256};
use std::sync::atomic::Ordering;
use std::time::Instant;

const PULL: &str = "/repos/o/r/pulls/3";
const NEXT_HEAD: &str = "3333333333333333333333333333333333333333";

/// The conversation grows, and checks run, by how often each was read.
fn route(world: &mut World, request: &Request, url: &str) -> Reply {
    let runs = format!("/repos/o/r/commits/{HEAD}/check-runs");
    if request.path == "/repos/o/r/issues/3/comments" {
        world.next_id += 1;
        let from = world.extra["comment_from"].as_u64().unwrap_or(u64::MAX);
        return Reply::Json(
            200,
            if world.next_id >= from {
                json!([{"id": 9, "body": "please look", "updated_at": "2026-01-01T00:00:00Z"}])
            } else {
                json!([])
            },
        );
    }
    if request.path == runs && world.extra["checks"].is_array() {
        return Reply::Json(200, json!({"check_runs": world.extra["checks"]}));
    }
    github(world, request, url)
}

fn watch(mcp: &GithubMcp, extra: &Value) -> ev_mcp::Result<Value> {
    let mut args = json!({"repository": "o/r", "number": 3});
    args.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    mcp.call("watch_pull_request", &args, &AtomicBool::new(false))
        .map(|result| result.data.unwrap())
}

fn tools(fixture: &Fixture, home: &Home) -> GithubMcp {
    GithubMcp::new(Arc::new(service(fixture, home.path(), "t1")), "s".into())
}

#[test]
fn one_poll_reads_each_upstream_resource() {
    let fixture = Fixture::start(route);
    let home = home();
    let mcp = tools(&fixture, &home);
    watch(&mcp, &json!({})).unwrap(); // warm the account lookup
    fixture.world.lock().unwrap().seen.clear();
    watch(&mcp, &json!({})).unwrap();
    let expected = [
        PULL.to_owned(),
        PULL.to_owned(),
        format!("{PULL}/reviews"),
        format!("{PULL}/comments"),
        "/repos/o/r/issues/3/comments".into(),
        format!("/repos/o/r/commits/{HEAD}/check-runs"),
        format!("/repos/o/r/commits/{HEAD}/status"),
    ];
    let world = fixture.world.lock().unwrap();
    let mut actual: Vec<_> = world
        .seen
        .iter()
        .map(|(method, path, _)| {
            assert_eq!(method, "GET");
            path.as_str()
        })
        .collect();
    actual.sort_unstable();
    let mut expected = expected.each_ref().map(String::as_str);
    expected.sort_unstable();
    assert_eq!(actual, expected);
}

#[test]
fn rate_limited_watches_stop_at_the_deadline_without_polling_again() {
    fn limited(world: &mut World, request: &Request, url: &str) -> Reply {
        if request.path != PULL {
            return github(world, request, url);
        }
        if world.extra["primary"] == true {
            let reset = chrono::Utc::now().timestamp() + 60;
            Reply::Headers(
                403,
                format!(
                    "Retry-After: 10\r\nX-RateLimit-Remaining: 0\r\nX-RateLimit-Reset: {reset}\r\n"
                ),
                json!({"message": "API rate limit exceeded"}),
            )
        } else {
            Reply::Raw("HTTP/1.1 429 Too Many Requests\r\nRetry-After: 60\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{".into())
        }
    }
    for primary in [false, true] {
        let fixture = Fixture::start(limited);
        fixture.world.lock().unwrap().extra = json!({"primary": primary});
        let home = home();
        let mcp = tools(&fixture, &home);
        let started = Instant::now();
        let error = watch(&mcp, &json!({"seen": "prior", "wait_seconds": 1})).unwrap_err();
        let message = error.to_string();
        let seconds = message
            .split_once("Wait at least ")
            .and_then(|(_, hint)| hint.split_whitespace().next())
            .and_then(|seconds| seconds.parse::<u64>().ok());
        assert!(
            matches!(seconds, Some(55..=60)),
            "primary={primary}: {error}"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(fixture.count("GET", PULL), 1, "primary={primary}");
    }
}

#[test]
fn cancellation_ends_two_concurrent_watches_during_backoff() {
    let fixture = Fixture::start(|world, request, url| {
        if request.path == PULL {
            return Reply::Headers(429, "Retry-After: 60\r\n".into(), json!({}));
        }
        github(world, request, url)
    });
    let home = home();
    let mcp = tools(&fixture, &home);
    let cancel = AtomicBool::new(false);
    let args = json!({"repository": "o/r", "number": 3, "seen": "prior", "wait_seconds": 5});
    std::thread::scope(|scope| {
        let start = || mcp.call("watch_pull_request", &args, &cancel);
        let first = scope.spawn(start);
        let second = scope.spawn(start);
        let started = Instant::now();
        while fixture.count("GET", PULL) < 2 {
            assert!(started.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(2));
        }
        // Three normal poll intervals, while neither watch may retry.
        std::thread::sleep(Duration::from_millis(150));
        cancel.store(true, Ordering::Release);
        ev_provider::wake_cancelled();
        for watch in [first, second] {
            assert!(matches!(
                watch.join().unwrap(),
                Err(ev_mcp::Error::Cancelled(_))
            ));
        }
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(fixture.count("GET", PULL), 2);
    });
}

#[test]
fn rate_limit_on_a_check_prevents_the_closing_pull_read() {
    fn limited(world: &mut World, request: &Request, url: &str) -> Reply {
        if request.path.ends_with("/status") {
            return Reply::Headers(429, "Retry-After: 60\r\n".into(), json!({}));
        }
        github(world, request, url)
    }
    let fixture = Fixture::start(limited);
    let home = home();
    let mcp = tools(&fixture, &home);
    let error = watch(&mcp, &json!({"seen": "prior", "wait_seconds": 1})).unwrap_err();
    assert!(error.to_string().contains("Wait at least"), "{error}");
    assert_eq!(fixture.count("GET", PULL), 1);
}

#[test]
fn a_watch_returns_when_something_changes() {
    let fixture = Fixture::start(route);
    let home = home();
    let mcp = tools(&fixture, &home);
    let first = watch(&mcp, &json!({})).unwrap();
    fixture.world.lock().unwrap().extra = json!({"comment_from": 4});
    let started = Instant::now();
    let next = watch(
        &mcp,
        &json!({"seen": first["version"], "wait_seconds": 600}),
    )
    .unwrap();
    assert!(started.elapsed() < Duration::from_secs(30));
    assert_eq!(next["changed"], true);
    assert_ne!(next["version"], first["version"]);
    assert_eq!(next["comments"][0]["body"], "please look");
}

#[test]
fn an_unchanged_pull_request_gives_a_short_answer() {
    let fixture = Fixture::start(route);
    let home = home();
    let mcp = tools(&fixture, &home);
    let first = watch(&mcp, &json!({})).unwrap();
    let same = watch(&mcp, &json!({"seen": first["version"], "wait_seconds": 1})).unwrap();
    assert_eq!(same["changed"], false);
    assert_eq!(same["version"], first["version"]);
    assert_eq!(same["head_sha"], HEAD);
    assert!(same.get("comments").is_none(), "{same}");
    assert!(fixture.count("GET", PULL) > 2, "it looked more than once");
}

#[test]
fn watch_rejects_pins_that_move_during_the_poll() {
    fn moving(world: &mut World, request: &Request, url: &str) -> Reply {
        let reply = github(world, request, url);
        if request.path != PULL {
            return reply;
        }
        let Reply::Json(200, mut body) = reply else {
            panic!("expected the pull")
        };
        if world
            .seen
            .iter()
            .any(|(_, path, _)| path == "/repos/o/r/issues/3/comments")
        {
            assert_eq!(request.etag.as_deref(), Some("\"original\""));
            let pin = world.extra["pin"].as_str().unwrap();
            body[pin]["sha"] = json!(NEXT_HEAD);
            return Reply::Json(200, body);
        }
        Reply::Headers(200, "ETag: \"original\"\r\n".into(), body)
    }
    for pin in ["head", "base"] {
        let fixture = Fixture::start(moving);
        fixture.world.lock().unwrap().extra = json!({"pin": pin});
        let home = home();
        let error = watch(&tools(&fixture, &home), &json!({})).unwrap_err();
        assert!(
            error.to_string().contains("changed during the watch"),
            "{error}"
        );
    }
}

// Return real 304s with no body or Link. Count responses by status and
// poll, and make a selected change only after the first poll of the wait.
fn conditional(world: &mut World, request: &Request, url: &str) -> Reply {
    if request.path == PULL {
        world.next_id += 1;
    }
    // Count the failed pull as a poll without a closing read.
    if request.path == PULL && world.next_id == 105 && world.extra["change"] == "pull_error" {
        world.next_id += 1;
        return Reply::Json(502, json!({}));
    }
    if request.path.ends_with("/status")
        && world.next_id == 105
        && world.extra["change"] == "status_error"
    {
        return Reply::Json(502, json!({}));
    }
    // The initial and closing pull reads belong to the same poll.
    let poll = 100 + (world.next_id - 100).div_ceil(2);
    let change = if poll >= 103 {
        world.extra["change"].as_str().unwrap_or("")
    } else {
        ""
    };
    let head_changed = change == "head";
    let page = request.query.get("page").map_or("1", String::as_str);
    let (mut body, link) = match (request.path.as_str(), change) {
        (path @ "/repos/o/r/issues/3/comments", _) if world.extra["total"].is_u64() => {
            let total = world.extra["total"].as_u64().unwrap();
            let total = match (poll >= 103, change) {
                (true, "delete") => total - 1,
                (true, _) => total + 1,
                _ => total,
            };
            let page = page.parse::<u64>().unwrap();
            let last = total.div_ceil(20);
            let link = if page < last {
                format!(
                    "Link: <{url}{path}?page={}>; rel=\"next\", <{url}{path}?page={last}>; rel=\"last\"\r\n",
                    page + 1
                )
            } else {
                String::new()
            };
            let rows: Vec<_> = ((page - 1) * 20 + 1..=(page * 20).min(total))
                .map(|id| json!({"id": id, "body": format!("comment {id}")}))
                .collect();
            (json!(rows), link)
        }
        ("/repos/o/r/issues/3/comments", _) if page == "1" => (
            json!([{"id": 1}]),
            format!("Link: <{url}/repos/o/r/issues/3/comments?page=2>; rel=\"last\"\r\n"),
        ),
        ("/repos/o/r/issues/3/comments", "comment") => (
            json!([{"id": 2, "body": "edited", "updated_at": "2026-01-01T00:00:00Z"}]),
            String::new(),
        ),
        ("/repos/o/r/issues/3/comments", _) => (json!([{"id": 2}]), String::new()),
        ("/repos/o/r/pulls/3/reviews", "review") => {
            (json!([{"id": 3, "state": "APPROVED"}]), String::new())
        }
        (path, "check") if path.ends_with("/check-runs") => (
            json!({"check_runs": [{"id": 42, "name": "new", "status": "completed", "conclusion": "failure"}]}),
            String::new(),
        ),
        (path, _) if path.ends_with("/check-runs") && world.extra["passing"] == true => (
            json!({"check_runs": [{"id": 77, "name": "deploy", "status": "completed", "conclusion": "success"}]}),
            String::new(),
        ),
        // Both revisions have the same checks, including the failed deploy.
        (path, _) if path.ends_with("/check-runs") => (
            json!({"check_runs": [{"id": 77, "name": "deploy", "status": "completed", "conclusion": "failure"}]}),
            String::new(),
        ),
        (path, _) if path.ends_with("/status") => (json!({"statuses": []}), String::new()),
        _ => match github(world, request, url) {
            Reply::Json(200, body) | Reply::Paged(body, None) => (body, String::new()),
            _ => panic!("unexpected request: {}", request.path),
        },
    };
    if request.path == PULL && head_changed {
        body["head"]["sha"] = json!(NEXT_HEAD);
    }
    let tag = format!("\"{:x}\"", Sha256::digest(body.to_string()));
    let headers = format!("ETag: {tag}\r\n");
    let status = if request.etag.as_deref() == Some(&tag) {
        304
    } else {
        200
    };
    if request.path != "/user" {
        world.comments.push(json!([poll, status]));
    }
    if status == 304 {
        Reply::Raw(format!(
            "HTTP/1.1 304 Not Modified\r\n{headers}Connection: close\r\n\r\n"
        ))
    } else {
        Reply::Headers(status, headers + &link, body)
    }
}

#[test]
fn a_failed_pull_read_does_not_empty_the_watch_cache() {
    let fixture = Fixture::start(conditional);
    let home = home();
    let mcp = tools(&fixture, &home);
    let first = watch(&mcp, &json!({})).unwrap();
    fixture.world.lock().unwrap().extra = json!({"change": "pull_error"});
    let same = watch(&mcp, &json!({"seen": first["version"], "wait_seconds": 1})).unwrap();
    assert_eq!(same["changed"], false);
    let world = fixture.world.lock().unwrap();
    let recovered: Vec<_> = world.comments.iter().filter(|row| row[0] == 104).collect();
    assert_eq!(recovered.len(), 8);
    assert!(recovered.iter().all(|row| row[1] == 304), "{recovered:?}");
}

#[test]
fn a_failed_check_read_does_not_wake_the_watch() {
    let fixture = Fixture::start(conditional);
    let home = home();
    let mcp = tools(&fixture, &home);
    fixture.world.lock().unwrap().extra = json!({"passing": true, "change": "status_error"});
    let first = watch(&mcp, &json!({})).unwrap();
    assert_eq!(first["checks"]["summary"], "passed");
    let same = watch(&mcp, &json!({"seen": first["version"], "wait_seconds": 1})).unwrap();
    assert_eq!(same["changed"], false);
    assert_eq!(same["version"], first["version"]);
    assert!(fixture.count("GET", PULL) > 6);
}

#[test]
fn watch_etags_stay_in_scope_and_a_denial_discards_the_answer() {
    fn scoped(world: &mut World, request: &Request, _: &str) -> Reply {
        if request.path == "/user" {
            return Reply::Json(200, json!({"login": request.authorization}));
        }
        assert_eq!(request.method, "GET");
        let expected = world.extra["etag"].as_str();
        assert_eq!(request.etag.as_deref(), expected);
        if world.extra["denied"] == true {
            Reply::Json(403, json!({"message": "access revoked"}))
        } else {
            Reply::Headers(200, "ETag: \"scope\"\r\n".into(), json!({"id": 3}))
        }
    }
    let fixture = Fixture::start(scoped);
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    let cache = Arc::new(Mutex::new(WatchCache::default()));
    run(async {
        let access = |repo| {
            service.access_with_refresh(
                "o",
                repo,
                service.settings().unwrap(),
                false,
                Some(cache.clone()),
            )
        };
        let pull = |access| service.get(access, "/pulls/3", &[], "the pull request");
        let first = access("r").await.unwrap();
        pull(&first).await.unwrap();
        fixture.world.lock().unwrap().extra = json!({"etag": "\"scope\"", "denied": true});
        assert_eq!(
            pull(&first).await.err().unwrap().code,
            crate::ErrorCode::Forbidden
        );
        fixture.world.lock().unwrap().extra = json!({});
        pull(&first).await.unwrap();
        configure(home.path(), &fixture.url, "t1", &["o/r", "o/s"]);
        let other_repo = access("s").await.unwrap();
        pull(&other_repo).await.unwrap();
        configure(home.path(), &fixture.url, "t2", &["o/r"]);
        let other_account = access("r").await.unwrap();
        pull(&other_account).await.unwrap();
        let before = fixture.count("GET", PULL);
        configure(home.path(), &fixture.url, "t2", &["o/s"]);
        assert!(access("r").await.is_err());
        assert_eq!(fixture.count("GET", PULL), before);
    });
}

#[test]
fn unchanged_polls_only_get_304s_after_the_first_poll() {
    let fixture = Fixture::start(conditional);
    let home = home();
    let mcp = tools(&fixture, &home);
    let first = watch(&mcp, &json!({})).unwrap();
    assert_eq!(first["discussion_upstream"]["comments"]["page"], 2);
    let same = watch(&mcp, &json!({"seen": first["version"], "wait_seconds": 1})).unwrap();
    assert_eq!(same["changed"], false);
    assert_eq!(same["version"], first["version"]);
    let world = fixture.world.lock().unwrap();
    assert!(world.next_id >= 106);
    for poll in 101..=100 + (world.next_id - 100) / 2 {
        let statuses: Vec<_> = world
            .comments
            .iter()
            .filter(|row| row[0] == poll)
            .map(|row| row[1].as_u64().unwrap())
            .collect();
        // Even a cold poll revalidates its closing pull read.
        let mut expected = vec![if poll <= 102 { 200 } else { 304 }; 7];
        expected.push(304);
        assert_eq!(statuses, expected);
    }
}

fn comment_opens_new_page(total: u64) {
    let fixture = Fixture::start(conditional);
    fixture.world.lock().unwrap().extra = json!({"total": total});
    let home = home();
    let mcp = tools(&fixture, &home);
    let first = watch(&mcp, &json!({})).unwrap();
    assert_eq!(
        first["discussion_upstream"]["comments"]["page"],
        total.div_ceil(20)
    );
    let next = watch(&mcp, &json!({"seen": first["version"], "wait_seconds": 1})).unwrap();
    assert_eq!(next["changed"], true, "{next}");
    assert_eq!(
        next["discussion_upstream"]["comments"]["page"],
        (total + 1).div_ceil(20)
    );
    assert!(
        next["comments"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| { row["body"] == format!("comment {}", total + 1) }),
        "{next}"
    );
}

#[test]
fn twenty_comments_can_open_a_second_page() {
    comment_opens_new_page(20);
}

#[test]
fn a_full_last_page_can_open_another_page() {
    comment_opens_new_page(39);
    comment_opens_new_page(40);
}

#[test]
fn deleting_the_last_comment_restores_the_previous_page() {
    let fixture = Fixture::start(conditional);
    fixture.world.lock().unwrap().extra = json!({"total": 41, "change": "delete"});
    let home = home();
    let mcp = tools(&fixture, &home);
    let first = watch(&mcp, &json!({})).unwrap();
    assert_eq!(first["comments"][0]["id"], 41);
    let next = watch(&mcp, &json!({"seen": first["version"], "wait_seconds": 1})).unwrap();
    assert_eq!(next["changed"], true);
    assert_ne!(next["version"], first["version"]);
    assert_eq!(
        next["discussion_upstream"]["comments"],
        json!({"page": 2, "next": null, "prior_pages_omitted": true})
    );
    let mut ids: Vec<_> = next["comments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_u64().unwrap())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, (21..=40).collect::<Vec<_>>());
}

#[test]
fn conditional_watch_wakes_for_comment_review_check_and_head() {
    for change in ["comment", "review", "check", "head"] {
        let fixture = Fixture::start(conditional);
        let home = home();
        let mcp = tools(&fixture, &home);
        let first = watch(&mcp, &json!({})).unwrap();
        fixture.world.lock().unwrap().extra = json!({"change": change});
        let next = watch(&mcp, &json!({"seen": first["version"], "wait_seconds": 1})).unwrap();
        assert_eq!(next["changed"], true, "{change}");
        assert_ne!(next["version"], first["version"], "{change}");
        if change == "head" {
            assert_eq!(next["head_sha"], NEXT_HEAD);
            assert_eq!(next["checks"]["check_runs"], first["checks"]["check_runs"]);
            assert_eq!(next["checks"]["statuses"], first["checks"]["statuses"]);
        }
        assert_eq!(fixture.count("GET", PULL), 6, "{change}");
        let world = fixture.world.lock().unwrap();
        let mut statuses: Vec<_> = world
            .comments
            .iter()
            .filter(|row| row[0] == 103)
            .map(|row| row[1].as_u64().unwrap())
            .collect();
        statuses.sort_unstable();
        let fresh = if change == "head" { 3 } else { 1 };
        let mut expected = vec![200; fresh];
        expected.resize(8, 304);
        assert_eq!(statuses, expected, "{change}");
    }
}

#[test]
fn input_ends_a_watch_even_during_a_slow_read() {
    fn slow(world: &mut World, request: &Request, url: &str) -> Reply {
        if request.path == "/repos/o/r/pulls/3/reviews" && world.extra["slow"] == true {
            return Reply::HeldBody("[]".into());
        }
        route(world, request, url)
    }
    let fixture = Fixture::start(slow);
    let home = home();
    let first = watch(&tools(&fixture, &home), &json!({})).unwrap();
    fixture.world.lock().unwrap().extra = json!({"slow": true});
    let input = Arc::new(AtomicBool::new(false));
    let waiting = input.clone();
    let mcp = tools(&fixture, &home).yielding_to(move || waiting.load(Ordering::Acquire));
    std::thread::scope(|scope| {
        let ended = scope.spawn(|| {
            let seen = json!({"seen": first["version"], "wait_seconds": 600});
            watch(&mcp, &seen).unwrap()
        });
        let started = Instant::now();
        while fixture.count("GET", "/repos/o/r/pulls/3/reviews") < 2 {
            assert!(started.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!ended.is_finished(), "the read is held");
        input.store(true, Ordering::Release);
        // the gate is still closed: only the input can end the call.
        let now = ended.join().unwrap();
        assert_eq!(now["interrupted"], true);
        assert_eq!(now["changed"], Value::Null);
        assert_eq!(now["version"], first["version"]);
    });
    fixture.open_gate();
}

#[test]
fn checks_count_when_one_fails_or_all_pass() {
    let fixture = Fixture::start(route);
    let home = home();
    let mcp = tools(&fixture, &home);
    let run = |id: u64, status: &str, conclusion: &str| json!({"id": id, "name": format!("c{id}"), "status": status, "conclusion": conclusion, "app": {"slug": "x"}});
    let version = |checks: Value| {
        fixture.world.lock().unwrap().extra = json!({"checks": checks});
        watch(&mcp, &json!({})).unwrap()["version"].clone()
    };
    let queued = version(json!([run(1, "queued", ""), run(2, "queued", "")]));
    let partly = version(json!([
        run(1, "completed", "success"),
        run(2, "in_progress", "")
    ]));
    assert_eq!(queued, partly, "progress alone wakes no one");
    let failed = version(json!([
        run(1, "completed", "failure"),
        run(2, "in_progress", "")
    ]));
    assert_ne!(failed, partly);
    let passed = version(json!([
        run(1, "completed", "success"),
        run(2, "completed", "success")
    ]));
    assert_ne!(passed, partly);
}

fn down(world: &mut World, request: &Request, url: &str) -> Reply {
    if world.extra["down"]
        .as_str()
        .is_some_and(|source| request.path.ends_with(source))
    {
        std::thread::sleep(Duration::from_millis(
            world.extra["delay_ms"].as_u64().unwrap(),
        ));
        return Reply::Json(502, json!({}));
    }
    route(world, request, url)
}

#[test]
fn a_watch_reports_a_change_while_a_check_source_stays_down() {
    for (path, source, delay_ms) in [
        ("/status", "statuses", 0),
        ("/check-runs", "check_runs", 0),
        // the first read outlasts the wait, so it is also the last.
        ("/status", "statuses", 1100),
    ] {
        let fixture = Fixture::start(down);
        let home = home();
        let mcp = tools(&fixture, &home);
        let first = watch(&mcp, &json!({})).unwrap();
        let one_poll = fixture.count("GET", PULL);
        fixture.world.lock().unwrap().extra =
            json!({"comment_from": 3, "down": path, "delay_ms": delay_ms});
        let next = watch(&mcp, &json!({"seen": first["version"], "wait_seconds": 1})).unwrap();
        assert_eq!(next["changed"], true);
        assert_eq!(next["comments"][0]["body"], "please look");
        assert_eq!(next["checks"]["coverage"][source], "partial");
        assert_eq!(next["checks"]["missing"][0]["source"], source);
        if delay_ms > 0 {
            assert_eq!(fixture.count("GET", PULL), 2 * one_poll);
        }
    }
}

#[test]
fn an_unchanged_watch_names_the_check_source_that_is_down() {
    for (path, source) in [("/status", "statuses"), ("/check-runs", "check_runs")] {
        let fixture = Fixture::start(down);
        let home = home();
        let mcp = tools(&fixture, &home);
        let pending = json!([{"id": 1, "name": "test", "status": "in_progress"}]);
        fixture.world.lock().unwrap().extra = json!({"checks": pending});
        let first = watch(&mcp, &json!({})).unwrap();
        let again = json!({"seen": first["version"], "wait_seconds": 1});
        let next = watch(&mcp, &again).unwrap();
        assert_eq!(next["changed"], false);
        assert!(next.get("checks_missing").is_none(), "{next}");

        fixture.world.lock().unwrap().extra =
            json!({"checks": pending, "down": path, "delay_ms": 0});
        let next = watch(&mcp, &again).unwrap();
        assert_eq!(next["changed"], false);
        assert_eq!(next["checks"], "partial");
        assert_eq!(next["checks_missing"][0]["source"], source);
    }
}
