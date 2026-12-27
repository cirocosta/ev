use super::*;

const PULL: &str = "/repos/o/r/pulls/3";
const MERGE: &str = "/repos/o/r/pulls/3/merge";

pub(crate) fn route(world: &mut World, request: &Request, url: &str) -> Reply {
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/repos/o/r") => Reply::Json(
            200,
            json!({"permissions": {"push": true, "pull": true}, "default_branch": "main",
                "allow_squash_merge": true, "allow_merge_commit": false, "allow_rebase_merge": true}),
        ),
        ("GET", PULL)
            if world.extra["unreadable_after_merge"] == true
                && world.extra["pull"]["merged"] == true =>
        {
            Reply::Json(404, json!({"message": "Not Found"}))
        }
        ("GET", PULL) => {
            let Reply::Json(200, mut pull) = github(world, request, url) else {
                panic!("missing fixture pull request");
            };
            pull["merged"] = json!(false);
            pull["mergeable"] = json!(true);
            pull["mergeable_state"] = json!("clean");
            for (key, value) in world.extra["pull"].as_object().into_iter().flatten() {
                pull[key] = value.clone();
            }
            Reply::Json(200, pull)
        }
        ("PUT", MERGE) => {
            world.extra["sent"] = request.body.clone();
            if let Some(status) = world.extra["refuse"].as_u64() {
                return Reply::Json(
                    u16::try_from(status).unwrap(),
                    json!({"message": "Pull Request is not mergeable"}),
                );
            }
            world.extra["pull"] = json!({
                "state": "closed",
                "merged": true,
                "merge_commit_sha": "9".repeat(40),
                "merged_by": {"login": world.extra["by"].as_str().unwrap_or("owner")},
            });
            if let Some(base) = world.extra["retarget_on_merge"].as_str() {
                world.extra["pull"]["base"] = json!({"ref": base, "repo": {"full_name": "o/r"}});
            }
            match world.after_apply {
                Some("drop") => Reply::Drop,
                _ => Reply::Json(200, json!({"merged": true, "sha": "9".repeat(40)})),
            }
        }
        _ => github(world, request, url),
    }
}

fn merge() -> OperationRequest {
    serde_json::from_value(json!({
        "id": "c4".repeat(16), "kind": "pull.merge", "number": 3,
        "commit_id": HEAD, "base": "main", "merge_method": "squash",
    }))
    .unwrap()
}

#[test]
fn merge_checks_must_pass_before_dispatch() {
    let fixture = Fixture::start(route);
    fixture.world.lock().unwrap().statuses_fail = true;
    let home = home();
    let owner = service(&fixture, home.path(), "t1");
    let request = OperationRequest {
        checks: Some("passed".into()),
        ..merge()
    };
    let status = run(owner.submit(OWNER, REPO, "desk", request)).unwrap();
    assert_eq!(status["phase"], "rejected", "{status}");
    let message = text(&status["error"], "message");
    for phrase in [
        "checks=passed",
        "deploy: failed",
        "statuses could not be read",
        "Bad Gateway",
        HEAD,
        "Nothing was sent",
        "get_checks",
        "number=3",
        "new operation_id",
    ] {
        assert!(message.contains(phrase), "missing {phrase}: {message}");
    }
    assert_eq!(fixture.count("PUT", MERGE), 0);
}

#[test]
fn merge_names_empty_checks_plainly() {
    let fixture = Fixture::start(|world, request, url| {
        if request.path.ends_with("/check-runs") {
            return Reply::Paged(json!({"check_runs": []}), None);
        }
        if request.path.ends_with("/status") {
            return Reply::Paged(json!({"statuses": []}), None);
        }
        route(world, request, url)
    });
    let home = home();
    let owner = service(&fixture, home.path(), "t1");
    let status = run(owner.submit(
        OWNER,
        REPO,
        "desk",
        OperationRequest {
            checks: Some("passed".into()),
            ..merge()
        },
    ))
    .unwrap();
    assert_eq!(status["phase"], "rejected", "{status}");
    let message = text(&status["error"], "message");
    for phrase in ["there are no checks.", "Nothing was sent", "get_checks"] {
        assert!(message.contains(phrase), "missing {phrase}: {message}");
    }
    assert!(!message.contains('('), "{message}");
    assert_eq!(fixture.count("PUT", MERGE), 0);
}

#[test]
fn a_merge_reads_checks_only_when_requested() {
    for checks in [None, Some("any"), Some("passed")] {
        let fixture = Fixture::start(|world, request, url| {
            if request.path.ends_with("/check-runs") {
                return Reply::Paged(
                    json!({"check_runs": [{"id": 77, "name": "build",
                    "status": "completed", "conclusion": "success"}]}),
                    None,
                );
            }
            route(world, request, url)
        });
        let home = home();
        let owner = service(&fixture, home.path(), "t1");
        let status = run(owner.submit(
            OWNER,
            REPO,
            "desk",
            OperationRequest {
                checks: checks.map(str::to_owned),
                ..merge()
            },
        ))
        .unwrap();
        assert_eq!(status["phase"], "applied", "{checks:?}: {status}");
        assert_eq!(fixture.count("PUT", MERGE), 1);
        for endpoint in ["check-runs", "status"] {
            assert_eq!(
                fixture.count("GET", &format!("/repos/o/r/commits/{HEAD}/{endpoint}")),
                usize::from(checks == Some("passed")),
                "{checks:?}: {endpoint}"
            );
        }
    }
}

#[test]
fn a_retarget_during_passing_checks_is_not_merged() {
    let fixture = Fixture::start(|world, request, url| {
        if request.path.ends_with("/check-runs") {
            world.extra["pull"]["base"] = json!({"ref": "next", "repo": {"full_name": "o/r"}});
            return Reply::Paged(json!({"check_runs": []}), None);
        }
        route(world, request, url)
    });
    let home = home();
    let owner = service(&fixture, home.path(), "t1");
    let status = run(owner.submit(
        OWNER,
        REPO,
        "desk",
        OperationRequest {
            checks: Some("passed".into()),
            ..merge()
        },
    ))
    .unwrap();
    assert_eq!(status["phase"], "rejected", "{status}");
    assert!(
        text(&status["error"], "message").contains("now merges into next"),
        "{status}"
    );
    assert_eq!(fixture.count("PUT", MERGE), 0);
}

#[test]
fn a_merge_pins_the_head_and_applies_once() {
    let fixture = Fixture::start(route);
    let home = home();
    let owner = service(&fixture, home.path(), "t1");
    let status = run(owner.submit(OWNER, REPO, "desk", merge())).unwrap();
    assert_eq!(status["phase"], "applied", "{status}");
    assert_eq!(
        status["receipt"],
        json!({"number": 3, "merged": true, "sha": "9".repeat(40), "merge_method": "squash", "base": "main"})
    );
    assert_eq!(
        fixture.world.lock().unwrap().extra["sent"],
        json!({"sha": HEAD, "merge_method": "squash"})
    );
    // the same id observes; it never merges again.
    let again = run(owner.submit(OWNER, REPO, "desk", merge())).unwrap();
    assert_eq!(again["phase"], "applied");
    assert_eq!(fixture.count("PUT", MERGE), 1);
}

#[test]
fn a_successful_merge_reports_a_retargeted_or_unverified_base() {
    for (extra, base, warning) in [
        (
            json!({"retarget_on_merge": "next"}),
            json!("next"),
            "Merged into next, not the requested branch main",
        ),
        (
            json!({"unreadable_after_merge": true}),
            Value::Null,
            "Merge succeeded, but the target branch is unverified",
        ),
    ] {
        let fixture = Fixture::start(route);
        let home = home();
        let owner = service(&fixture, home.path(), "t1");
        fixture.world.lock().unwrap().extra = extra;
        let status = run(owner.submit(OWNER, REPO, "desk", merge())).unwrap();
        assert_eq!(status["phase"], "applied", "{status}");
        assert_eq!(status["receipt"]["base"], base);
        assert_eq!(status["receipt"]["warning"], warning);
        assert_eq!(fixture.count("PUT", MERGE), 1);
        assert_eq!(fixture.count("GET", PULL), 2);
    }
}

#[test]
fn a_stop_during_the_base_read_leaves_the_merge_applied() {
    let fixture = Fixture::start(|world, request, url| {
        if request.method == "GET" && request.path == PULL && world.extra["pull"]["merged"] == true
        {
            return Reply::Hold;
        }
        route(world, request, url)
    });
    let home = home();
    let owner = service(&fixture, home.path(), "t1");
    run(async {
        tokio::select! {
            status = owner.submit(OWNER, REPO, "http", merge()) => panic!("write settled early: {status:?}"),
            reached = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while fixture.count("GET", PULL) < 2 {
                    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                }
            }) => reached.expect("missing post-merge base read"),
        }
        // Dropping the submission while the read is held simulates a stop.
    });
    drop(owner);
    fixture.open_gate();
    let restarted = service(&fixture, home.path(), "t1");
    assert_eq!(
        run(restarted.recover()),
        0,
        "the merge must already be applied"
    );
    let status = run(restarted.operation(&merge().id)).unwrap();
    assert_eq!(status["phase"], "applied", "{status}");
    assert_eq!(status["receipt"]["sha"], "9".repeat(40));
    assert_eq!(
        status["receipt"]["warning"],
        "Merge succeeded, but the target branch is unverified"
    );
    assert_eq!(fixture.count("PUT", MERGE), 1);
}

#[test]
fn a_pull_request_that_moved_is_not_merged() {
    for (change, said) in [
        (json!({"head": {"sha": "2".repeat(40)}}), "has new commits"),
        (json!({"state": "closed"}), "is closed"),
        (
            json!({"state": "closed", "merged": true}),
            "is already merged",
        ),
        (json!({"draft": true}), "is a draft"),
        (json!({"mergeable": false}), "has conflicts"),
        (
            json!({"base": {"ref": "main", "repo": {"full_name": "o/other"}}}),
            "could not verify",
        ),
        // its base was merged and deleted, and GitHub moved it on
        (
            json!({"base": {"ref": "next", "repo": {"full_name": "o/r"}}}),
            "now merges into next",
        ),
    ] {
        let fixture = Fixture::start(route);
        let home = home();
        let owner = service(&fixture, home.path(), "t1");
        fixture.world.lock().unwrap().extra["pull"] = change.clone();
        let status = run(owner.submit(OWNER, REPO, "desk", merge())).unwrap();
        assert_eq!(status["phase"], "rejected", "{change}: {status}");
        let message = status["error"]["message"].as_str().unwrap();
        assert!(message.contains(said), "{message}");
        assert!(message.contains("nothing was sent"), "{message}");
        assert_eq!(fixture.count("PUT", MERGE), 0, "{change}");
    }
}

#[test]
fn a_refused_merge_gives_githubs_reason() {
    for refuse in [405, 409, 422] {
        let fixture = Fixture::start(route);
        let home = home();
        let owner = service(&fixture, home.path(), "t1");
        fixture.world.lock().unwrap().extra["refuse"] = json!(refuse);
        let status = run(owner.submit(OWNER, REPO, "desk", merge())).unwrap();
        assert_eq!(status["phase"], "rejected", "{refuse}: {status}");
        let message = text(&status["error"], "message");
        for phrase in [
            "Pull Request is not mergeable",
            "no merge was applied",
            "get_pull_request",
            "number=3",
            "merge_methods",
        ] {
            assert!(message.contains(phrase), "{message}");
        }
    }
}

#[test]
fn a_lost_reply_counts_only_a_merge_by_the_same_account() {
    for (by, phase) in [("owner", "applied"), ("someone", "unknown")] {
        let fixture = Fixture::start(route);
        let home = home();
        let owner = service(&fixture, home.path(), "t1");
        {
            let mut world = fixture.world.lock().unwrap();
            world.after_apply = Some("drop");
            world.extra["by"] = json!(by);
        }
        let status = run(owner.submit(OWNER, REPO, "desk", merge())).unwrap();
        assert_eq!(status["phase"], phase, "{by}: {status}");
        if phase == "applied" {
            assert_eq!(status["receipt"]["base"], "main");
        }
        assert_eq!(fixture.count("PUT", MERGE), 1, "a merge is sent once");
    }
}

#[test]
fn a_desk_write_does_not_enter_the_ledger_under_another_account() {
    let fixture = Fixture::start(route);
    let home = home();
    let owner = service(&fixture, home.path(), "t1");
    for mut write in [merge(), comment_request(&"d4".repeat(16), "hello")] {
        write.expected_login = Some("old-viewer".into());
        let id = write.id.clone();
        let error = run(owner.submit(OWNER, REPO, "desk", write)).unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert!(
            !home
                .path()
                .join("state/operations")
                .join(format!("{id}.json"))
                .exists()
        );
    }
    assert_eq!(fixture.count("PUT", MERGE), 0);
    assert_eq!(fixture.count("POST", "/repos/o/r/issues/7/comments"), 0);
}

#[test]
fn a_merge_needs_its_head_and_a_method_github_has() {
    let fixture = Fixture::start(route);
    let home = home();
    let owner = service(&fixture, home.path(), "t1");
    for (field, value) in [
        ("commit_id", Value::Null),
        ("base", Value::Null),
        ("merge_method", Value::Null),
        ("merge_method", json!("octopus")),
        ("body", json!("words")),
    ] {
        let mut request = serde_json::to_value(merge()).unwrap();
        request[field] = value;
        let request = serde_json::from_value(request).unwrap();
        let error = run(owner.submit(OWNER, REPO, "desk", request)).unwrap_err();
        assert_eq!(error.code, ErrorCode::Invalid, "{field}");
    }
    assert_eq!(fixture.count("PUT", MERGE), 0);
}

/// A merge is for now. One that its server had no time to send is not sent
/// by the next one, nor for someone who looks at it later.
#[test]
fn a_merge_that_waited_is_never_sent() {
    for minutes in [None, Some(5)] {
        let fixture = Fixture::start(route);
        let home = home();
        let owner = service(&fixture, home.path(), "t1");
        fixture.world.lock().unwrap().extra["pull"] = json!({"draft": true});
        run(owner.submit(OWNER, REPO, "desk", merge())).unwrap();
        fixture.world.lock().unwrap().extra["pull"] = Value::Null;
        // as a server that stopped before the merge was sent leaves it
        let path = home.path().join("state/operations");
        let path = path.join(format!("{}.json", merge().id));
        let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        record["phase"] = json!("queued");
        record["error"] = Value::Null;
        record["finished"] = json!("");
        if let Some(minutes) = minutes {
            let created = chrono::Utc::now() - chrono::TimeDelta::minutes(minutes);
            record["created"] = json!(created.to_rfc3339());
        }
        ev_store::fs::replace(&path, record.to_string().as_bytes()).unwrap();
        let owner = if minutes.is_none() {
            let restarted = service(&fixture, home.path(), "t1");
            assert_eq!(run(restarted.recover()), 1);
            restarted
        } else {
            owner
        };
        let status = run(owner.submit(OWNER, REPO, "desk", merge())).unwrap();
        assert_eq!(status["phase"], "rejected", "{minutes:?}: {status}");
        assert_eq!(fixture.count("PUT", MERGE), 0, "{minutes:?}");
    }
}

#[test]
fn checking_a_fresh_queued_merge_does_not_send_it() {
    let fixture = Fixture::start(route);
    let home = home();
    let owner = service(&fixture, home.path(), "t1");
    // Model a request which durably queued before the dispatcher failed.
    fixture.world.lock().unwrap().extra["pull"] = json!({"draft": true});
    run(owner.submit(OWNER, REPO, "desk", merge())).unwrap();
    fixture.world.lock().unwrap().extra["pull"] = Value::Null;
    let path = home
        .path()
        .join("state/operations")
        .join(format!("{}.json", merge().id));
    let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    record["phase"] = json!("queued");
    record["error"] = Value::Null;
    record["finished"] = json!("");
    ev_store::fs::replace(&path, record.to_string().as_bytes()).unwrap();
    let status = run(owner.observe_operation(OWNER, REPO, &merge().id)).unwrap();
    assert_eq!(
        fixture.count("PUT", MERGE),
        0,
        "status read sent a merge: {status}"
    );
    assert_eq!(status["phase"], "queued");
    assert_eq!(
        serde_json::from_slice::<Value>(&std::fs::read(&path).unwrap()).unwrap()["phase"],
        "queued"
    );
}

#[test]
fn an_observed_merge_receipt_does_not_send_or_settle_the_ledger() {
    let fixture = Fixture::start(route);
    let home = home();
    let owner = service(&fixture, home.path(), "t1");
    {
        let mut world = fixture.world.lock().unwrap();
        world.after_apply = Some("drop");
        world.extra["by"] = json!("someone");
    }
    let status = run(owner.submit(OWNER, REPO, "desk", merge())).unwrap();
    assert_eq!(status["phase"], "unknown");
    assert_eq!(fixture.count("PUT", MERGE), 1);
    fixture.world.lock().unwrap().extra["pull"]["merged_by"] = json!({"login":"owner"});
    let path = home
        .path()
        .join("state/operations")
        .join(format!("{}.json", merge().id));
    for phase in ["unknown", "claimed"] {
        let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        record["phase"] = json!(phase);
        ev_store::fs::replace(&path, record.to_string().as_bytes()).unwrap();
        let before = std::fs::read(&path).unwrap();
        let observed = run(owner.observe_operation(OWNER, REPO, &merge().id)).unwrap();
        assert_eq!(observed["phase"], phase);
        assert_eq!(observed["observed_receipt"]["merged"], true);
        assert_eq!(observed["observed_receipt"]["base"], "main");
        assert_eq!(
            observed["observed_receipt"]["requested_merge_method"],
            "squash"
        );
        assert!(observed["observed_receipt"].get("merge_method").is_none());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
    fixture.world.lock().unwrap().extra["pull"]["base"] =
        json!({"ref":"other","repo":{"full_name":"o/r"}});
    let observed = run(owner.observe_operation(OWNER, REPO, &merge().id)).unwrap();
    assert!(observed.get("observed_receipt").is_none());
    assert_eq!(fixture.count("PUT", MERGE), 1);
}

/// What the account may do, and how the repository merges, ride on the
/// detail that a client already reads.
#[test]
fn the_detail_says_who_may_approve_and_merge_and_how() {
    fn detail(world: &mut World, request: &Request, url: &str) -> Reply {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/repos/o/r") => Reply::Json(
                200,
                json!({"permissions": {"push": world.extra["push"] != false, "pull": true},
                    "default_branch": "main", "allow_squash_merge": true,
                    "allow_merge_commit": false, "allow_rebase_merge": true}),
            ),
            ("GET", PULL) => Reply::Json(
                200,
                json!({"number": 3, "state": world.extra["state"].as_str().unwrap_or("open"),
                    "draft": world.extra["draft"] == true, "mergeable_state": "clean",
                    "user": {"login": world.extra["author"].as_str().unwrap_or("maya")},
                    "head": {"sha": HEAD}, "base": {"sha": "2".repeat(40)}}),
            ),
            ("GET", _) if request.path.starts_with(PULL) || request.path.ends_with("/comments") => {
                Reply::Paged(json!([]), None)
            }
            _ => github(world, request, url),
        }
    }
    for (extra, approve, merge) in [
        (json!({}), true, true),
        (json!({"author": "owner"}), false, true),
        (json!({"draft": true}), true, false),
        (json!({"push": false}), true, false),
        (json!({"state": "closed"}), false, false),
    ] {
        let fixture = Fixture::start(detail);
        let home = home();
        let owner = service(&fixture, home.path(), "t1");
        fixture.world.lock().unwrap().extra = extra.clone();
        let read = run(owner.pull(OWNER, REPO, 3)).unwrap();
        assert_eq!(read["item"]["actions"]["approve"], approve, "{extra}");
        assert_eq!(read["item"]["actions"]["merge"], merge, "{extra}");
        assert_eq!(read["item"]["mergeable_state"], "clean");
        assert_eq!(read["merge_methods"], json!(["squash", "rebase"]));
    }
}
