use super::*;

const COMMENTS: &str = "/repos/o/r/pulls/3/comments";
const PATH: &str = "src/résumé old.rs";

fn inline(world: &mut World, request: &Request, url: &str) -> Reply {
    match (request.method.as_str(), request.path.as_str()) {
        ("POST", COMMENTS) => {
            let mut comment = request.body.clone();
            comment["id"] = json!(123);
            comment["user"] = json!({"login": "owner"});
            world.comments.push(comment.clone());
            if world.after_apply.take() == Some("drop") {
                Reply::Drop
            } else {
                Reply::Json(201, comment)
            }
        }
        ("GET", COMMENTS) => {
            let shown = world.listed.unwrap_or(world.comments.len());
            Reply::Paged(json!(world.comments[..shown]), None)
        }
        _ => github(world, request, url),
    }
}

fn draft() -> Value {
    json!({"id": "d7".repeat(16), "kind": "review_comment.create", "number": 3,
        "body": "why this line?", "path": PATH, "side": "LEFT", "line": 7, "commit_id": HEAD})
}

#[test]
fn review_comment_retains_its_anchor_across_a_lost_reply() {
    let fixture = Fixture::start(inline);
    let home = home();
    let first = service(&fixture, home.path(), "t1");
    {
        let mut world = fixture.world.lock().unwrap();
        world.after_apply = Some("drop");
        world.listed = Some(0);
    }
    let draft = draft();
    let id = draft["id"].as_str().unwrap();
    let request: OperationRequest = serde_json::from_value(draft.clone()).unwrap();
    assert_eq!(
        run(first.submit(OWNER, "other", "ios", request.clone()))
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    assert_eq!(fixture.world.lock().unwrap().seen.len(), 0);
    assert_eq!(
        run(first.submit(OWNER, REPO, "ios", request.clone())).unwrap()["phase"],
        "unknown"
    );
    let created = fixture.world.lock().unwrap().comments[0].clone();
    assert_eq!(
        created,
        json!({"body": format!("why this line?\n\n{}", marker(id)),
        "path": PATH, "side": "LEFT", "line": 7, "commit_id": HEAD, "user": {"login":"owner"}, "id":123})
    );
    drop(first);
    let rotated = service(&fixture, home.path(), "t2");
    let seen = fixture.world.lock().unwrap().seen.len();
    assert_eq!(
        run(rotated.operation(id)).unwrap_err().code,
        ErrorCode::Unavailable
    );
    assert_eq!(fixture.world.lock().unwrap().seen.len(), seen);
    let restarted = service(&fixture, home.path(), "t1");
    assert_eq!(
        run(restarted.submit(OWNER, REPO, "ios", request.clone())).unwrap()["phase"],
        "unknown"
    );
    for (field, changed) in [
        ("path", json!("other.rs")),
        ("side", json!("RIGHT")),
        ("line", json!(8)),
        ("commit_id", json!("2".repeat(40))),
    ] {
        let mut changed_draft = draft.clone();
        changed_draft[field] = changed;
        let changed_request = serde_json::from_value(changed_draft).unwrap();
        assert_eq!(
            run(restarted.submit(OWNER, REPO, "ios", changed_request))
                .unwrap_err()
                .code,
            ErrorCode::Conflict,
            "{field}"
        );
    }
    fixture.world.lock().unwrap().listed = None;
    let found = run(restarted.operation(id)).unwrap();
    assert_eq!(found["phase"], "applied");
    assert_eq!(found["reconciled"], true);
    assert_eq!(found["receipt"]["id"], 123);
    assert_eq!(found["receipt"]["body"], "why this line?");
    assert_eq!(
        run(restarted.submit(OWNER, REPO, "ios", request)).unwrap(),
        found
    );
    assert_eq!(fixture.count("POST", COMMENTS), 1);
}

#[test]
fn review_comment_rejects_bad_or_misplaced_anchor_fields() {
    let fixture = Fixture::start(inline);
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    let draft = draft();
    let invalid = |draft| {
        let request = serde_json::from_value(draft).unwrap();
        run(service.submit(OWNER, REPO, "ios", request))
            .unwrap_err()
            .code
    };
    for field in ["number", "body", "path", "side", "line", "commit_id"] {
        let mut missing = draft.clone();
        missing.as_object_mut().unwrap().remove(field);
        assert_eq!(invalid(missing), ErrorCode::Invalid, "{field}");
    }
    for (key, value) in [
        ("number", json!(0)),
        ("body", json!(" ")),
        ("path", json!("")),
        ("path", json!("bad\0name")),
        ("side", json!("left")),
        ("line", json!(0)),
        ("commit_id", json!("main")),
        ("comment_id", json!(12)),
    ] {
        let mut malformed = draft.clone();
        malformed[key] = value;
        assert_eq!(invalid(malformed), ErrorCode::Invalid, "{key}");
    }
    for field in ["path", "side", "line", "commit_id"] {
        let mut misused =
            json!({"id":draft["id"],"kind":"comment.create","number":7,"body":"hello"});
        misused[field] = draft[field].clone();
        assert_eq!(invalid(misused), ErrorCode::Invalid, "{field}");
    }
    assert_eq!(fixture.world.lock().unwrap().seen.len(), 0);
    assert!(!home.path().join("state/operations").exists());
}

const ROOT: u64 = 3_123_456_789;

fn resolution_fixture(world: &mut World, request: &Request, url: &str) -> Reply {
    if request.path != "/graphql" {
        return github(world, request, url);
    }
    let document = request.body["query"].as_str().unwrap();
    let state = world.next_id == 1;
    if document.starts_with("query") {
        assert!(document.contains("fullDatabaseId"));
        assert_eq!(request.body["variables"]["id"], "thread");
        let mut node = json!({
            "__typename":"PullRequestReviewThread", "id":"thread", "isResolved":state,
            "pullRequest":{"number":3}, "repository":{"nameWithOwner":"O/R"},
            "comments":{"nodes":[{"fullDatabaseId":ROOT.to_string()}]},
            "viewerCanResolve":true, "viewerCanUnresolve":true
        });
        match world.job_status {
            "wrong-pr" => node["pullRequest"]["number"] = json!(4),
            "wrong-repo" => node["repository"]["nameWithOwner"] = json!("o/other"),
            "wrong-type" => node["__typename"] = json!("Issue"),
            "null" => node = Value::Null,
            "denied" => node["viewerCanResolve"] = json!(false),
            "missing" => {
                node.as_object_mut().unwrap().remove("viewerCanResolve");
            }
            "hidden" if state => return Reply::Json(503, json!({})),
            "old-ghes" => {
                return Reply::Json(200, undefined("PullRequestReviewComment", "fullDatabaseId"));
            }
            _ => {}
        }
        return Reply::Json(200, json!({"data":{"node":node}}));
    }
    let desired = !state;
    let field = if desired {
        "resolveReviewThread"
    } else {
        "unresolveReviewThread"
    };
    assert!(document.contains(&format!("{{{field}(")));
    assert_eq!(request.body["variables"]["input"]["threadId"], "thread");
    let mut response = json!({"data":{(field):{"thread":{"id":"thread", "isResolved":desired}}}});
    match world.after_apply.take() {
        Some("drop") => {
            world.next_id = u64::from(desired);
            return Reply::Drop;
        }
        Some("mixed") => response["errors"] = json!([{"message":"partial response"}]),
        Some("ambiguous") => response = json!({"errors":[{"message":"Permission denied"}]}),
        Some("validation") => response = undefined("Mutation", field),
        _ => world.next_id = u64::from(desired),
    }
    Reply::Json(200, response)
}

fn undefined(parent: &str, field: &str) -> Value {
    json!({"errors":[{"extensions":{"code":"undefinedField", "typeName":parent, "fieldName":field}}]})
}

fn resolution_request(id: &str, desired: bool, root: u64) -> OperationRequest {
    serde_json::from_value(
        json!({"id":id,"kind":"review_thread.set_resolution","number":3,
        "thread_id":"thread","comment_id":root,"resolved":desired}),
    )
    .unwrap()
}

#[test]
fn review_thread_sets_explicit_state_once() {
    let fixture = Fixture::start(resolution_fixture);
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    for (i, desired, expected_calls) in [(1, true, 2), (2, true, 3), (3, false, 5), (4, false, 6)] {
        let id = format!("{i:032x}");
        let result =
            run(service.submit(OWNER, REPO, "ios", resolution_request(&id, desired, ROOT)))
                .unwrap();
        assert_eq!(result["phase"], "applied");
        assert_eq!(result["reconciled"], false);
        assert_eq!(
            result["receipt"],
            json!({"number":3,"comment_id":ROOT,"thread_id":"thread","resolved":desired})
        );
        assert_eq!(fixture.count("POST", "/graphql"), expected_calls);
    }
    let result = run(service.submit(
        OWNER,
        REPO,
        "ios",
        resolution_request(&"a".repeat(32), true, ROOT + 1),
    ))
    .unwrap();
    assert_eq!(result["phase"], "rejected");
    assert_eq!(fixture.count("POST", "/graphql"), 7);
}

#[test]
fn review_thread_lost_reply_reconciles_without_resending() {
    let fixture = Fixture::start(resolution_fixture);
    let home = home();
    let first = service(&fixture, home.path(), "t1");
    {
        let mut world = fixture.world.lock().unwrap();
        world.after_apply = Some("drop");
        world.job_status = "hidden";
    }
    let id = "a".repeat(32);
    let request = resolution_request(&id, true, ROOT);
    assert_eq!(
        run(first.submit(OWNER, REPO, "ios", request.clone())).unwrap()["phase"],
        "unknown"
    );
    fixture.world.lock().unwrap().next_id = 0;
    assert_eq!(run(first.operation(&id)).unwrap()["phase"], "unknown");
    let rotated = service(&fixture, home.path(), "t2");
    assert_eq!(
        run(rotated.operation(&id)).unwrap_err().code,
        ErrorCode::Unavailable
    );
    assert_eq!(fixture.count("POST", "/graphql"), 4);
    {
        let mut world = fixture.world.lock().unwrap();
        world.next_id = 1;
        world.job_status = "";
    }
    let restarted = service(&fixture, home.path(), "t1");
    let found = run(restarted.operation(&id)).unwrap();
    assert_eq!(found["phase"], "applied");
    assert_eq!(found["reconciled"], true);
    assert_eq!(found["receipt"]["comment_id"], ROOT);
    assert_eq!(
        run(restarted.submit(OWNER, REPO, "ios", request)).unwrap(),
        found
    );
    assert_eq!(fixture.count("POST", "/graphql"), 5);
}

#[test]
fn review_thread_fails_closed_before_dispatch() {
    let fixture = Fixture::start(resolution_fixture);
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    for (i, mode) in [
        "wrong-pr",
        "wrong-repo",
        "wrong-type",
        "null",
        "denied",
        "missing",
        "old-ghes",
    ]
    .into_iter()
    .enumerate()
    {
        fixture.world.lock().unwrap().job_status = mode;
        let request = resolution_request(&format!("{i:032x}"), true, ROOT);
        let result = run(service.submit(OWNER, REPO, "ios", request)).unwrap();
        assert_eq!(result["phase"], "rejected", "{mode}");
        assert_eq!(fixture.count("POST", "/graphql"), i + 1, "{mode}");
    }
}

#[test]
fn review_thread_distinguishes_validation_from_ambiguity() {
    for (mode, phase) in [
        ("validation", "rejected"),
        ("mixed", "unknown"),
        ("ambiguous", "unknown"),
    ] {
        let fixture = Fixture::start(resolution_fixture);
        let home = home();
        let service = service(&fixture, home.path(), "t1");
        fixture.world.lock().unwrap().after_apply = Some(mode);
        let id = "b".repeat(32);
        let request = resolution_request(&id, true, ROOT);
        assert_eq!(
            run(service.submit(OWNER, REPO, "ios", request.clone())).unwrap()["phase"],
            phase
        );
        assert_eq!(
            run(service.submit(OWNER, REPO, "ios", request)).unwrap()["phase"],
            phase
        );
        assert_eq!(
            fixture.count("POST", "/graphql"),
            if phase == "unknown" { 4 } else { 2 }
        );
    }
}

#[test]
fn expired_queued_review_thread_cannot_dispatch_before_recover() {
    for entry in ["GET", "POST", "recover"] {
        let fixture = Fixture::start(resolution_fixture);
        let home = home();
        let first = service(&fixture, home.path(), "t1");
        let id = "e1".repeat(16);
        let request = resolution_request(&id, true, ROOT);
        // Seed a real fingerprint and credential without sending a mutation.
        fixture.world.lock().unwrap().next_id = 1;
        assert_eq!(
            run(first.submit(OWNER, REPO, "ios", request.clone())).unwrap()["phase"],
            "applied"
        );
        let path = home
            .path()
            .join("state/operations")
            .join(format!("{id}.json"));
        let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        record["phase"] = json!("queued");
        record["receipt"] = Value::Null;
        record["finished"] = json!("");
        record["created"] = json!((chrono::Utc::now() - chrono::TimeDelta::hours(2)).to_rfc3339());
        ev_store::fs::replace(&path, record.to_string().as_bytes()).unwrap();
        fixture.world.lock().unwrap().next_id = 0;
        let restarted = service(&fixture, home.path(), "t1");
        let status = match entry {
            "POST" => run(restarted.submit(OWNER, REPO, "ios", request)).unwrap(),
            "recover" => {
                assert_eq!(run(restarted.recover()), 1);
                run(restarted.operation(&id)).unwrap()
            }
            _ => run(restarted.operation(&id)).unwrap(),
        };
        assert_eq!(status["phase"], "rejected", "{entry}: {status}");
        assert_eq!(
            fixture.count("POST", "/graphql"),
            1,
            "{entry}: only seed read"
        );
        assert_eq!(
            fixture.world.lock().unwrap().next_id,
            0,
            "{entry}: no mutation"
        );
    }
}
