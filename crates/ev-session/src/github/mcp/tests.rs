use super::*;
use crate::github::tests::{Fixture, Reply, github, home, merge, run, service};
use std::sync::atomic::Ordering;

const PULL: &str = "/repos/o/r/pulls/3";
const MERGE: &str = "/repos/o/r/pulls/3/merge";
const COMMENT: &str = "/repos/o/r/issues/7/comments";

fn read_tool(name: &str) -> &'static arguments::ReadTool {
    READS.iter().find(|tool| tool.name == name).unwrap()
}

fn write_tool(name: &str) -> &'static arguments::WriteTool {
    WRITES.iter().find(|tool| tool.name == name).unwrap()
}

#[test]
fn slim_tool_schema() {
    let fixture = Fixture::start(github);
    let home = home();
    let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
    let tools = mcp.tools();
    assert_eq!(tools.len(), 26);
    assert_eq!(
        tools["mark_pull_ready"].parameters["required"],
        json!(["repository", "number"])
    );
    assert_eq!(
        tools["set_thread_resolution"].parameters["required"],
        json!(["repository", "comment_id", "resolved"])
    );
    for tool in tools.values() {
        for key in [
            "commit_id",
            "review_login",
            "expected_login",
            "pull_node_id",
            "viewer_node_id",
            "thread_id",
        ] {
            assert!(
                tool.parameters["properties"].get(key).is_none(),
                "{}: {key}",
                tool.name
            );
        }
        assert!(
            !tool
                .description
                .contains("Set operation_id before submitting")
        );
    }
    assert!(
        tools["merge_pull_request"].parameters["required"]
            .as_array()
            .unwrap()
            .contains(&json!("head_sha"))
    );
    assert!(tools["create_issue"].parameters["properties"]["labels"].is_object());
}

#[test]
fn slim_writes_generate_distinct_ids_and_return_no_body() {
    let fixture = Fixture::start(github);
    let home = home();
    let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
    let args = json!({"repository":"o/r","number":7,"body":"hello"});
    let post = || {
        mcp.call("post_comment", &args, &AtomicBool::new(false))
            .unwrap()
            .data
            .unwrap()
    };
    let one = post();
    let two = post();
    assert_eq!(one["phase"], "applied");
    assert_eq!(one["number"], 7);
    assert_eq!(one["operation_id"].as_str().unwrap().len(), 32);
    assert_ne!(one["operation_id"], two["operation_id"]);
    assert!(one.get("body").is_none() && one.get("receipt").is_none());
    assert_eq!(fixture.count("POST", COMMENT), 2);
}

#[test]
fn slim_status_and_head_filter_skip_discussion() {
    let fixture = Fixture::start(|world, req, url| match req.path.as_str() {
        "/repos/o/r/pulls" => {
            assert_eq!(req.query["head"], "o:topic");
            Reply::Json(200, json!([]))
        }
        "/graphql" => Reply::Json(
            200,
            json!({"data":{"repository":{"pullRequest":{
                "number":3,"url":"https://github.com/o/r/pull/3","state":"MERGED","isDraft":false,
                "merged":true,"mergeCommit":{"oid":"merge"},"headRefOid":"head","baseRefOid":"base",
                "headRefName":"topic","baseRefName":"main","reviewDecision":"APPROVED","mergeStateStatus":"CLEAN",
                "commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"SUCCESS"}}}]}
            }}}}),
        ),
        _ => github(world, req, url),
    });
    let home = home();
    let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
    let call = |tool, args| {
        mcp.call(tool, &args, &AtomicBool::new(false))
            .unwrap()
            .data
            .unwrap()
    };
    call(
        "list_pull_requests",
        json!({"repository":"o/r","head":"o:topic"}),
    );
    let status = call(
        "get_pull_request",
        json!({"repository":"o/r","number":3,"section":"status"}),
    );
    for (key, value) in [
        ("review_decision", json!("APPROVED")),
        ("merge_state", json!("CLEAN")),
        ("checks_rollup", json!("SUCCESS")),
        ("merged", json!(true)),
        ("merge_commit_sha", json!("merge")),
        ("head_sha", json!("head")),
        ("base", json!("main")),
    ] {
        assert_eq!(status[key], value, "{status}");
    }
    assert_eq!(fixture.count("GET", "/repos/o/r/issues/3/comments"), 0);
}

#[test]
fn slim_ready_and_merge_do_not_resend_a_lost_ready() {
    for (tool, lost) in [
        ("mark_pull_ready", false),
        ("merge_pull_request", false),
        ("merge_pull_request", true),
    ] {
        let fixture = Fixture::start(|world, req, url| {
            if req.path == "/graphql" {
                if req.body["query"].as_str().unwrap().starts_with("query") {
                    return Reply::Json(
                        200,
                        json!({"data":{"viewer":{"id":"viewer"},"repository":{"pullRequest":{"id":"pull","state":"OPEN","isDraft":world.next_id == 100,"viewerCanUpdate":true}}}}),
                    );
                }
                assert_eq!(req.body["variables"]["input"]["pullRequestId"], "pull");
                assert_eq!(world.next_id, 100);
                world.next_id += 1;
                world.extra["pull"]["draft"] = json!(false);
                return if world.extra["lost_ready"] == true {
                    Reply::Drop
                } else {
                    Reply::Json(
                        200,
                        json!({"data":{"markPullRequestReadyForReview":{"pullRequest":{"id":"pull","isDraft":false,"state":"OPEN"}}}}),
                    )
                };
            }
            merge::route(world, req, url)
        });
        fixture.world.lock().unwrap().extra = json!({"pull":{"draft":true},"lost_ready":lost});
        let home = home();
        let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
        let mut args = json!({"repository":"o/r","number":3});
        if tool == "merge_pull_request" {
            args["head_sha"] = json!("1".repeat(40));
            args["base"] = json!("main");
            args["merge_method"] = json!("squash");
        }
        let call = |args: &Value| {
            mcp.call(tool, args, &AtomicBool::new(false))
                .unwrap()
                .data
                .unwrap()
        };
        let result = call(&args);
        assert_eq!(
            result["phase"],
            if lost { "unknown" } else { "applied" },
            "{result}"
        );
        args["operation_id"] = result["operation_id"].clone();
        assert_eq!(call(&args)["phase"], result["phase"]);
        assert_eq!(fixture.world.lock().unwrap().next_id, 101);
        assert_eq!(
            fixture.count("PUT", MERGE),
            usize::from(tool == "merge_pull_request" && !lost)
        );
    }
}

#[test]
fn slim_thread_and_labels_writes() {
    let fixture = Fixture::start(|world, req, url| {
        match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/repos/o/r/pulls/comments/43") => Reply::Json(
                200,
                json!({"id":43,"pull_request_url":format!("{url}/repos/o/r/pulls/3")}),
            ),
            ("POST", "/graphql")
                if req.body["query"]
                    .as_str()
                    .unwrap()
                    .contains("reviewThreads") =>
            {
                Reply::Json(
                    200,
                    json!({"data":{"repository":{"pullRequest":{"reviewThreads":{"pageInfo":{"hasNextPage":false},"nodes":[{"id":"thread","viewerCanResolve":true,"viewerCanUnresolve":false,"isResolved":false,"comments":{"nodes":[{"fullDatabaseId":"43"}]}}]}}}}}),
                )
            }
            ("POST", "/graphql") if req.body["query"].as_str().unwrap().contains("node(id:") => {
                Reply::Json(
                    200,
                    json!({"data":{"node":{"__typename":"PullRequestReviewThread","id":"thread","isResolved":false,"viewerCanResolve":true,"repository":{"nameWithOwner":"o/r"},"pullRequest":{"number":3},"comments":{"nodes":[{"fullDatabaseId":"43"}]}}}}),
                )
            }
            ("POST", "/graphql") => {
                assert_eq!(req.body["variables"]["input"]["threadId"], "thread");
                Reply::Json(
                    200,
                    json!({"data":{"resolveReviewThread":{"thread":{"id":"thread","isResolved":true}}}}),
                )
            }
            ("POST", "/repos/o/r/issues") => Reply::Json(
                201,
                json!({"number":7,"state":"open","body":req.body["body"]}),
            ),
            ("POST", "/repos/o/r/issues/7/labels" | "/repos/o/r/issues/3/labels") => {
                Reply::Json(200, json!([{"name":"bug"}]))
            }
            _ => github(world, req, url),
        }
    });
    let home = home();
    let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
    let call = |tool, args| {
        mcp.call(tool, &args, &AtomicBool::new(false))
            .unwrap()
            .data
            .unwrap()
    };
    let thread = call(
        "set_thread_resolution",
        json!({"repository":"o/r","comment_id":43,"resolved":true}),
    );
    assert_eq!(thread["resolved"], true, "{thread}");
    let created = call(
        "create_issue",
        json!({"repository":"o/r","title":"Bug","labels":["bug"]}),
    );
    assert_eq!(created["phase"], "applied", "{created}");
    assert_eq!(fixture.count("POST", "/repos/o/r/issues/7/labels"), 1);
    let labeled = call(
        "update_issue_labels",
        json!({"repository":"o/r","number":3,"add":["bug"]}),
    );
    assert_eq!(labeled["phase"], "applied", "{labeled}");
    assert_eq!(fixture.count("POST", "/repos/o/r/issues/3/labels"), 1);
}

#[test]
fn slim_duplicate_pr_names_existing_target() {
    let fixture = Fixture::start(|world, req, url| {
        match (req.method.as_str(), req.path.as_str()) {
            ("POST", "/repos/o/r/pulls") => Reply::Json(
                422,
                json!({"message":"Validation Failed","errors":[{"resource":"PullRequest","code":"custom","message":"A pull request already exists for o:topic."}]}),
            ),
            ("GET", "/repos/o/r/pulls") => {
                assert_eq!(req.query["head"], "o:topic");
                assert_eq!(req.query["base"], "main");
                Reply::Json(
                    200,
                    json!([{"number":3,"html_url":"https://github.com/o/r/pull/3"}]),
                )
            }
            _ => github(world, req, url),
        }
    });
    let home = home();
    let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
    let result = mcp
        .call(
            "create_pull_request",
            &json!({"repository":"o/r","title":"Test","head":"topic","base":"main"}),
            &AtomicBool::new(false),
        )
        .unwrap()
        .data
        .unwrap();
    assert_eq!(result["phase"], "rejected");
    assert!(
        result["error"]["message"]
            .as_str()
            .unwrap()
            .contains("https://github.com/o/r/pull/3"),
        "{result}"
    );
    assert_eq!(result["operation_id"].as_str().unwrap().len(), 32);
}

#[test]
fn search_issues_keeps_github_syntax_and_projects_one_page() {
    let fixture = Fixture::start(|world, req, url| {
        if req.path != "/search/issues" {
            return github(world, req, url);
        }
        assert_eq!(req.method, "GET");
        assert_eq!(req.authorization.as_deref(), Some("Bearer t1"));
        assert_eq!(req.query["per_page"], "25");
        let repository_url = format!("{url}/repos/O/R");
        match req.query["page"].as_str() {
            "1" => {
                assert_eq!(
                    req.query["q"],
                    r#"repo:o/r "repo: literal + café" is:open author:@me label:"help wanted" in:title sort:updated-desc"#
                );
                Reply::Headers(
                    200,
                    format!("Link: <{url}/search/issues?page=2>; rel=\"next\"\r\n"),
                    json!({
                        "total_count": 50, "incomplete_results": true,
                        "items": [
                            {"repository_url": repository_url, "number": 7, "title": "One", "state": "open",
                            "user": {"login": "alice"}, "labels": [{"name": "help wanted"}], "comments": 3,
                            "updated_at": "2025-10-12T00:00:00Z", "html_url": "https://github.com/o/r/issues/7",
                            "body": format!("A short preview. {}", "é".repeat(500))},
                            {"repository_url": repository_url, "number": 8, "state": "closed", "pull_request": {"merged_at": "2025-10-10T00:00:00Z"}},
                            {"repository_url": repository_url, "number": 9, "state": "open", "draft": true, "pull_request": {}}
                        ]
                    }),
                )
            }
            "2" => {
                assert_eq!(
                    req.query["q"],
                    "repo:o/r is:pull-request topic Repo:\"O/R\""
                );
                Reply::Json(
                    200,
                    json!({"total_count":25,"incomplete_results":false,"items":[]}),
                )
            }
            "40" => {
                assert_eq!(req.query["q"], "repo:o/r is:issue topic");
                Reply::Headers(
                    200,
                    format!("Link: <{url}/search/issues?page=41>; rel=\"next\"\r\n"),
                    json!({
                        "total_count":1005,"incomplete_results":false,"items":[]
                    }),
                )
            }
            page => panic!("unexpected search page {page}"),
        }
    });
    let home = home();
    let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
    let tools = mcp.tools();
    let schema = &tools["search_issues"].parameters;
    assert_eq!(schema["required"], json!(["repository", "query"]));
    assert_eq!(
        schema["properties"]["kind"]["enum"],
        json!(["issue", "pull"])
    );
    let search = |args: Value| {
        assert_eq!(mcp.effect("search_issues", &args).unwrap(), None);
        mcp.call("search_issues", &args, &AtomicBool::new(false))
            .unwrap()
            .data
            .unwrap()
    };
    let result = search(
        json!({"repository":"o/r","query":r#""repo: literal + café" is:open author:@me label:"help wanted" in:title sort:updated-desc"#}),
    );
    assert_eq!(result["repository"], "o/r");
    assert_eq!(result["page"], 1);
    assert_eq!(result["total_count"], 50);
    assert_eq!(result["next"], 2);
    assert_eq!(result["incomplete_results"], true);
    assert_eq!(
        result["note"],
        "GitHub says these search results are incomplete."
    );
    assert_search_issue_row(&result["items"][0]);
    assert_eq!(result["items"][1]["kind"], "pull");
    assert_eq!(result["items"][1]["state"], "merged");
    assert_eq!(result["items"][2]["state"], "draft");
    let end =
        search(json!({"repository":"o/r","query":"topic Repo:\"O/R\"","kind":"pull","page":2}));
    assert_eq!(end["items"], json!([]));
    assert!(end["next"].is_null());
    assert!(end.get("incomplete_results").is_none());
    let capped = search(json!({"repository":"o/r","query":"topic","kind":"issue","page":40}));
    assert_eq!(capped["total_count"], 1005);
    assert!(capped["next"].is_null());
    assert_eq!(fixture.count("GET", "/search/issues"), 3);
}

fn assert_search_issue_row(issue: &Value) {
    assert_eq!(issue["number"], 7);
    assert_eq!(issue["kind"], "issue");
    assert_eq!(issue["title"], "One");
    assert_eq!(issue["state"], "open");
    assert_eq!(issue["author"]["login"], "alice");
    assert_eq!(issue["labels"], json!(["help wanted"]));
    assert_eq!(issue["comments"], 3);
    assert_eq!(issue["updated_at"], "2025-10-12T00:00:00Z");
    assert_eq!(issue["html_url"], "https://github.com/o/r/issues/7");
    let excerpt = issue["excerpt"].as_str().unwrap();
    assert!(excerpt.starts_with("A short preview."));
    assert!(excerpt.len() < 400);
}

#[test]
fn search_issues_errors_say_how_to_retry() {
    let fixture = Fixture::start(|world, req, url| {
        if req.path != "/search/issues" {
            return github(world, req, url);
        }
        match req.query["q"].as_str() {
            "repo:o/r bad" => Reply::Json(
                422,
                json!({"message":"Validation Failed",
                "errors":[{"resource":"Search","field":"q","code":"invalid","message":"Unknown search qualifier"}]}),
            ),
            "repo:o/r busy" => Reply::Headers(
                403,
                "Retry-After: 17\r\n".into(),
                json!({"message":"API rate limit exceeded"}),
            ),
            "repo:o/r outside" => Reply::Json(
                200,
                json!({"total_count":1,"incomplete_results":false,
                "items":[{"repository_url":format!("{url}/repos/other/r"),"title":"Do not return this"}]}),
            ),
            q => panic!("unexpected search query {q}"),
        }
    });
    let home = home();
    let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
    let error = |repo: &str, query: &str, page: u32| {
        mcp.call(
            "search_issues",
            &json!({"repository":format!("o/{repo}"),"query":query,"page":page}),
            &AtomicBool::new(false),
        )
        .err()
        .unwrap()
        .to_string()
    };
    for query in [
        "repo:other/r",
        "topic OR (Org:other)",
        "-USER:other",
        "repo:o/r repo:\"other/r\"",
    ] {
        assert_eq!(
            error("r", query, 1),
            "Search is scoped to repository o/r; omit org:, user:, and repo: qualifiers that name another repository."
        );
    }
    assert_eq!(
        error("r", "topic", 41),
        "GitHub search only returns the first 1,000 results; narrow the query."
    );
    assert_eq!(
        error("r", "bad", 1),
        "GitHub answered 422 for issue search: Validation Failed; Search q invalid Unknown search qualifier. Correct the query and try again."
    );
    assert_eq!(
        error("r", "busy", 1),
        "GitHub answered 403 for issue search: API rate limit exceeded. Wait at least 17 seconds before another request."
    );
    assert_eq!(
        error("r", "outside", 1),
        "GitHub issue search returned an item outside the requested repository; no results were returned."
    );
    assert_eq!(
        error("unlisted", "topic", 1),
        "o/unlisted is not a repository this server is configured for"
    );
    assert_eq!(fixture.count("GET", "/search/issues"), 3);
}

#[test]
fn file_path_searches_pages_and_returns_only_one_file() {
    let fixture = Fixture::start(|world, req, url| {
        if req.path != format!("{PULL}/files") {
            return github(world, req, url);
        }
        let page = &req.query["page"];
        assert_eq!(req.query["per_page"], "100");
        let rows = if page == "1" {
            json!(
                (0..100)
                    .map(|index| json!({"filename":format!("first-{index}"),
                "status":"modified","additions":1,"deletions":0}))
                    .collect::<Vec<_>>()
            )
        } else {
            assert_eq!(page, "2");
            json!([{"filename":"file-2","status":"modified",
                "additions":1,"deletions":0,"patch":"+hello"}])
        };
        if page == "1" {
            Reply::Headers(
                200,
                format!("Link: <{url}{PULL}/files?page=2>; rel=\"next\"\r\n"),
                rows,
            )
        } else {
            Reply::Json(200, rows)
        }
    });
    let home = home();
    let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
    for path in ["file-2", "missing"] {
        let args = json!({"repository":"o/r","number":3,"path":path,"patches":true});
        let data = mcp
            .call("list_pull_files", &args, &AtomicBool::new(false))
            .unwrap()
            .data
            .unwrap();
        assert!(data["next"].is_null(), "{data}");
        assert_eq!(data["page"], 6, "{data}");
        if path == "missing" {
            assert_eq!(data["items"], json!([]));
            assert!(data["note"].as_str().unwrap().contains("missing"));
        } else {
            assert_eq!(data["items"].as_array().unwrap().len(), 1);
            assert_eq!(data["items"][0]["path"], path);
            assert_eq!(data["items"][0]["patch"], "+hello");
        }
    }
}

#[test]
fn read_errors_name_all_fields_and_recovery() {
    let error = read_args(
        "get_issue",
        &json!({"repository":"o/r", "numbre":3,
        "section":"review", "page":0}),
    )
    .err()
    .unwrap()
    .to_string();
    for expected in [
        "numbre",
        "number",
        "section",
        "review",
        "comments",
        "page",
        "0",
        "Nothing was sent",
        "get_issue",
    ] {
        assert!(error.contains(expected), "missing {expected}: {error}");
    }
    for tool in ["get_issue", "get_pull_request"] {
        let choices =
            read_tool(tool).definition().parameters["properties"]["section"]["enum"].clone();
        assert_eq!(
            choices,
            if tool == "get_issue" {
                json!(["comments"])
            } else {
                json!(["comments", "reviews", "threads", "status"])
            }
        );
    }
}

#[test]
fn regression_stalled_compare_keeps_finished_pull_detail() {
    let fixture = Fixture::start(|world, request, url| {
        if request.path.starts_with("/repos/o/r/compare/") {
            return Reply::Hold;
        }
        github(world, request, url)
    });
    let home = home();
    let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
    let args = read_args("get_pull_request", &json!({"repository":"o/r","number":3})).unwrap();
    let result = run(async {
        tokio::time::timeout(Duration::from_secs(12), mcp.read("get_pull_request", &args)).await
    })
    .expect("optional compare exceeded its own deadline")
    .unwrap();
    assert_eq!(result["item"]["number"], 3);
    assert_eq!(result["merge_base_sha"], Value::Null);
    assert!(
        result["merge_base_note"]
            .as_str()
            .unwrap()
            .contains("deadline")
    );
}

#[test]
fn merge_base_failure_keeps_pull_detail_and_is_not_cached() {
    let fixture = Fixture::start(|world, request, url| {
        if request.path.starts_with("/repos/o/r/compare/") && world.extra.is_null() {
            world.extra = json!(true);
            return Reply::Json(500, json!({"message":"compare temporarily unavailable"}));
        }
        github(world, request, url)
    });
    let home = home();
    let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
    let failed_compare = mcp
        .call(
            "get_pull_request",
            &json!({"repository":"o/r","number":3}),
            &AtomicBool::new(false),
        )
        .unwrap()
        .data
        .unwrap();
    assert_eq!(failed_compare["item"]["number"], 3);
    assert_eq!(failed_compare["merge_base_sha"], Value::Null);
    let note = failed_compare["merge_base_note"].as_str().unwrap();
    assert!(note.contains("compare temporarily unavailable"), "{note}");
    assert!(!note.contains("write"), "{note}");
    for _ in 0..2 {
        let result = mcp
            .call(
                "get_pull_request",
                &json!({"repository":"o/r","number":3}),
                &AtomicBool::new(false),
            )
            .unwrap()
            .data
            .unwrap();
        assert_eq!(result["merge_base_sha"], "3".repeat(40));
        let compare = format!(
            "/repos/o/r/compare/{}...{}",
            result["base_sha"].as_str().unwrap(),
            result["head_sha"].as_str().unwrap()
        );
        assert_eq!(fixture.count("GET", &compare), 2);
    }
}

#[test]
fn merge_checks_are_optional_in_schema_and_arguments() {
    let spec = write_tool("merge_pull_request").definition();
    assert_eq!(
        spec.parameters["properties"]["checks"]["enum"],
        json!(["passed", "any"])
    );
    assert!(
        !spec.parameters["required"]
            .as_array()
            .unwrap()
            .contains(&json!("checks"))
    );
    let mut args = merge_args();
    args.as_object_mut().unwrap().remove("checks");
    assert_eq!(
        write_args(&args, write_tool("merge_pull_request"))
            .unwrap()
            .1
            .checks,
        None
    );
    args["checks"] = json!("invalid");
    assert!(write_args(&args, write_tool("merge_pull_request")).is_err());
}

#[test]
fn write_accepts_unused_null_fields_as_before() {
    let args = json!({"repository":"o/r","operation_id":"ab".repeat(16),
        "number":3,"body":"hello","draft":null});
    assert!(write_args(&args, write_tool("post_comment")).is_ok());
}

#[test]
fn merge_arguments_report_all_errors_before_dispatch() {
    let error = write_args(&json!({"repository":"o/r","operation_id":"ab".repeat(16), "number":3, "head_sha":"short", "base":"main", "merge_method":"sqash"}), write_tool("merge_pull_request")).err().unwrap().to_string();
    for phrase in [
        "Nothing was sent",
        "merge_pull_request",
        "head_sha received \"short\"",
        "40-character",
        "sqash",
        "nearest is \"squash\"",
    ] {
        assert!(error.contains(phrase), "missing {phrase}: {error}");
    }
}

#[test]
fn merge_tool_rejects_commit_id() {
    let mut args = merge_args();
    args["commit_id"] = args["head_sha"].clone();
    assert!(write_args(&args, write_tool("merge_pull_request")).is_err());
    args.as_object_mut().unwrap().remove("head_sha");
    assert!(write_args(&args, write_tool("merge_pull_request")).is_err());
}

fn held_write_fixture() -> Fixture {
    Fixture::start(|world, req, url| {
        let reply = merge::route(world, req, url);
        if world.extra["hold"] == req.path
            && let Reply::Json(status, body) = reply
        {
            return Reply::HeldHeaders(status, String::new(), body);
        }
        reply
    })
}

fn wait_for_request(fixture: &Fixture, method: &str, path: &str, count: usize) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while fixture.count(method, path) < count {
        assert!(
            std::time::Instant::now() < deadline,
            "missing {method} {path}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn merge_args() -> Value {
    json!({"repository":"o/r", "operation_id":"ab".repeat(16), "number":3,
        "base":"main", "head_sha":"1".repeat(40), "merge_method":"squash", "checks":"any"})
}

fn interrupt_before_claim(tool: &str, args: &Value, read: &str, method: &str, write: &str) {
    let fixture = held_write_fixture();
    let home = home();
    let service = Arc::new(service(&fixture, home.path(), "t1"));
    let mcp = GithubMcp::new(service.clone(), "s".into());
    let cancel = AtomicBool::new(false);
    fixture.world.lock().unwrap().extra["hold"] = json!(read);
    let reads = fixture.count("GET", read);
    let result = std::thread::scope(|scope| {
        let call = scope.spawn(|| mcp.call(tool, args, &cancel));
        wait_for_request(&fixture, "GET", read, reads + 1);
        cancel.store(true, Ordering::Release);
        fixture.open_gate();
        call.join().unwrap()
    });
    assert_eq!(fixture.count(method, write), 0, "sent after interrupt");
    let status = result.unwrap().data.unwrap();
    assert_eq!(status["phase"], "rejected", "{status}");
    let error = status["error"]["message"].as_str().unwrap();
    assert!(
        error.contains("nothing was sent") && error.contains("new operation_id"),
        "{error}"
    );
    let restarted = super::super::tests::service(&fixture, home.path(), "t1");
    assert_eq!(run(restarted.recover()), 0);
    let id = args["operation_id"].as_str().unwrap();
    assert_eq!(run(restarted.operation(id)).unwrap()["phase"], "rejected");
    assert_eq!(fixture.count(method, write), 0);
}

#[test]
fn interrupt_before_claim_stops_post_comment() {
    let args = json!({"repository":"o/r", "operation_id":"ab".repeat(16),
        "number":7, "body":"hello"});
    interrupt_before_claim("post_comment", &args, "/user", "POST", COMMENT);
}

#[test]
fn interrupt_before_claim_stops_merge() {
    interrupt_before_claim("merge_pull_request", &merge_args(), PULL, "PUT", MERGE);
}

#[test]
fn interrupt_after_claim_lets_merge_settle() {
    let fixture = held_write_fixture();
    let home = home();
    let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
    let cancel = AtomicBool::new(false);
    let args = merge_args();
    fixture.world.lock().unwrap().extra["hold"] = json!(MERGE);
    let result = std::thread::scope(|scope| {
        let call = scope.spawn(|| mcp.call("merge_pull_request", &args, &cancel));
        wait_for_request(&fixture, "PUT", MERGE, 1);
        cancel.store(true, Ordering::Release);
        fixture.open_gate();
        call.join().unwrap()
    });
    let status = result.unwrap().data.unwrap();
    assert_eq!(status["phase"], "applied", "{status}");
    assert_eq!(fixture.count("PUT", MERGE), 1);
}

#[test]
fn watch_and_discussion_page_use_the_same_upstream_pages() {
    let fixture = Fixture::start(|world, req, url| {
        let path = "/repos/o/r/issues/3/comments";
        if req.path != path {
            return github(world, req, url);
        }
        if req.query.get("per_page").map(String::as_str) != Some("20") {
            return Reply::Json(400, json!({"message": "expected 20 rows per page"}));
        }
        let page = req.query["page"].parse::<u32>().unwrap();
        let rows = json!([{"id": page * 20, "body": "a comment"}]);
        if page < 3 {
            Reply::Headers(
                200,
                format!(
                    "Link: <{url}{path}?page={}>; rel=\"next\", <{url}{path}?page=3>; rel=\"last\"\r\n",
                    page + 1
                ),
                rows,
            )
        } else {
            Reply::Json(200, rows)
        }
    });
    let home = home();
    let mcp = GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
    let args = serde_json::from_value(json!({"repository": "o/r", "number": 3})).unwrap();
    let watch = run(mcp.read("watch_pull_request", &args)).unwrap();
    assert_eq!(watch["discussion_upstream"]["comments"]["page"], 3);
    assert_eq!(
        watch["discussion_upstream"]["comments"]["prior_pages_omitted"],
        true
    );
    assert_eq!(watch["comments"][0]["id"], 60);

    let args = serde_json::from_value(
        json!({"repository": "o/r", "number": 3, "section": "comments", "page": 2}),
    )
    .unwrap();
    let older = run(mcp.read("get_discussion_page", &args)).unwrap();
    assert_eq!(older["items"][0]["id"], 40);
    assert_eq!(older["next"], 3);
}
