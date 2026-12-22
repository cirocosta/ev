use super::*;

fn upstream(world: &mut World, request: &Request, url: &str) -> Reply {
    if request.method == "GET" && request.path == "/repos/o/r/pulls/3" {
        return Reply::Json(
            200,
            json!({"number": 3, "node_id": "pull", "state": "open", "draft": true,
                "head": {"sha": "1".repeat(40)}, "base": {"sha": "2".repeat(40)}}),
        );
    }
    if request.method == "GET" && request.path == "/repos/o/r/issues/3/comments" {
        return Reply::Paged(json!([]), None);
    }
    if request.path != "/graphql" {
        return github(world, request, url);
    }
    if request.body["query"].as_str().unwrap().starts_with("query") {
        if request.body["query"]
            .as_str()
            .unwrap()
            .contains("reviewThreads")
        {
            return Reply::Json(403, json!({}));
        }
        world.seen.push(("QUERY".into(), "ready".into(), None));
        let can_update = world.job_status != "denied";
        let viewer = if world.job_status == "switch" {
            "other"
        } else {
            "viewer"
        };
        let state = match world.job_status {
            "closed" => "CLOSED",
            "merged" => "MERGED",
            "unavailable" => return Reply::Json(503, json!({})),
            _ => "OPEN",
        };
        return Reply::Json(
            200,
            json!({"data":{"viewer":{"id":viewer},"repository":{"pullRequest":{"id":"pull","state":state,"isDraft":world.next_id == 0,"viewerCanUpdate":can_update}}}}),
        );
    }
    assert!(
        request.body["query"]
            .as_str()
            .unwrap()
            .contains("markPullRequestReadyForReview")
    );
    assert_eq!(request.body["variables"]["input"]["pullRequestId"], "pull");
    assert_eq!(world.next_id, 0, "duplicate mutation");
    world.next_id = 1;
    if world.after_apply.take() == Some("drop") {
        return Reply::Drop;
    }
    Reply::Json(
        200,
        json!({"data":{"markPullRequestReadyForReview":{"pullRequest":{"id":"pull","state":"OPEN","isDraft":false}}}}),
    )
}

fn ready(id: &str) -> OperationRequest {
    OperationRequest {
        id: id.into(),
        kind: "pull.mark_ready".into(),
        number: Some(3),
        pull_node_id: Some("pull".into()),
        viewer_node_id: Some("viewer".into()),
        ..Default::default()
    }
}

#[test]
fn effective_lost_reply_is_unknown_until_status_and_never_replayed() {
    let fixture = Fixture::start(upstream);
    let home = home();
    let svc = service(&fixture, home.path(), "t1");
    let id = "a".repeat(32);
    {
        let mut world = fixture.world.lock().unwrap();
        world.next_id = 0;
        world.after_apply = Some("drop");
    }
    for calls in [2, 3] {
        assert_eq!(
            run(svc.submit(OWNER, REPO, "ios", ready(&id))).unwrap()["phase"],
            "unknown"
        );
        assert_eq!(fixture.count("POST", "/graphql"), calls);
    }
    for mode in ["switch", "unavailable"] {
        fixture.world.lock().unwrap().job_status = mode;
        assert_eq!(
            run(svc.submit(OWNER, REPO, "ios", ready(&id)))
                .unwrap_err()
                .code,
            ErrorCode::Unavailable
        );
        assert_eq!(
            run(svc.ready_status(&id)).unwrap_err().code,
            ErrorCode::Unavailable
        );
    }
    fixture.world.lock().unwrap().job_status = "";
    let status = run(svc.ready_status(&id)).unwrap();
    assert_eq!(status["receipt"]["ready_outcome"], "ready_on_github");
    assert_eq!(status["ready_observation"], "ready");
    assert_eq!(fixture.count("POST", "/graphql"), 8);
    fixture.world.lock().unwrap().next_id = 0;
    let status = run(svc.ready_status(&id)).unwrap();
    assert_eq!(status["historical"], true);
    assert!(status.get("ready_observation").is_none());
    fixture.world.lock().unwrap().job_status = "switch";
    assert_eq!(
        run(svc.ready_status(&id)).unwrap_err().code,
        ErrorCode::Unavailable
    );
}

#[test]
fn github_mcp_keeps_a_rejected_ready_operation_visible() {
    let fixture = Fixture::start(upstream);
    let home = home();
    let svc = service(&fixture, home.path(), "t1");
    let id = "d".repeat(32);
    let mut request = ready(&id);
    request.pull_node_id = Some("wrong-pull".into());
    let submitted = run(svc.submit(OWNER, REPO, "mcp", request)).unwrap();
    assert_eq!(submitted["phase"], "rejected");
    let calls = fixture.count("POST", "/graphql");
    let observed = run(svc.observe_operation(OWNER, REPO, &id)).unwrap();
    assert_eq!(observed["error"], submitted["error"]);
    assert_eq!(observed["phase"], "rejected");
    assert_eq!(fixture.count("POST", "/graphql"), calls);
}

#[test]
fn missing_queued_and_interrupted_ready_status_do_not_dispatch() {
    let fixture = Fixture::start(upstream);
    let home = home();
    let svc = service(&fixture, home.path(), "t1");
    let id = "b".repeat(32);
    let path = home
        .path()
        .join("state/operations")
        .join(format!("{id}.json"));
    assert_eq!(
        run(svc.ready_status(&id)).unwrap_err().code,
        ErrorCode::NotFound
    );
    assert!(!path.exists());
    assert_eq!(fixture.count("POST", "/graphql"), 0);
    fixture.world.lock().unwrap().next_id = 1;
    let status = run(svc.submit(OWNER, REPO, "ios", ready(&id))).unwrap();
    assert_eq!(status["receipt"]["ready_outcome"], "already_ready");
    assert_eq!(fixture.count("POST", "/graphql"), 1);
    let load = || -> Value { serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap() };
    let mut record = load();
    record["receipt"] = Value::Null;
    record["finished"] = json!("");
    record["phase"] = json!("queued");
    ev_store::fs::replace(&path, record.to_string().as_bytes()).unwrap();
    assert_eq!(run(svc.ready_status(&id)).unwrap()["phase"], "queued");
    assert_eq!(load(), record);
    fixture.world.lock().unwrap().job_status = "switch";
    assert_eq!(
        run(svc.ready_status(&id)).unwrap_err().code,
        ErrorCode::Unavailable
    );
    assert_eq!(load(), record);
    assert_eq!(fixture.count("POST", "/graphql"), 3);
    record["phase"] = json!("claimed");
    ev_store::fs::replace(&path, record.to_string().as_bytes()).unwrap();
    assert_eq!(
        run(svc.submit(OWNER, REPO, "ios", ready(&id)))
            .unwrap_err()
            .code,
        ErrorCode::Unavailable
    );
    assert_eq!(load()["phase"], "unknown");
    fixture.world.lock().unwrap().next_id = 0;
    for (state, observed) in [
        ("", "still_draft"),
        ("closed", "closed"),
        ("merged", "merged"),
    ] {
        fixture.world.lock().unwrap().job_status = state;
        let result = run(svc.ready_status(&id)).unwrap();
        assert_eq!(result["phase"], "unknown");
        assert_eq!(result["ready_observation"], observed);
        assert_eq!(load()["phase"], "unknown");
    }
    assert_eq!(fixture.count("POST", "/graphql"), 7);
}

#[test]
fn reading_a_draft_never_waits_on_ready_eligibility() {
    let fixture = Fixture::start(upstream);
    let home = home();
    let svc = service(&fixture, home.path(), "t1");
    fixture.world.lock().unwrap().next_id = 0;
    let detail = run(svc.pull(OWNER, REPO, 3)).unwrap();
    assert_eq!(detail["item"]["state"], "draft");
    assert!(detail.get("ready").is_none());
    assert_eq!(fixture.count("QUERY", "ready"), 0);
    assert_eq!(
        run(svc.pull_ready(OWNER, REPO, 3)).unwrap(),
        json!({"number": 3, "ready": {"pull_node_id":"pull","viewer_node_id":"viewer"}})
    );
    assert_eq!(fixture.count("QUERY", "ready"), 1);
    for state in ["denied", "closed", "merged"] {
        fixture.world.lock().unwrap().job_status = state;
        assert!(run(svc.pull_ready(OWNER, REPO, 3)).unwrap()["ready"].is_null());
    }
    fixture.world.lock().unwrap().job_status = "";
    fixture.world.lock().unwrap().next_id = 1;
    assert!(run(svc.pull_ready(OWNER, REPO, 3)).unwrap()["ready"].is_null());
    fixture.world.lock().unwrap().job_status = "unavailable";
    assert_eq!(
        run(svc.pull_ready(OWNER, REPO, 3)).unwrap_err().code,
        ErrorCode::Unavailable
    );
    assert_eq!(fixture.count("POST", "/graphql"), 7);
}
