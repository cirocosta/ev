use super::*;
use crate::github::tests::{Fixture, github, home, service};

fn call(id: &str, name: &str, arguments: Value) -> Message {
    Message {
        role: "assistant".into(),
        tool_calls: vec![ToolCall {
            id: id.into(),
            name: name.into(),
            arguments,
        }],
        ..Message::default()
    }
}

#[test]
fn github_mcp_watch_jumps_to_recent_discussion_and_rechecks_pins() {
    use crate::github::tests::{Reply, Request, World};
    use ev_mcp::Builtin as _;
    fn upstream(world: &mut World, request: &Request, url: &str) -> Reply {
        if request.path == "/repos/o/r/pulls/3/comments" {
            return Reply::Json(200, json!((1..=6).map(|id| json!({"id":id,"body":"review activity","in_reply_to_id":(id > 1).then_some(1)})).collect::<Vec<_>>()));
        }
        if request.path == "/repos/o/r/issues/3/comments" {
            return if request.query.get("page").is_some_and(|page| page == "51") {
                Reply::Json(
                    200,
                    json!(
                        (1001..=1011)
                            .map(|id| json!({"id":id,"body":"new after the old cap"}))
                            .collect::<Vec<_>>()
                    ),
                )
            } else {
                Reply::Headers(
                    200,
                    format!(
                        "Link: <{url}/repos/o/r/issues/3/comments?page=2>; rel=\"next\", <{url}/repos/o/r/issues/3/comments?page=51>; rel=\"last\"\r\n"
                    ),
                    json!([]),
                )
            };
        }
        let mut reply = github(world, request, url);
        if request.path == "/repos/o/r/pulls/3" && world.listed.is_some() {
            world.next_id += 1;
            if world.next_id.is_multiple_of(2)
                && let Reply::Json(_, body) = &mut reply
            {
                let side = if world.listed == Some(1) {
                    "head"
                } else {
                    "base"
                };
                body[side]["sha"] = json!("3".repeat(40));
            }
        }
        reply
    }
    let fixture = Fixture::start(upstream);
    let home = home();
    let tools = crate::github::mcp::GithubMcp::new(
        Arc::new(service(&fixture, home.path(), "test-token")),
        new_id(),
    );
    let watch = || {
        tools.call(
            "watch_pull_request",
            &json!({"repository":"o/r","number":3}),
            &AtomicBool::new(false),
        )
    };
    for calls in [2, 4] {
        let data = watch().unwrap().data.unwrap();
        assert_eq!(data["comments"][0]["id"], 1001);
        assert_eq!(data["comments"].as_array().unwrap().len(), 11);
        assert_eq!(data["discussion_next"], json!({}));
        assert_eq!(data["threads"][0]["comments"].as_array().unwrap().len(), 6);
        assert_eq!(data["discussion_upstream"]["comments"]["page"], 51);
        assert_eq!(data["complete"], false);
        assert_eq!(fixture.count("GET", "/repos/o/r/issues/3/comments"), calls);
    }
    for side in [1, 2] {
        fixture.world.lock().unwrap().listed = Some(side);
        assert!(
            watch()
                .expect_err("pins moved")
                .to_string()
                .contains("changed during the watch")
        );
    }
}

#[test]
fn github_mcp_reads_long_bodies_and_late_upstream_comments() {
    use ev_mcp::Builtin as _;
    let fixture = Fixture::start(github);
    let home = home();
    let tools = crate::github::mcp::GithubMcp::new(
        Arc::new(service(&fixture, home.path(), "test-token")),
        new_id(),
    );
    let read = |tool, arguments: Value| {
        tools
            .call(tool, &arguments, &AtomicBool::new(false))
            .unwrap()
            .data
            .unwrap()
    };
    let body = read(
        "get_body",
        json!({"repository":"o/r","section":"issue","number":8}),
    );
    let rest = read(
        "get_body",
        json!({"repository":"o/r","section":"issue","number":8,"offset":body["next_offset"],"body_version":body["body_version"]}),
    );
    assert!(text(&rest, "body").ends_with("tail marker"));
    let page = read(
        "get_discussion_page",
        json!({"repository":"o/r","section":"comments","number":3,"page":51}),
    );
    assert_eq!(page["items"][0]["id"], 1001);
    assert_eq!(page["next"], 52);
}

/// `get_body` of `o/r` over `fixture`, with errors as text.
fn read_body(fixture: &Fixture, arguments: &Value) -> std::result::Result<Value, String> {
    use ev_mcp::Builtin as _;
    let home = home();
    let service = Arc::new(service(fixture, home.path(), "test-token"));
    crate::github::mcp::GithubMcp::new(service, new_id())
        .call("get_body", arguments, &AtomicBool::new(false))
        .map(|result| result.data.unwrap())
        .map_err(|error| error.to_string())
}

#[test]
fn github_mcp_an_unreadable_body_is_not_an_empty_one() {
    use crate::github::tests::{Reply, Request, World};
    fn upstream(world: &mut World, request: &Request, url: &str) -> Reply {
        match request.path.as_str() {
            "/repos/o/r/issues/20" => Reply::Text(200, "not JSON".into()),
            "/repos/o/r/issues/21" => Reply::Json(200, json!({"number":21})),
            "/repos/o/r/issues/22" => Reply::Json(200, json!({"number":22,"body":7})),
            "/repos/o/r/issues/23" => Reply::Json(200, json!({"number":23,"body":null})),
            "/repos/o/r/issues/24" => Reply::Json(200, json!({"number":24,"body":"short"})),
            _ => github(world, request, url),
        }
    }
    let fixture = Fixture::start(upstream);
    let issue = |number: u64| {
        read_body(
            &fixture,
            &json!({"repository":"o/r","section":"issue","number":number}),
        )
    };
    for number in [20, 21, 22] {
        let error = issue(number).expect_err("an unreadable body");
        assert!(error.contains("unreadable"), "{number}: {error}");
    }
    assert_eq!(issue(23).unwrap()["body"], "");
    assert_eq!(issue(24).unwrap()["body"], "short");
}

#[test]
fn github_mcp_body_windows_belong_to_one_body() {
    use crate::github::tests::{Reply, Request, World};
    fn upstream(world: &mut World, request: &Request, url: &str) -> Reply {
        if request.path == "/repos/o/r/pulls/3/reviews/19" {
            // an edited review keeps its submitted_at and has no updated_at.
            return Reply::Json(
                200,
                json!({"id":19,"submitted_at":"2026-12-22T00:00:00Z","body":world.extra["body"]}),
            );
        }
        github(world, request, url)
    }
    let fixture = Fixture::start(upstream);
    let write = |body: String| fixture.world.lock().unwrap().extra = json!({"body":body});
    write("a".repeat(9000));
    let mut next = json!({"repository":"o/r","section":"reviews","number":3,"comment_id":19});
    let first = read_body(&fixture, &next).unwrap();
    next["offset"] = first["next_offset"].clone();
    // without the version, nothing would tell the two bodies apart.
    assert!(read_body(&fixture, &next).is_err());
    next["body_version"] = first["body_version"].clone();
    let rest = read_body(&fixture, &next).unwrap();
    assert_eq!(
        format!("{}{}", text(&first, "body"), text(&rest, "body")),
        "a".repeat(9000)
    );
    write("b".repeat(9000));
    let error = read_body(&fixture, &next).expect_err("the body was edited between windows");
    assert!(error.contains("offset 0"), "{error}");
}

/// A session on `fixture` that selects `post_comment` and then makes `calls`.
fn posting(
    fixture: &Fixture,
    home: &std::path::Path,
    permissions: &str,
    calls: Vec<Message>,
) -> (Manager, Arc<Session>) {
    let mut messages = vec![call(
        "select",
        "mcp_select_tool",
        json!({"server":"ev_github","tool":"post_comment"}),
    )];
    messages.extend(calls);
    github_session(fixture, home, permissions, "post a comment", messages)
}

fn github_session(
    fixture: &Fixture,
    home: &std::path::Path,
    permissions: &str,
    prompt: &str,
    messages: Vec<Message>,
) -> (Manager, Arc<Session>) {
    let mut config = private_config(home.join("sessions"));
    config.config_directory = home.to_owned();
    config.github = Some(Arc::new(service(fixture, home, "test-token")));
    config.runtime = Some(Arc::new(Script::new(messages)));
    let manager = Manager::open(config).unwrap();
    let settings = Settings {
        permissions: permissions.into(),
        ..settings_for_test()
    };
    let session = manager
        .create(&new_id(), home.to_str().unwrap(), vec![], settings, None)
        .unwrap();
    session.claim("client").unwrap();
    session.submit("client", input(prompt)).unwrap();
    (manager, session)
}

#[test]
fn github_mcp_codemode_failure_after_a_read_has_no_effect_warning() {
    let fixture = Fixture::start(github);
    let home = home();
    let (manager, session) = github_session(
        &fixture,
        home.path(),
        "full-access",
        "read then fail",
        vec![
            call(
                "select",
                "mcp_select_tool",
                json!({"server":"ev_github","tool":"get_issue"}),
            ),
            call(
                "read",
                "codemode",
                json!({"source":r#"(do (call "mcp__ev_github__get_issue" {"repository":"o/r","number":7}) (get null "x"))"#}),
            ),
        ],
    );
    done(&session);
    let events = session.events();
    let result = events
        .iter()
        .find(|event| event["message"]["tool_call_id"] == "read")
        .expect("codemode result");
    let message = text(&result["message"], "text");
    assert!(message.contains("started=1 completed=1"), "{message}");
    assert!(
        message.contains("no started call could have had an effect"),
        "{message}"
    );
    manager.shutdown().unwrap();
}

/// The same comment, called directly and from a program.
fn posts() -> [Message; 2] {
    let write = json!({"repository":"o/r","number":7,"operation_id":"ad".repeat(16),"body":"fixture reply"});
    let source = format!("(call \"mcp__ev_github__post_comment\" {write})");
    [
        call("direct", "mcp__ev_github__post_comment", write),
        call("nested", "codemode", json!({"source":source})),
    ]
}

#[test]
fn github_mcp_full_access_session_writes_without_asking() {
    let fixture = Fixture::start(github);
    let home = home();
    let (manager, session) = posting(&fixture, home.path(), "full-access", posts().into());
    done(&session);
    let events = session.events();
    assert!(!events.iter().any(|event| text(event, "type") == "approval"));
    for id in ["direct", "nested"] {
        let result = events
            .iter()
            .find(|event| event["message"]["tool_call_id"] == id)
            .unwrap();
        let result = text(&result["message"], "text");
        assert!(result.contains("applied"), "{id}: {result}");
    }
    // both calls name the same operation, so it is sent once.
    assert_eq!(fixture.count("POST", "/repos/o/r/issues/7/comments"), 1);
    manager.shutdown().unwrap();
}

#[test]
#[allow(clippy::too_many_lines)] // one workflow through the real session for each permission
fn github_mcp_merges_only_the_pinned_head_with_legacy_permissions() {
    use crate::github::tests::merge::route;
    const MERGE: &str = "/repos/o/r/pulls/3/merge";
    let id = "ab".repeat(16);
    let head = "1".repeat(40);
    let pr = json!({"repository":"o/r","number":3});
    let write = json!({"repository":"o/r","number":3,"operation_id":id,
        "commit_id":head,"base":"main","merge_method":"rebase"});
    let select = |tool: &str| {
        call(
            tool,
            "mcp_select_tool",
            json!({"server":"ev_github","tool":tool}),
        )
    };
    for (permissions, moved) in [
        ("full-access", false),
        ("ask", true),
        ("ask", false),
        ("read-only", false),
    ] {
        let fixture = Fixture::start(|world, request, url| {
            let moved = format!("/repos/o/r/commits/{}/", "3".repeat(40));
            if request.path == format!("{moved}check-runs") {
                return crate::github::tests::Reply::Paged(json!({"check_runs":[]}), None);
            }
            if request.path == format!("{moved}status") {
                return crate::github::tests::Reply::Paged(json!({"statuses":[]}), None);
            }
            route(world, request, url)
        });
        if moved {
            fixture.world.lock().unwrap().extra["pull"] = json!({"head":{"sha":"3".repeat(40)}});
        }
        let home = home();
        let (manager, session) = github_session(
            &fixture,
            home.path(),
            permissions,
            "merge PR 3 with rebase",
            vec![
                select("get_pull_request"),
                select("get_checks"),
                select("merge_pull_request"),
                select("get_operation"),
                call("pr", "mcp__ev_github__get_pull_request", pr.clone()),
                call("checks", "mcp__ev_github__get_checks", pr.clone()),
                call("merge", "mcp__ev_github__merge_pull_request", write.clone()),
                call(
                    "observe",
                    "mcp__ev_github__get_operation",
                    json!({"repository":"o/r","operation_id":id}),
                ),
            ],
        );
        done(&session);
        let events = session.events();
        assert_eq!(
            events
                .iter()
                .filter(|e| text(e, "type") == "approval")
                .count(),
            0
        );
        let message = |id: &str| {
            &events
                .iter()
                .find(|e| e["message"]["tool_call_id"] == id)
                .unwrap()["message"]
        };
        let result = |id: &str| {
            let row = message(id);
            assert_eq!(row["failed"], false, "{id}: {row}");
            serde_json::from_str::<Value>(text(row, "text")).unwrap()
        };
        {
            let detail = result("pr");
            let observed = if moved { "3".repeat(40) } else { head.clone() };
            assert_eq!(detail["head_sha"], observed);
            assert_eq!(detail["merge_base_sha"], "3".repeat(40));
            assert_eq!(detail["item"]["base"]["ref"], "main");
            assert_eq!(detail["merge_methods"], json!(["squash", "rebase"]));
            assert_eq!(detail["item"]["mergeable"], true);
            assert_eq!(detail["item"]["mergeable_state"], "clean");
            let checks = result("checks");
            assert_eq!(checks["head_sha"], observed);
            assert_eq!(checks["coverage"]["check_runs"], "complete");
        }
        {
            let status = result("merge");
            assert_eq!(status["operation_id"], id);
            assert_eq!(result("observe")["phase"], status["phase"]);
            if moved {
                assert_eq!(status["phase"], "rejected");
                assert!(text(&status["error"], "message").contains("has new commits"));
            } else {
                assert_eq!(status["phase"], "applied");
                assert_eq!(status["number"], 3);
                assert_eq!(status["merged"], true);
                assert_eq!(status["merge_commit_sha"], "9".repeat(40));
                assert_eq!(status["head_sha"], head);
                assert_eq!(status["base"], "main");
                assert_eq!(
                    fixture.world.lock().unwrap().extra["sent"],
                    json!({"sha":head,"merge_method":"rebase"})
                );
            }
        }
        assert_eq!(fixture.count("PUT", MERGE), usize::from(!moved));
        manager.shutdown().unwrap();
    }
}

#[test]
#[allow(clippy::too_many_lines)] // one session follows the complete approval and observation workflow
fn github_mcp_session_discovers_reads_writes_and_observes_without_reposting() {
    let fixture = Fixture::start(github);
    let home = home();
    let mut config = private_config(home.path().join("sessions"));
    config.config_directory = home.path().to_owned();
    config.github = Some(Arc::new(service(&fixture, home.path(), "test-token")));
    let id = "ae".repeat(16);
    let repo = json!({"repository":"o/r","number":7});
    let write = json!({"repository":"o/r","number":7,"operation_id":id,"body":"fixture reply"});
    let select = |tool: &str| {
        call(
            tool,
            "mcp_select_tool",
            json!({"server":"ev_github","tool":tool}),
        )
    };
    let nested = format!("(call \"mcp__ev_github__post_comment\" {write})");
    let script = Script::new(vec![
        call(
            "search",
            "mcp_search",
            json!({"query":"GitHub issue","server":"ev_github"}),
        ),
        select("get_issue"),
        select("watch_pull_request"),
        select("post_comment"),
        select("get_operation"),
        call("issue", "mcp__ev_github__get_issue", repo),
        call(
            "watch",
            "mcp__ev_github__watch_pull_request",
            json!({"repository":"o/r","number":3}),
        ),
        call("nested", "codemode", json!({"source":nested})),
        call("publish", "mcp__ev_github__post_comment", write.clone()),
        call(
            "observe",
            "mcp__ev_github__get_operation",
            json!({"repository":"o/r","operation_id":id}),
        ),
    ]);
    config.runtime = Some(Arc::new(script.clone()));
    let manager = Manager::open(config).unwrap();
    let mut settings = settings_for_test();
    settings.permissions = "ask".into();
    let session = manager
        .create(
            &new_id(),
            home.path().to_str().unwrap(),
            vec![],
            settings,
            None,
        )
        .unwrap();
    session.claim("client").unwrap();
    session
        .submit(
            "client",
            input("read the issue, watch the PR, and post a comment"),
        )
        .unwrap();
    done(&session);
    let events = session.events();
    let result = |id: &str| {
        let row = &events
            .iter()
            .find(|e| e["message"]["tool_call_id"] == id)
            .unwrap()["message"];
        assert_eq!(row["failed"], false, "{id}: {row}");
        serde_json::from_str::<Value>(text(row, "text")).unwrap()
    };
    assert!(
        result("search")["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["server"] == "ev_github")
    );
    assert_eq!(result("issue")["item"]["title"], "an issue");
    let watch = result("watch");
    assert_eq!(watch["head_sha"], watch["checks"]["head_sha"]);
    assert_eq!(watch["checks"]["coverage"]["check_runs"], "complete");
    assert!(watch["threads"].is_array());
    assert_eq!(result("publish")["phase"], "applied");
    assert_eq!(result("publish")["operation_id"], id);
    assert_eq!(
        result("observe")["receipt"]["html_url"],
        result("publish")["url"]
    );
    assert_eq!(fixture.count("POST", "/repos/o/r/issues/7/comments"), 1);
    manager.shutdown().unwrap();
}
