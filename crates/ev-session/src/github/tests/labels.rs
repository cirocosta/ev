use super::*;

const ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const REPAIR: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const PUT_LABEL: &str = "/repos/o/r/issues/9/labels";

fn route(world: &mut World, request: &Request, _: &str) -> Reply {
    let body = match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/user") => json!({"login":"octo"}),
        ("GET", "/repos/o/r") => {
            json!({"permissions": if world.read_status == Some(403) { json!({"pull":true}) } else { json!({"triage":true}) }})
        }
        ("GET", "/repos/o/r/labels") => {
            assert_eq!(request.query["per_page"], "100");
            let more = (request.query["page"] == "1").then_some(2);
            return Reply::Paged(
                json!([{"name":"A/B ?","color":"001abc","description":null}]),
                more,
            );
        }
        ("POST", "/repos/o/r/pulls") => {
            assert!(request.body.get("labels").is_none());
            world.extra = json!({"number":9,"body":request.body["body"],"user":{"login":"octo"}});
            if world.after_apply == Some("create") {
                return Reply::Drop;
            }
            return Reply::Json(201, world.extra.clone());
        }
        ("GET", "/repos/o/r/pulls") => match world.listed {
            Some(0) => json!([]),
            Some(1) => {
                let mut wrong = world.extra.clone();
                wrong["user"]["login"] = json!("other");
                json!([wrong])
            }
            _ => json!([world.extra]),
        },
        ("GET", "/repos/o/r/pulls/9") => json!({"number":9}),
        ("GET", "/repos/o/r/issues/9") if world.listed == Some(9) => {
            json!({"number":9,"pull_request":{}})
        }
        ("GET", "/repos/o/r/issues/9") => json!({"number":9}),
        ("POST", PUT_LABEL) if world.after_apply == Some("refuse") => {
            return Reply::Json(403, json!({"message":"no"}));
        }
        ("POST", PUT_LABEL) if world.after_apply == Some("drop label") => return Reply::Drop,
        ("POST", PUT_LABEL) if world.after_apply == Some("empty add") => json!([]),
        ("POST", PUT_LABEL) if world.after_apply == Some("unrelated add") => {
            json!([{"name":"Other"}])
        }
        ("POST", PUT_LABEL) => {
            if world.extra.is_array() {
                // An unrelated actor removes Gone and adds Concurrent.
                assert_eq!(request.body, json!({"labels":["New"]}));
                world.extra = json!(["A/B ?", "Keep", "Concurrent", "New"]);
            }
            json!([{"name":"NEW"}])
        }
        ("DELETE", "/repos/o/r/issues/9/labels/A%2FB%20%3F") => {
            assert_eq!(world.extra, json!(["A/B ?", "Keep", "Concurrent", "New"]));
            world.extra = json!(["Keep", "Concurrent", "New"]);
            if world.after_apply == Some("retain remove") {
                return Reply::Json(200, json!([{"name":"a/b ?"}]));
            }
            if world.after_apply == Some("drop remove") {
                return Reply::Drop;
            }
            json!([{"name":"Keep"},{"name":"Concurrent"},{"name":"New"}])
        }
        _ => return Reply::Json(404, json!({"message":"not found"})),
    };
    Reply::Json(200, body)
}

fn create() -> OperationRequest {
    serde_json::from_value(json!({"id":ID,"kind":"pull.create","title":"change","head":"feature","base":"main","labels":["New"]})).unwrap()
}

#[test]
fn catalog_reads_one_page_and_honors_access() {
    let fixture = Fixture::start(route);
    let home = home();
    let github = service(&fixture, home.path(), "token");
    fixture.world.lock().unwrap().read_status = Some(403);
    run(async {
        assert!(github.labels("o", "r", 0).await.is_err());
        assert!(github.labels("o", "other", 1).await.is_err());
        assert_eq!(
            github.labels("o", "r", 1).await.unwrap(),
            json!({"labels":[{"name":"A/B ?","color":"001abc","description":null}],"next_page":2})
        );
        assert_eq!(fixture.count("GET", "/repos/o/r/labels"), 1);
        assert_eq!(
            github.labels("o", "r", 2).await.unwrap()["next_page"],
            Value::Null
        );
        assert_eq!(fixture.count("GET", "/repos/o/r/labels"), 2);
    });
}

#[test]
fn verified_create_survives_label_refusal_or_lost_reply_and_can_be_repaired() {
    for (mode, expected) in [
        ("refuse", "rejected"),
        ("drop label", "unknown"),
        ("empty add", "unknown"),
        ("unrelated add", "unknown"),
    ] {
        let fixture = Fixture::start(route);
        let home = home();
        fixture.world.lock().unwrap().after_apply = Some(mode);
        run(async {
            let status = service(&fixture, home.path(), "token")
                .submit(OWNER, REPO, "client", create())
                .await
                .unwrap();
            assert_eq!(status["phase"], "applied");
            assert_eq!(status["error"], Value::Null);
            assert_eq!(status["receipt"]["number"], 9);
            assert_eq!(status["receipt"]["label_steps"][0]["phase"], expected);
            let restarted = service(&fixture, home.path(), "token");
            assert_eq!(
                restarted
                    .submit(OWNER, REPO, "client", create())
                    .await
                    .unwrap(),
                status
            );
            let mut changed = create();
            changed.labels = Some(vec!["Other".into()]);
            assert_eq!(
                restarted
                    .submit(OWNER, REPO, "client", changed)
                    .await
                    .unwrap_err()
                    .code,
                ErrorCode::Conflict
            );
            fixture.world.lock().unwrap().after_apply = None;
            let repair = serde_json::from_value(
                json!({"id":REPAIR,"kind":"pull.labels.add","number":9,"add":["New"]}),
            )
            .unwrap();
            assert_eq!(
                restarted
                    .submit(OWNER, REPO, "client", repair)
                    .await
                    .unwrap()["phase"],
                "applied"
            );
            let writes: Vec<_> = fixture
                .world
                .lock()
                .unwrap()
                .seen
                .iter()
                .filter(|(method, _, _)| method == "POST")
                .map(|(_, path, _)| path.clone())
                .collect();
            assert_eq!(writes, ["/repos/o/r/pulls", PUT_LABEL, PUT_LABEL]);
        });
    }
}

#[test]
fn lost_create_waits_for_marker_and_author() {
    let fixture = Fixture::start(route);
    let home = home();
    fixture.world.lock().unwrap().after_apply = Some("create");
    fixture.world.lock().unwrap().listed = Some(0);
    run(async {
        let github = service(&fixture, home.path(), "token");
        assert_eq!(
            github
                .submit(OWNER, REPO, "client", create())
                .await
                .unwrap()["phase"],
            "unknown"
        );
        fixture.world.lock().unwrap().listed = Some(1);
        assert_eq!(github.operation(ID).await.unwrap()["phase"], "unknown");
        assert_eq!(fixture.count("POST", PUT_LABEL), 0);
        fixture.world.lock().unwrap().listed = None;
        let status = github.operation(ID).await.unwrap();
        assert_eq!(status["reconciled"], true);
        assert_eq!(status["receipt"]["number"], 9);
        assert_eq!(status["receipt"]["label_steps"][0]["phase"], "applied");
        assert_eq!(fixture.count("POST", "/repos/o/r/pulls"), 1);
        assert_eq!(fixture.count("POST", PUT_LABEL), 1);
    });
}

fn triage() -> OperationRequest {
    serde_json::from_value(json!({"id":ID,"kind":"issue.labels.update","number":9,"add":["New"],"remove":["A/B ?","Later"]})).unwrap()
}

#[test]
fn triage_preserves_concurrent_labels_and_stops_on_partial_result() {
    for (mode, expected) in [
        (None, "rejected"),
        (Some("drop remove"), "unknown"),
        (Some("retain remove"), "unknown"),
    ] {
        let fixture = Fixture::start(route);
        let home = home();
        {
            let mut world = fixture.world.lock().unwrap();
            world.extra = json!(["A/B ?", "Keep", "Gone"]);
            world.after_apply = mode;
        }
        run(async {
            let github = service(&fixture, home.path(), "token");
            let result = github
                .submit(OWNER, REPO, "client", triage())
                .await
                .unwrap();
            assert_eq!(result["phase"], expected);
            let steps = result["receipt"]["label_steps"].as_array().unwrap();
            assert_eq!(steps[0]["phase"], "applied");
            assert_eq!(
                steps[1]["phase"],
                if mode.is_some() { "unknown" } else { "applied" }
            );
            assert_eq!(
                steps[2]["phase"],
                if mode.is_some() {
                    "skipped"
                } else {
                    "rejected"
                }
            );
            assert_eq!(github.operation(ID).await.unwrap(), result);
            assert_eq!(
                fixture.count("DELETE", "/repos/o/r/issues/9/labels/A%2FB%20%3F"),
                1
            );
            let world = fixture.world.lock().unwrap();
            assert_eq!(world.extra, json!(["Keep", "Concurrent", "New"]));
            assert!(
                !world
                    .seen
                    .iter()
                    .any(|(method, _, _)| method == "PUT" || method == "PATCH")
            );
        });
    }
}

#[test]
fn label_preflight_declines_wrong_kind_or_read_role() {
    for read_only in [false, true] {
        let fixture = Fixture::start(route);
        let home = home();
        fixture.world.lock().unwrap().listed = Some(9);
        fixture.world.lock().unwrap().read_status = read_only.then_some(403);
        let github = service(&fixture, home.path(), "token");
        run(async {
            let req = if read_only { create() } else { triage() };
            let status = github.submit(OWNER, REPO, "client", req).await.unwrap();
            assert_eq!(status["phase"], "rejected");
            assert!(status["receipt"].is_null());
            assert_eq!(fixture.count("POST", "/repos/o/r/pulls"), 0);
            assert_eq!(fixture.count("POST", PUT_LABEL), 0);
        });
    }
}

fn checkpoint(path: &std::path::Path, edit: impl FnOnce(&mut Value)) {
    let path = path.join(format!("state/operations/{ID}.json"));
    let mut record = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    edit(&mut record);
    std::fs::write(path, serde_json::to_vec(&record).unwrap()).unwrap();
}

#[test]
fn restart_distinguishes_queued_claimed_and_stale_pr_labels() {
    for (before, stale, after, writes) in [
        ("queued", false, "applied", 2),
        ("claimed", false, "unknown", 1),
        ("queued", true, "rejected", 1),
    ] {
        let fixture = Fixture::start(route);
        let home = home();
        fixture.world.lock().unwrap().after_apply = Some("refuse");
        run(async {
            let github = service(&fixture, home.path(), "token");
            github
                .submit(OWNER, REPO, "client", create())
                .await
                .unwrap();
            drop(github);
            checkpoint(home.path(), |record| {
                record["finished"] = json!("");
                record["label_steps"][0]["phase"] = json!(before);
                record["label_steps"][0]["error"] = Value::Null;
                if stale {
                    record["created"] = json!("2000-01-01T00:00:00Z");
                }
            });
            fixture.world.lock().unwrap().after_apply = None;
            let restarted = service(&fixture, home.path(), "token");
            assert_eq!(restarted.recover().await, 1);
            let status = restarted.operation(ID).await.unwrap();
            assert_eq!(status["phase"], "applied");
            assert_eq!(status["receipt"]["number"], 9);
            assert_eq!(status["receipt"]["label_steps"][0]["phase"], after);
            assert_eq!(fixture.count("POST", "/repos/o/r/pulls"), 1);
            assert_eq!(fixture.count("POST", PUT_LABEL), writes);
        });
    }
}

#[test]
fn rotated_credential_withholds_partial_triage_without_sending_more() {
    let fixture = Fixture::start(route);
    let home = home();
    fixture.world.lock().unwrap().extra = json!(["A/B ?", "Keep", "Gone"]);
    run(async {
        let github = service(&fixture, home.path(), "token");
        github
            .submit(OWNER, REPO, "client", triage())
            .await
            .unwrap();
        drop(github);
        checkpoint(home.path(), |record| {
            record["phase"] = json!("queued");
            record["finished"] = json!("");
            record["error"] = Value::Null;
            record["label_steps"][2]["phase"] = json!("queued");
            record["label_steps"][2]["error"] = Value::Null;
        });
        let rotated = service(&fixture, home.path(), "rotated");
        let error = rotated.operation(ID).await.unwrap_err();
        assert!(error.message.contains("status is withheld"));
        assert!(!error.message.contains("nothing was sent"));
        assert_eq!(rotated.recover().await, 1);
        assert_eq!(
            fixture.count("DELETE", "/repos/o/r/issues/9/labels/Later"),
            1
        );
        let restored = service(&fixture, home.path(), "token");
        let status = restored.operation(ID).await.unwrap();
        assert_eq!(status["phase"], "rejected");
        assert_eq!(status["receipt"]["label_steps"][0]["phase"], "applied");
        assert_eq!(status["receipt"]["label_steps"][2]["phase"], "rejected");
    });
}

#[test]
fn unlabeled_create_keeps_legacy_wire_and_journal() {
    for labels in [None, Some(vec![])] {
        let fixture = Fixture::start(route);
        let home = home();
        fixture.world.lock().unwrap().read_status = Some(403);
        run(async {
            let github = service(&fixture, home.path(), "token");
            let mut request = create();
            request.labels = labels;
            let status = github
                .submit(OWNER, REPO, "client", request.clone())
                .await
                .unwrap();
            assert_eq!(status["phase"], "applied");
            assert!(status["receipt"].get("label_steps").is_none());
            assert_eq!(fixture.count("GET", "/repos/o/r"), 0);
            assert_eq!(fixture.count("POST", PUT_LABEL), 0);
            checkpoint(home.path(), |record| {
                assert!(record.get("label_steps").is_none());
                if request.labels.is_none() {
                    assert!(record["request"].get("labels").is_none());
                    let legacy = br#"["o/r",{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","kind":"pull.create","title":"change","head":"feature","base":"main"}]"#;
                    use sha2::{Digest, Sha256};
                    assert_eq!(record["fingerprint"], hex(&Sha256::digest(legacy)));
                }
            });
            let restarted = service(&fixture, home.path(), "token");
            assert_eq!(
                restarted
                    .submit(OWNER, REPO, "client", request)
                    .await
                    .unwrap(),
                status
            );
            assert_eq!(fixture.count("POST", "/repos/o/r/pulls"), 1);
        });
    }
}

#[test]
fn stale_verified_create_is_not_labeled_before_recovery() {
    for replay in [false, true] {
        let fixture = Fixture::start(route);
        let home = home();
        fixture.world.lock().unwrap().after_apply = Some("refuse");
        run(async {
            service(&fixture, home.path(), "token")
                .submit(OWNER, REPO, "client", create())
                .await
                .unwrap();
            checkpoint(home.path(), |record| {
                record["created"] = json!("2000-01-01T00:00:00Z");
                record["finished"] = json!("");
                record["label_steps"][0]["phase"] = json!("queued");
                record["label_steps"][0]["error"] = Value::Null;
            });
            fixture.world.lock().unwrap().after_apply = None;
            let restarted = service(&fixture, home.path(), "token");
            // Win the operation lock before the startup sweep reaches this record.
            let status = if replay {
                restarted
                    .submit(OWNER, REPO, "client", create())
                    .await
                    .unwrap()
            } else {
                restarted.operation(ID).await.unwrap()
            };
            assert_eq!(status["phase"], "applied");
            assert_eq!(status["receipt"]["number"], 9);
            assert_eq!(status["receipt"]["label_steps"][0]["phase"], "rejected");
            assert_eq!(restarted.recover().await, 0);
            assert_eq!(fixture.count("POST", PUT_LABEL), 1);
            assert_eq!(fixture.count("POST", "/repos/o/r/pulls"), 1);
        });
    }
}

#[test]
fn late_marker_recovers_stale_pr_without_dispatching_labels() {
    let fixture = Fixture::start(route);
    let home = home();
    fixture.world.lock().unwrap().after_apply = Some("create");
    fixture.world.lock().unwrap().listed = Some(0);
    run(async {
        let result = service(&fixture, home.path(), "token")
            .submit(OWNER, REPO, "client", create())
            .await
            .unwrap();
        assert_eq!(result["phase"], "unknown");
        checkpoint(home.path(), |record| {
            record["created"] = json!("2000-01-01T00:00:00Z")
        });
        let restarted = service(&fixture, home.path(), "token");
        assert_eq!(restarted.recover().await, 1);
        assert_eq!(restarted.operation(ID).await.unwrap()["phase"], "unknown");
        fixture.world.lock().unwrap().listed = None;
        let result = restarted.operation(ID).await.unwrap();
        assert_eq!(result["phase"], "applied");
        assert_eq!(result["reconciled"], true);
        assert_eq!(result["receipt"]["number"], 9);
        assert_eq!(result["receipt"]["label_steps"][0]["phase"], "rejected");
        assert_eq!(fixture.count("POST", PUT_LABEL), 0);
        assert_eq!(fixture.count("POST", "/repos/o/r/pulls"), 1);
    });
}
