use super::*;
use crate::github::mcp::GithubMcp;
use ev_mcp::Builtin as _;
use std::sync::atomic::Ordering;
use std::time::Instant;

const PULL: &str = "/repos/o/r/pulls/3";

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
    assert!(fixture.count("GET", PULL) > 4, "it looked more than once");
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
