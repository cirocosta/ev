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
