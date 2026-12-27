use super::*;

const PULL: &str = "/repos/o/r/pulls/3";
const REVIEWS: &str = "/repos/o/r/pulls/3/reviews";

fn route(world: &mut World, request: &Request, url: &str) -> Reply {
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/user") => Reply::Json(200, json!({"login":"owner", "id":42})),
        ("GET", PULL) => Reply::Json(
            200,
            json!({
                "number": world.extra["number"].as_u64().unwrap_or(3),
                "base": {"repo": {"full_name": world.extra["repository"].as_str().unwrap_or("o/r")}},
                "state": "open",
                "head": {"sha": world.extra["head"].as_str().unwrap_or(HEAD)},
            }),
        ),
        ("POST", REVIEWS) => {
            let mut review = request.body.clone();
            world.extra["sent"] = review.clone();
            if world.extra["own"] == true {
                // what GitHub answers a review of one's own pull request.
                return Reply::Json(
                    422,
                    json!({"message": "Unprocessable Entity",
                        "errors": ["Review Can not approve your own pull request"]}),
                );
            }
            review["id"] = json!(17);
            review["state"] = json!(match request.body["event"].as_str() {
                Some("COMMENT") => "COMMENTED",
                Some("REQUEST_CHANGES") => "CHANGES_REQUESTED",
                _ => "APPROVED",
            });
            review["user"] = json!({"id":42});
            review["pull_request_url"] = json!(format!("{url}{PULL}"));
            if world.extra["push"] == true {
                world.extra["head"] = json!("2".repeat(40));
            }
            match world.extra["mismatch"].as_str() {
                Some("author") => review["user"]["id"] = json!(43),
                Some("commit") => review["commit_id"] = json!("2".repeat(40)),
                Some("state") => review["state"] = json!("PENDING"),
                Some("marker") => review["body"] = json!("ordinary review"),
                _ => (),
            }
            world.comments.push(review.clone());
            match world.after_apply {
                Some("drop") => Reply::Drop,
                Some("408") => Reply::Json(408, json!({"message":"timeout"})),
                Some("wrong") => {
                    review["pull_request_url"] = json!(format!("{url}/repos/o/r/pulls/4"));
                    Reply::Json(200, review)
                }
                _ => Reply::Json(200, review),
            }
        }
        ("GET", REVIEWS) => {
            let page = request.query["page"].parse::<u32>().unwrap();
            match world.extra["list"].as_str() {
                Some("repeat") => Reply::Paged(json!(world.comments), (page == 1).then_some(2)),
                Some("later_tail") if page == 1 => Reply::Headers(
                    200,
                    format!("Link: <{url}{REVIEWS}?page=3>; rel=\"last\"\r\n"),
                    json!(world.comments),
                ),
                Some("missing_middle") if page == 1 => Reply::Headers(
                    200,
                    format!(
                        "Link: <{url}{REVIEWS}?page=2>; rel=\"next\", <{url}{REVIEWS}?page=3>; rel=\"last\"\r\n"
                    ),
                    json!(world.comments),
                ),
                Some("truncated") => Reply::Paged(json!(world.comments), Some(page + 1)),
                Some("stuck") => Reply::Paged(json!(world.comments), Some(page)),
                Some("distinct") if page == 2 => {
                    let mut other = world.comments[0].clone();
                    other["id"] = json!(18);
                    Reply::Paged(json!([other]), None)
                }
                Some("distinct") => Reply::Paged(json!(world.comments), Some(2)),
                // a stale-approval rule dismissed the review before recovery.
                Some("dismissed") => {
                    let mut rows = world.comments.clone();
                    for row in &mut rows {
                        row["state"] = json!("DISMISSED");
                    }
                    Reply::Paged(json!(rows), None)
                }
                _ => Reply::Paged(json!([]), None),
            }
        }
        _ => github(world, request, url),
    }
}

#[test]
fn push_at_delivery_never_retargets_review() {
    for mismatch in [
        None,
        Some("author"),
        Some("commit"),
        Some("state"),
        Some("marker"),
    ] {
        let fixture = Fixture::start(route);
        let home = home();
        let owner = service(&fixture, home.path(), "t1");
        fixture.world.lock().unwrap().extra =
            json!({"push":true, "mismatch":mismatch, "list":"repeat"});
        let status = run(owner.submit(OWNER, REPO, "ios", draft())).unwrap();
        let world = fixture.world.lock().unwrap();
        assert_ne!(world.extra["head"], HEAD);
        assert_eq!(world.extra["sent"]["commit_id"], HEAD);
        if mismatch.is_none() {
            assert_eq!(status["phase"], "applied");
            assert_eq!(status["receipt"]["commit_id"], HEAD);
        } else {
            assert_eq!(status["phase"], "unknown", "{mismatch:?}");
        }
    }
}

fn draft() -> OperationRequest {
    serde_json::from_value(
        json!({"id":"a3".repeat(16), "kind":"review.create", "number":3,
        "commit_id":HEAD, "event":"APPROVE", "review_login":"owner"}),
    )
    .unwrap()
}

#[test]
fn each_disposition_applies_once_for_the_pinned_commit() {
    for (event, state) in [
        ("COMMENT", "COMMENTED"),
        ("APPROVE", "APPROVED"),
        ("REQUEST_CHANGES", "CHANGES_REQUESTED"),
    ] {
        let fixture = Fixture::start(route);
        let home = home();
        let owner = service(&fixture, home.path(), "t1");
        let mut request = draft();
        request.event = Some(event.into());
        request.body = Some("summary".into());
        let id = request.id.clone();
        let status = run(owner.submit(OWNER, REPO, "ios", request.clone())).unwrap();
        assert_eq!(status["phase"], "applied", "{event}: {status}");
        {
            let world = fixture.world.lock().unwrap();
            assert_eq!(world.extra["sent"]["event"], event);
            assert_eq!(world.extra["sent"]["commit_id"], HEAD);
            assert_eq!(
                world.extra["sent"]["body"],
                format!("{}\n\nsummary", marker(&id))
            );
        }
        for receipt in [
            &status["receipt"],
            &run(owner.operation(&id)).unwrap()["receipt"],
            &run(owner.submit(OWNER, REPO, "ios", request.clone())).unwrap()["receipt"],
        ] {
            assert_eq!(receipt["id"], 17, "{event}");
            assert_eq!(receipt["state"], state, "{event}");
            assert_eq!(receipt["commit_id"], HEAD, "{event}");
            assert_eq!(receipt["body"], "summary", "{event}");
        }
        assert_eq!(fixture.count("POST", REVIEWS), 1, "{event}");
    }
}

#[test]
fn old_queued_review_never_dispatches() {
    for entry in ["GET", "POST", "recover"] {
        let fixture = Fixture::start(route);
        let home = home();
        let first = service(&fixture, home.path(), "t1");
        let request = draft();
        let id = request.id.clone();
        assert_eq!(
            run(first.submit(OWNER, REPO, "ios", request.clone())).unwrap()["phase"],
            "applied"
        );
        drop(first);
        let path = home
            .path()
            .join("state/operations")
            .join(format!("{id}.json"));
        let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        record["phase"] = json!("queued");
        record["receipt"] = Value::Null;
        record["claimed"] = json!("");
        record["finished"] = json!("");
        record["created"] = json!((chrono::Utc::now() - chrono::TimeDelta::hours(2)).to_rfc3339());
        ev_store::fs::replace(&path, record.to_string().as_bytes()).unwrap();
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
            fixture.count("POST", REVIEWS),
            1,
            "{entry}: only the seed POST"
        );
    }
}

#[test]
fn stale_head_and_changed_account_never_post() {
    for wrong_account in [false, true] {
        let fixture = Fixture::start(route);
        let home = home();
        let owner = service(&fixture, home.path(), "t1");
        let mut request = draft();
        if wrong_account {
            request.review_login = Some("previous".into());
        } else {
            fixture.world.lock().unwrap().extra["head"] = json!("2".repeat(40));
        }
        assert_eq!(
            run(owner.submit(OWNER, REPO, "ios", request)).unwrap()["phase"],
            "rejected"
        );
        assert_eq!(fixture.count("POST", REVIEWS), 0);
    }
}

#[test]
fn wrong_pull_identity_never_posts_even_with_matching_head() {
    for extra in [json!({"number": 4}), json!({"repository": "o/other"})] {
        let fixture = Fixture::start(route);
        let home = home();
        let owner = service(&fixture, home.path(), "t1");
        fixture.world.lock().unwrap().extra = extra;
        assert_eq!(
            run(owner.submit(OWNER, REPO, "ios", draft())).unwrap()["phase"],
            "rejected"
        );
        assert_eq!(fixture.count("POST", REVIEWS), 0);
    }
}

#[test]
fn incomplete_or_ambiguous_reviews_remain_unknown_across_restart() {
    for response in ["drop", "408", "wrong"] {
        let fixture = Fixture::start(route);
        let home = home();
        let owner = service(&fixture, home.path(), "t1");
        fixture.world.lock().unwrap().after_apply = Some(response);
        let request = draft();
        let id = &request.id;
        assert_eq!(
            run(owner.submit(OWNER, REPO, "ios", request.clone())).unwrap()["phase"],
            "unknown"
        );
        drop(owner);
        let restarted = service(&fixture, home.path(), "t1");
        for mode in [
            "dismissed",
            "distinct",
            "truncated",
            "stuck",
            "later_tail",
            "missing_middle",
            "repeat",
        ] {
            fixture.world.lock().unwrap().extra["list"] = json!(mode);
            let status = run(restarted.operation(id)).unwrap();
            assert_eq!(
                status["phase"],
                if mode == "repeat" {
                    "applied"
                } else {
                    "unknown"
                }
            );
            if mode == "repeat" {
                assert_eq!(status["receipt"]["id"], 17);
                assert_eq!(status["receipt"]["number"], 3);
                assert_eq!(status["receipt"]["repository"], "o/r");
                assert_eq!(status["receipt"]["user_id"], 42);
                assert_eq!(status["receipt"]["body"], "");
            }
        }
        assert_eq!(
            run(restarted.submit(OWNER, REPO, "ios", request)).unwrap()["phase"],
            "applied"
        );
        assert_eq!(fixture.count("POST", REVIEWS), 1);
        assert_eq!(
            fixture.world.lock().unwrap().extra["sent"]["commit_id"],
            HEAD
        );
    }
}

#[test]
fn own_pull_refusal_names_githubs_reason() {
    let fixture = Fixture::start(route);
    let home = home();
    let owner = service(&fixture, home.path(), "t1");
    fixture.world.lock().unwrap().extra = json!({"own": true});
    let status = run(owner.submit(OWNER, REPO, "ios", draft())).unwrap();
    assert_eq!(status["phase"], "rejected", "{status}");
    let message = text(&status["error"], "message");
    assert!(message.contains("Unprocessable Entity"), "{message}");
    assert!(
        message.contains("Review Can not approve your own pull request"),
        "{message}"
    );
    assert_eq!(fixture.count("POST", REVIEWS), 1);
}
