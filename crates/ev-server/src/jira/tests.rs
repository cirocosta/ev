use std::collections::HashMap;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::{Arc, Mutex};

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::api::tests::fixture;

mod perf;

const TOKEN: &str = "jira-fixture-secret";
const AUTH: &str = "Basic Zml4dHVyZUBleGFtcGxlLmNvbTpqaXJhLWZpeHR1cmUtc2VjcmV0";
const MINE: &str = "assignee = currentUser() AND statusCategory != Done OR assignee = currentUser() AND resolved >= -14d ORDER BY updated DESC";
const CURSOR: &str = "opaque+/= &";
const MINE_ROUTE: &str = "/v1/jira/mine";

type Requests = Arc<Mutex<Vec<String>>>;

struct Jira {
    site: String,
    requests: Requests,
    task: tokio::task::JoinHandle<()>,
}

impl Jira {
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let site = format!("http://{}", listener.local_addr().unwrap());
        let requests = Requests::default();
        let router = Router::new()
            .route("/rest/api/3/search/jql", routing::get(search))
            .route("/rest/api/3/issue/{key}", routing::get(detail))
            .with_state(requests.clone());
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            site,
            requests,
            task,
        }
    }

    fn configure(&self, app: &crate::App, token: &str, mode: u32) {
        configure_site(app, &self.site, token, mode);
    }
}

fn configure_site(app: &crate::App, site: &str, token: &str, mode: u32) {
    let path = app.config.config_dir.join("jira.json");
    std::fs::create_dir_all(&app.config.config_dir).unwrap();
    let _ = std::fs::remove_file(&path);
    let file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(mode)
        .open(path)
        .unwrap();
    serde_json::to_writer(
        file,
        &json!({"site": site,"email":"fixture@example.com","token":token}),
    )
    .unwrap();
}

impl Drop for Jira {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn kind(key: &str) -> Value {
    let (name, hierarchy_level) = match key {
        "PAY-1" => ("Epic", 1),
        "PAY-4" => ("Subtask", -1),
        _ => ("Story", 0),
    };
    json!({"name":name,"hierarchyLevel":hierarchy_level,"subtask":hierarchy_level == -1,"id":"internal"})
}

fn issue(key: &str) -> Value {
    let parent = match key {
        "PAY-2" | "PAY-3" => Some("PAY-1"),
        "PAY-4" => Some("PAY-2"),
        _ => None,
    };
    let (status, category) = match key {
        "PAY-1" => ("In Progress", "indeterminate"),
        "PAY-3" => ("Done", "done"),
        _ => ("To Do", "new"),
    };
    json!({"key":key,"fields":{
        "summary":format!("Ticket {key}"),"issuetype":kind(key),
        "status":{"name":status,"statusCategory":{"key":category}},
        "updated":"2026-10-21T00:00:00.000+0000","priority":{"name":"High"},
        "parent":parent.map(|key| json!({"key":key,"fields":{"summary":format!("Ticket {key}"),"issuetype":kind(key)}})),
        "unrequested":TOKEN,
    }})
}

fn denied(headers: &HeaderMap) -> Option<Response> {
    (headers.get("authorization").and_then(|h| h.to_str().ok()) != Some(AUTH)).then(|| {
        (
            StatusCode::UNAUTHORIZED,
            format!("do not forward: {TOKEN} {AUTH}"),
        )
            .into_response()
    })
}

async fn search(
    State(requests): State<Requests>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    if let Some(response) = denied(&headers) {
        requests.lock().unwrap().push("refused".into());
        return response;
    }
    let jql = query.get("jql").map(String::as_str).unwrap_or_default();
    let next = query.get("nextPageToken").map(String::as_str);
    requests
        .lock()
        .unwrap()
        .push(format!("search {jql} {next:?}"));
    assert_eq!(
        query["fields"],
        "summary,status,issuetype,priority,updated,parent"
    );
    let (keys, cursor): (&[&str], Option<&str>) = match (jql, next) {
        (MINE, None) => (&["PAY-1", "PAY-2"], Some(CURSOR)),
        (MINE, Some(CURSOR)) => (&["PAY-3", "PAY-4"], None),
        (MINE, Some("echo")) => (&[], Some(TOKEN)),
        (MINE, Some("redirect")) => {
            return axum::response::Redirect::temporary("/rest/api/3/search/jql").into_response();
        }
        (MINE, Some("oversized")) => return "x".repeat((2 << 20) + 1).into_response(),
        ("parent = PAY-1", None) => (&["PAY-2", "PAY-3"], Some("more-children")),
        ("parent = PAY-2", None) => (&["PAY-4"], None),
        ("parent = PAY-4", None) => (&[], None),
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    assert_eq!(query["maxResults"], if jql == MINE { "50" } else { "100" });
    Json(
        json!({"issues":keys.iter().map(|key| issue(key)).collect::<Vec<_>>(),
        "nextPageToken":cursor}),
    )
    .into_response()
}

async fn detail(
    State(requests): State<Requests>,
    Path(key): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    if let Some(response) = denied(&headers) {
        return response;
    }
    requests.lock().unwrap().push(format!("detail {key}"));
    assert_eq!(
        query["fields"],
        "summary,status,issuetype,priority,updated,parent,description,assignee,reporter,labels,created"
    );
    assert_eq!(query["updateHistory"], "false");
    let reflect_secret = key == "PAY-777";
    let key = if reflect_secret {
        "PAY-1".into()
    } else {
        key.to_ascii_uppercase()
    };
    if !matches!(key.as_str(), "PAY-1" | "PAY-2" | "PAY-3" | "PAY-4") {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut issue = issue(&key);
    let fields = issue["fields"].as_object_mut().unwrap();
    fields.extend(json!({
        "description":{"type":"doc","version":1,"content":[
            {"type":"bulletList","content":[{"type":"listItem","content":[{"type":"paragraph","content":[
                {"type":"text","text":"Read "},{"type":"text","text":"runbook","marks":[{"type":"link","attrs":{"href":"https://example.com/runbook"}}]}
            ]}]}]},
            {"type":"codeBlock","attrs":{"language":"sh"},"content":[{"type":"text","text":"echo hello"}]},
            {"type":"paragraph","content":[
                {"type":"text","text":"Blocked by "},
                {"type":"inlineCard","attrs":{"url":"https://example.com/browse/PAY-9"}},
                {"type":"text","text":"; release state: "},
                {"type":"status","attrs":{"text":"Do not ship <yet>","color":"red"}},
                {"type":"text","text":"; invalid card: "},
                {"type":"inlineCard","attrs":{"url":"javascript:alert(1)"}}
            ]}
        ]},
        "assignee":{"accountId":"abc","displayName":"Fixture User","emailAddress":"fixture@example.com"},
        "reporter":null,"labels":["payments"],"created":"2026-10-01T00:00:00.000+0000"
    }).as_object().unwrap().clone());
    if reflect_secret {
        fields.insert("description".into(), json!({"type":"text","text":TOKEN}));
    }
    Json(issue).into_response()
}

async fn get(app: &crate::App, path: &str, status: StatusCode) -> Value {
    let req = axum::http::Request::builder()
        .uri(path)
        .header("X-Ev-Client", "test")
        .body(axum::body::Body::empty())
        .unwrap();
    let response = crate::router(app.clone()).oneshot(req).await.unwrap();
    assert_eq!(response.status(), status, "{path}");
    if path != "/v1/info" {
        assert_eq!(response.headers()["cache-control"], "no-store");
    }
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    assert!(!text.contains(TOKEN));
    assert!(!text.contains(AUTH));
    serde_json::from_str(text).unwrap()
}

#[tokio::test]
async fn mine_pages_without_fetching_each_issue() {
    let (_root, app) = fixture(true);
    let jira = Jira::start().await;
    jira.configure(&app, TOKEN, 0o600);
    let page = get(&app, MINE_ROUTE, StatusCode::OK).await;
    assert_eq!(page["next_cursor"], CURSOR);
    assert_eq!(
        page["items"][0],
        json!({
            "key":"PAY-1","summary":"Ticket PAY-1","status":{"name":"In Progress","category":"indeterminate"},
            "type":{"name":"Epic","subtask":false,"hierarchy_level":1},"priority":"High",
            "updated":"2026-10-21T00:00:00.000+0000","url":format!("{}/browse/PAY-1",jira.site)
        })
    );
    assert_eq!(page["items"][1]["parent"]["key"], "PAY-1");
    let page2 = get(
        &app,
        "/v1/jira/mine?cursor=opaque%2B%2F%3D%20%26",
        StatusCode::OK,
    )
    .await;
    assert_eq!(page2["next_cursor"], Value::Null);
    assert_eq!(page2["items"][0]["status"]["category"], "done");
    assert_eq!(page2["items"][1]["type"]["subtask"], true);
    assert_eq!(
        *jira.requests.lock().unwrap(),
        [
            format!("search {MINE} None"),
            format!("search {MINE} Some({CURSOR:?})")
        ]
    );
}

#[tokio::test]
async fn detail_walks_epic_story_and_subtask() {
    let (_root, app) = fixture(true);
    let jira = Jira::start().await;
    jira.configure(&app, TOKEN, 0o600);
    let epic = get(&app, "/v1/jira/issues/PAY-1", StatusCode::OK).await;
    assert_eq!(epic["children"].as_array().unwrap().len(), 2);
    assert_eq!(epic["children_truncated"], true);
    assert_eq!(epic["children"][0]["key"], "PAY-2");
    assert_eq!(epic["children"][1]["key"], "PAY-3");
    assert_eq!(
        epic["description"],
        concat!(
            "- Read [runbook](<https://example.com/runbook>)\n\n```sh\necho hello\n```\n\n",
            r"Blocked by [Linked item](<https://example.com/browse/PAY-9>); release state: Do not ship \<yet\>; invalid card: Linked item"
        )
    );
    assert_eq!(
        epic["assignee"],
        json!({"account_id":"abc","display_name":"Fixture User"})
    );
    assert_eq!(epic["reporter"], Value::Null);
    assert_eq!(epic["labels"], json!(["payments"]));
    assert_eq!(epic["created"], "2026-10-01T00:00:00.000+0000");
    let story = get(&app, "/v1/jira/issues/pay-2", StatusCode::OK).await;
    assert_eq!(story["key"], "PAY-2");
    assert_eq!(
        story["parent"],
        json!({"key":"PAY-1","summary":"Ticket PAY-1","type":{"name":"Epic","subtask":false,"hierarchy_level":1}})
    );
    assert_eq!(story["children"][0]["key"], "PAY-4");
    assert_eq!(story["children_truncated"], false);
    let subtask = get(&app, "/v1/jira/issues/PAY-4", StatusCode::OK).await;
    assert_eq!(subtask["parent"]["key"], "PAY-2");
    assert_eq!(subtask["children"], json!([]));
    assert_eq!(
        *jira.requests.lock().unwrap(),
        [
            "detail PAY-1",
            "search parent = PAY-1 None",
            "detail pay-2",
            "search parent = PAY-2 None",
            "detail PAY-4",
            "search parent = PAY-4 None"
        ]
    );
}

#[test]
fn jira_credential_is_absent_from_server_output() {
    // Run this fixture in its own test process to capture actual stdout and stderr.
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "jira::tests::configuration_and_refusal_are_distinct_and_do_not_leak_secrets",
            "--nocapture",
        ])
        .output()
        .unwrap();
    for bytes in [&output.stdout, &output.stderr] {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains(TOKEN));
        assert!(!text.contains(AUTH));
    }
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    assert!(output.status.success());
}

#[tokio::test]
async fn configuration_and_refusal_are_distinct_and_do_not_leak_secrets() {
    let (_root, app) = fixture(true);
    let jira = Jira::start().await;
    let advertised = |info: Value| {
        info["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("jira-browse-v1"))
    };
    assert!(!advertised(get(&app, "/v1/info", StatusCode::OK).await));
    for path in [MINE_ROUTE, "/v1/jira/issues/PAY-1"] {
        assert_eq!(
            get(&app, path, StatusCode::NOT_FOUND).await["code"],
            "jira_unconfigured"
        );
    }
    jira.configure(&app, TOKEN, 0o644);
    assert!(!advertised(get(&app, "/v1/info", StatusCode::OK).await));
    assert_eq!(
        get(&app, MINE_ROUTE, StatusCode::SERVICE_UNAVAILABLE).await["code"],
        "jira_configuration"
    );
    assert!(jira.requests.lock().unwrap().is_empty());
    jira.configure(&app, "refused", 0o600);
    assert!(advertised(get(&app, "/v1/info", StatusCode::OK).await));
    assert_eq!(
        get(&app, MINE_ROUTE, StatusCode::FORBIDDEN).await["code"],
        "jira_inaccessible"
    );
    jira.configure(&app, TOKEN, 0o600);
    get(&app, MINE_ROUTE, StatusCode::OK).await;
    get(&app, "/v1/jira/mine?cursor=echo", StatusCode::BAD_GATEWAY).await;
    assert_eq!(
        get(&app, "/v1/jira/issues/PAY-99", StatusCode::NOT_FOUND).await["code"],
        "not_found"
    );
    get(
        &app,
        "/v1/jira/issues/PAY-1%20OR%20key%20is%20not%20EMPTY",
        StatusCode::BAD_REQUEST,
    )
    .await;
    get(
        &app,
        "/v1/jira/mine?cursor=redirect",
        StatusCode::BAD_GATEWAY,
    )
    .await;
    get(
        &app,
        "/v1/jira/mine?cursor=oversized",
        StatusCode::BAD_GATEWAY,
    )
    .await;
    get(&app, "/v1/jira/issues/PAY-777", StatusCode::BAD_GATEWAY).await;
    assert_eq!(jira.requests.lock().unwrap().len(), 7);
    std::fs::remove_file(app.config.config_dir.join("jira.json")).unwrap();
    assert!(!advertised(get(&app, "/v1/info", StatusCode::OK).await));
}
