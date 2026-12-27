use super::*;
use crate::github::mcp::GithubMcp;
use ev_mcp::Builtin as _;

const PULL: &str = "/repos/o/r/pulls/3";
const FILES: &str = "/repos/o/r/pulls/3/files";
const REVIEWS: &str = "/repos/o/r/pulls/3/reviews";
const BASE: &str = "2222222222222222222222222222222222222222";
const PATCH: &str =
    "@@ -1,3 +1,4 @@ fn a()\n one\n+two\n three\n four\n@@ -20,2 +21 @@\n keep\n-@@ -90,9 +90,9 @@";

fn file(name: &str, patch: Option<&str>) -> Value {
    json!({"filename": name, "status": "modified", "additions": 1, "deletions": 1, "patch": patch})
}

fn route(world: &mut World, request: &Request, url: &str) -> Reply {
    let extra = world.extra.clone();
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/user") => Reply::Json(200, json!({"login": "owner", "id": 42})),
        ("GET", PULL) => Reply::Json(
            200,
            json!({
                "number": 3,
                "state": extra["state"].as_str().unwrap_or("open"),
                "user": {"login": extra["author"].as_str().unwrap_or("x")},
                "head": {"sha": extra["head"].as_str().unwrap_or(HEAD)},
                "base": {"sha": extra["base"].as_str().unwrap_or(BASE), "repo": {"full_name": "o/r"}},
            }),
        ),
        ("GET", FILES) if request.query["page"] == "1" => Reply::Paged(
            json!([file("src/a.rs", Some(PATCH)), file("logo.png", None)]),
            Some(2),
        ),
        ("GET", FILES) => {
            Reply::Paged(json!([file("src/z.rs", Some("@@ -0,0 +1 @@\n+new"))]), None)
        }
        ("POST", REVIEWS) => {
            let mut review = request.body.clone();
            world.extra["sent"] = review.clone();
            review["id"] = json!(17);
            review["state"] = json!("COMMENTED");
            review["user"] = json!({"id": 42});
            review["pull_request_url"] = json!(format!("{url}{PULL}"));
            Reply::Json(200, review)
        }
        _ => github(world, request, url),
    }
}

fn review(event: &str, comments: &Value) -> Value {
    let mut args = json!({"repository": "o/r", "operation_id": "b7".repeat(16), "number": 3,
        "commit_id": HEAD, "event": event, "review_login": "owner", "body": "two findings"});
    if !comments.is_null() {
        args["comments"] = comments.clone();
        args["base_sha"] = json!(BASE);
    }
    args
}

/// What a person would be asked, or why they are not.
fn preview(fixture: &Fixture, home: &Home, args: &Value) -> std::result::Result<String, String> {
    let mcp = GithubMcp::new(Arc::new(service(fixture, home.path(), "t1")), "s".into());
    mcp.approval_preview("submit_review", args, &AtomicBool::new(false))
        .expect("a review needs approval")
        .map_err(|error| error.to_string())
}

#[test]
fn a_review_posts_its_inline_comments_in_one_approved_write() {
    let fixture = Fixture::start(route);
    let home = home();
    let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
    let comments = json!([
        {"path": "src/a.rs", "side": "RIGHT", "start_line": 2, "line": 3, "body": "a range"},
        {"path": "src/a.rs", "side": "LEFT", "line": 21, "body": "a deletion"},
        {"path": "src/z.rs", "side": "RIGHT", "line": 1, "body": "on a later page"},
    ]);
    let args = review("COMMENT", &comments);
    let cancel = AtomicBool::new(false);
    let asked = mcp
        .approval_preview("submit_review", &args, &cancel)
        .unwrap()
        .unwrap();
    for body in ["a range", "a deletion", "on a later page"] {
        assert!(asked.contains(body), "{asked}");
    }
    assert_eq!(fixture.count("POST", REVIEWS), 0);
    let status = mcp
        .call("submit_review", &args, &cancel)
        .unwrap()
        .data
        .unwrap();
    assert_eq!(status["phase"], "applied", "{status}");
    assert_eq!(fixture.count("POST", REVIEWS), 1);
    assert_eq!(
        fixture.world.lock().unwrap().extra["sent"]["comments"],
        json!([
            {"path": "src/a.rs", "side": "RIGHT", "start_side": "RIGHT", "start_line": 2, "line": 3, "body": "a range"},
            {"path": "src/a.rs", "side": "LEFT", "line": 21, "body": "a deletion"},
            {"path": "src/z.rs", "side": "RIGHT", "line": 1, "body": "on a later page"},
        ])
    );
}

#[test]
fn misplaced_comments_are_all_named_before_a_person_is_asked() {
    let fixture = Fixture::start(route);
    let home = home();
    let at = |path: &str, side: &str, line: u64| json!({"path": path, "side": side, "line": line, "body": "x"});
    let mut across = at("src/a.rs", "RIGHT", 21);
    across["start_line"] = json!(3);
    let comments = json!([
        at("src/a.rs", "RIGHT", 4),
        at("src/a.rs", "RIGHT", 22),
        // only a deleted line looks like this hunk header.
        at("src/a.rs", "LEFT", 90),
        across,
        at("logo.png", "RIGHT", 1),
        at("src/missing.rs", "RIGHT", 1),
    ]);
    let error = preview(&fixture, &home, &review("COMMENT", &comments)).unwrap_err();
    assert!(!error.contains("comments[0]"), "{error}");
    for expected in [
        "comments[1] src/a.rs RIGHT 22: outside the diff; RIGHT lines there are 1-4, 21",
        "comments[2] src/a.rs LEFT 90: outside the diff; LEFT lines there are 1-3, 20-21",
        "comments[3] src/a.rs RIGHT 3-21: a range must stay inside one hunk",
        "comments[4] logo.png RIGHT 1: GitHub gives no patch",
        "comments[5] src/missing.rs RIGHT 1: not a changed file",
    ] {
        assert!(error.contains(expected), "{expected}\n{error}");
    }

    // clients that do not preview are refused by the same check.
    let mut request = review("COMMENT", &comments);
    let fields = request.as_object_mut().unwrap();
    fields.remove("repository");
    let id = fields.remove("operation_id").unwrap();
    fields.insert("id".into(), id);
    fields.insert("kind".into(), json!("review.create"));
    let status = run(service(&fixture, home.path(), "t1").submit(
        OWNER,
        REPO,
        "ios",
        serde_json::from_value(request).unwrap(),
    ))
    .unwrap();
    assert_eq!(status["phase"], "rejected", "{status}");
    assert_eq!(fixture.count("POST", REVIEWS), 0);
}

#[test]
fn a_review_that_cannot_be_sent_is_refused_before_a_person_is_asked() {
    for (world, event, reason) in [
        (json!({"head": "4".repeat(40)}), "COMMENT", "head changed"),
        (json!({"state": "closed"}), "COMMENT", "closed"),
        (
            json!({"author": "Owner"}),
            "APPROVE",
            "your own pull request",
        ),
        (
            json!({"author": "owner"}),
            "REQUEST_CHANGES",
            "your own pull request",
        ),
    ] {
        let fixture = Fixture::start(route);
        let home = home();
        fixture.world.lock().unwrap().extra = world;
        let error = preview(&fixture, &home, &review(event, &Value::Null)).unwrap_err();
        assert!(error.contains(reason), "{event}: {error}");
    }
    let fixture = Fixture::start(route);
    let home = home();
    fixture.world.lock().unwrap().extra = json!({"author": "owner"});
    preview(&fixture, &home, &review("COMMENT", &Value::Null)).expect("authors may comment");
    assert_eq!(fixture.count("GET", FILES), 0, "no comments, no diff read");
}

#[test]
fn a_recorded_review_can_be_asked_about_after_the_head_moves() {
    let fixture = Fixture::start(route);
    let home = home();
    let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
    let args = review("COMMENT", &Value::Null);
    let cancel = AtomicBool::new(false);
    let submit = || {
        mcp.approval_preview("submit_review", &args, &cancel)
            .unwrap()?;
        mcp.call("submit_review", &args, &cancel)
    };
    assert_eq!(submit().unwrap().data.unwrap()["phase"], "applied");
    fixture.world.lock().unwrap().extra["head"] = json!("4".repeat(40));
    assert_eq!(submit().unwrap().data.unwrap()["phase"], "applied");
    assert_eq!(fixture.count("POST", REVIEWS), 1);
}

#[test]
fn review_is_refused_if_pull_closes_during_diff_read() {
    fn closes(world: &mut World, request: &Request, url: &str) -> Reply {
        let reply = route(world, request, url);
        if request.path == FILES {
            world.extra["state"] = json!("closed");
        }
        reply
    }
    let fixture = Fixture::start(closes);
    let home = home();
    let comments = json!([{"path": "src/a.rs", "side": "RIGHT", "line": 3, "body": "x"}]);
    let error = preview(&fixture, &home, &review("COMMENT", &comments)).unwrap_err();
    assert!(error.contains("changed"), "{error}");
    assert_eq!(fixture.count("POST", REVIEWS), 0);
}

#[test]
fn summary_review_honors_an_explicit_base() {
    let fixture = Fixture::start(route);
    let home = home();
    let mut args = review("COMMENT", &Value::Null);
    args["base_sha"] = json!("5".repeat(40));
    let error = preview(&fixture, &home, &args).unwrap_err();
    assert!(error.contains("base changed"), "{error}");
    assert_eq!(fixture.count("POST", REVIEWS), 0);
}

#[test]
fn inline_comments_are_not_sent_on_another_base_than_the_reviewed_one() {
    let fixture = Fixture::start(route);
    let home = home();
    let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
    let comments = json!([{"path": "src/a.rs", "side": "LEFT", "line": 21, "body": "x"}]);
    let args = review("COMMENT", &comments);
    let cancel = AtomicBool::new(false);
    mcp.approval_preview("submit_review", &args, &cancel)
        .unwrap()
        .unwrap();
    // retargeted while a person decides: same head, and the line still exists.
    fixture.world.lock().unwrap().extra["base"] = json!("5".repeat(40));
    let status = mcp.call("submit_review", &args, &cancel).unwrap();
    assert_ne!(status.data.unwrap()["phase"], "applied");
    assert_eq!(fixture.count("POST", REVIEWS), 0);

    let mut other = args.clone();
    other["operation_id"] = json!("c8".repeat(16));
    let error = preview(&fixture, &home, &other).unwrap_err();
    assert!(error.contains("base changed"), "{error}");
    other.as_object_mut().unwrap().remove("base_sha");
    let error = preview(&fixture, &home, &other).unwrap_err();
    assert!(error.contains("base_sha"), "{error}");
}

#[test]
fn an_unreadably_large_record_is_not_written_or_sent() {
    let fixture = Fixture::start(route);
    let home = home();
    let comment =
        json!({"path": "src/a.rs", "side": "RIGHT", "line": 3, "body": "x".repeat(50_000)});
    let mut request = review("COMMENT", &json!(vec![comment; 530]));
    let fields = request.as_object_mut().unwrap();
    fields.remove("repository");
    let id = fields.remove("operation_id").unwrap();
    fields.insert("id".into(), id.clone());
    fields.insert("kind".into(), json!("review.create"));
    let service = service(&fixture, home.path(), "t1");
    let result = run(service.submit(OWNER, REPO, "ios", serde_json::from_value(request).unwrap()));
    assert!(result.is_err());
    assert!(run(service.operation(id.as_str().unwrap())).is_err());
    assert_eq!(fixture.count("POST", REVIEWS), 0);
}

#[test]
fn a_large_review_record_is_readable_after_a_restart() {
    let fixture = Fixture::start(route);
    let home = home();
    let comment =
        json!({"path": "src/a.rs", "side": "RIGHT", "line": 3, "body": "x".repeat(50_000)});
    // as large as the 6400 KiB the operation route reads. this is the service
    // and its record only: the route and the MCP manager apply their own limits.
    let args = review("COMMENT", &json!(vec![comment; 130]));
    assert!((6300 << 10..6400 << 10).contains(&args.to_string().len()));
    let cancel = AtomicBool::new(false);
    for _ in 0..2 {
        // each a new server: the second only has the record to answer from,
        // and refuses the id if the comments it kept are not these.
        let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
        mcp.approval_preview("submit_review", &args, &cancel)
            .unwrap()
            .unwrap();
        let status = mcp.call("submit_review", &args, &cancel).unwrap();
        assert_eq!(status.data.unwrap()["phase"], "applied");
        let id = args["operation_id"].as_str().unwrap();
        let known = run(service(&fixture, home.path(), "t1").operation(id)).unwrap();
        assert_eq!(known["phase"], "applied", "{known}");
    }
    assert_eq!(fixture.count("POST", REVIEWS), 1);
}

#[test]
fn a_review_whose_outcome_was_not_saved_is_not_sent_again() {
    use std::os::unix::fs::PermissionsExt as _;
    fn mode(directory: &str, mode: u32) {
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    fn unwritable(world: &mut World, request: &Request, url: &str) -> Reply {
        if request.method == "POST" && request.path == REVIEWS {
            mode(world.extra["operations"].as_str().unwrap(), 0o500);
        }
        route(world, request, url)
    }
    let fixture = Fixture::start(unwritable);
    let home = home();
    let operations = home.path().join("state/operations");
    let operations = operations.to_str().unwrap();
    fixture.world.lock().unwrap().extra = json!({"operations": operations});
    let args = review("COMMENT", &Value::Null);
    let cancel = AtomicBool::new(false);
    let submit = || {
        let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
        mcp.approval_preview("submit_review", &args, &cancel)
            .unwrap()?;
        mcp.call("submit_review", &args, &cancel)
    };
    submit().expect_err("the outcome could not be saved");
    mode(operations, 0o700);
    let status = submit().unwrap().data.unwrap();
    assert_eq!(status["phase"], "unknown", "{status}");
    assert_eq!(fixture.count("POST", REVIEWS), 1);
}

#[test]
fn a_review_for_another_account_is_refused_before_a_person_is_asked() {
    let fixture = Fixture::start(route);
    let home = home();
    let mut args = review("COMMENT", &Value::Null);
    args["review_login"] = json!("Owner");
    preview(&fixture, &home, &args).expect("logins ignore case");
    args["review_login"] = json!("someone-else");
    let error = preview(&fixture, &home, &args).unwrap_err();
    assert!(error.contains("someone-else"), "{error}");
}

#[test]
fn malformed_comments_never_reach_github() {
    let fixture = Fixture::start(route);
    let home = home();
    let good = json!({"path": "src/a.rs", "side": "RIGHT", "line": 3, "body": "x"});
    let with = |key: &str, value: Value| {
        let mut comment = good.clone();
        comment[key] = value;
        json!([good, comment])
    };
    for comments in [
        json!([]),
        with("body", json!(" ")),
        with("path", json!("")),
        with("side", json!("right")),
        with("line", json!(0)),
        with("start_line", json!(0)),
        with("start_line", json!(3)),
        with("position", json!(3)),
    ] {
        preview(&fixture, &home, &review("COMMENT", &comments)).expect_err("malformed");
    }
    assert_eq!(fixture.world.lock().unwrap().seen, []);
}

#[test]
fn one_file_read_returns_every_patch_that_fits() {
    fn large(world: &mut World, request: &Request, url: &str) -> Reply {
        if request.path == FILES {
            // quotes double when the reply is encoded.
            let big = "\"".repeat(20 << 10);
            return Reply::Paged(
                json!([
                    file("a", Some(&big)),
                    file("b", Some(&big)),
                    file("c", Some(PATCH)),
                    file("d", None)
                ]),
                None,
            );
        }
        route(world, request, url)
    }
    let fixture = Fixture::start(large);
    let home = home();
    let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
    let read = |extra: Value| {
        let mut args = json!({"repository": "o/r", "number": 3});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        mcp.call("list_pull_files", &args, &AtomicBool::new(false))
    };
    let states = |result: &ev_mcp::ToolResult| {
        assert!(result.text.len() <= ev_tools::MAX_OUTPUT);
        let shown: Value = serde_json::from_str(&result.text).unwrap();
        let rows = shown["items"].as_array().unwrap().clone();
        rows.iter()
            .map(|row| {
                (
                    row["patch"].is_string(),
                    row["patch_state"].as_str().unwrap().to_owned(),
                )
            })
            .collect::<Vec<_>>()
    };
    let all = read(json!({"patches": true})).unwrap();
    let expect = |rows: &[(bool, &str)]| {
        rows.iter()
            .map(|(p, s)| (*p, (*s).to_owned()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        states(&all),
        expect(&[
            (true, "available"),
            (false, "omitted"),
            (true, "available"),
            (false, "unavailable")
        ])
    );
    assert_eq!(all.data.unwrap()["patches_omitted"], 1);
    // the one left out is still read by its path.
    let one = read(json!({"path": "b"})).unwrap();
    assert_eq!(states(&one), expect(&[(true, "available")]));
    assert!(
        states(&read(json!({})).unwrap())
            .iter()
            .all(|(patch, _)| !patch)
    );
    let one_with_patches = read(json!({"path": "b", "patches": true})).unwrap();
    assert_eq!(states(&one_with_patches), states(&one));
}
