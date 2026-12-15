use super::*;
use crate::github::tests::{Fixture as Http, Reply, Request as HttpRequest, World};

const TOKEN: &str = "github-fixture-secret";
const PREFIX: &str = "/repos/team/app/issues/";

fn route(world: &mut World, request: &HttpRequest, _: &str) -> Reply {
    if request.method != "GET"
        || request.authorization.as_deref() != Some(concat!("Bearer ", "github-fixture-secret"))
    {
        return Reply::Json(400, json!({"message": "unexpected request"}));
    }
    if world.extra["offline"] == true {
        return Reply::Json(503, json!({"message": "offline"}));
    }
    if request.path == "/user" {
        return Reply::Json(200, json!({"login":"fixture"}));
    }
    if request.path == "/repos/team/app" {
        return Reply::Json(503, json!({"message":"viewer metadata unavailable"}));
    }
    if let Some(rest) = request.path.strip_prefix(PREFIX) {
        if let Some(number) = rest.strip_suffix("/comments") {
            let page = request
                .query
                .get("page")
                .map_or(1, |page| page.parse::<u32>().unwrap());
            return Reply::Paged(
                json!([{"id":page,"body":format!("Comment on {number}"),"user":{"login":"dev"}}]),
                (number == "9").then_some(page + 1),
            );
        }
        if let Ok(number) = rest.parse::<u64>() {
            let mut issue = json!({
                "id":number + 100, "number":number, "title":format!("Fixture issue {number}"),
                "body":"A problem to plan for", "state":"open", "labels":[],
                "html_url":"https://untrusted.invalid/another/repo/issues/7",
            });
            if world.extra["pull"] == true {
                issue["pull_request"] = json!({});
            }
            if world.extra["echo"] == true {
                issue["body"] = json!(TOKEN);
            }
            return Reply::Json(200, issue);
        }
    }
    Reply::Json(404, json!({"message":"not found"}))
}

fn configure(fixture: &Fixture, http: &Http, web: &str) -> PathBuf {
    let settings = fixture.manager.config.config_directory.join("github.json");
    ev_store::fs::replace(
        &settings,
        &serde_json::to_vec(&json!({
            "api_url":http.url,"web_url":web,"token":TOKEN,"repositories":["team/app"],
        }))
        .unwrap(),
    )
    .unwrap();
    settings
}

#[test]
fn captures_two_github_issues_beside_one_checkout_and_retries_offline() {
    let fixture = Fixture::new();
    let http = Http::start(route);
    let web = "https://git.example.test:8443";
    let settings = configure(&fixture, &http, web);
    let inputs = json!([
        {"name":"app","repository":fixture.source,"branch":"main"},
        {"name":"issue-7","github_issue":format!("{web}/team/app/issues/7")},
        {"name":"issue-9","github_issue":format!("{web}/team/app/issues/9")},
    ]);
    let id = new_id();
    let session = fixture.create(&id, &inputs).unwrap();
    let recorded = header(&session);
    assert_eq!(
        fs::read_to_string(cwd(&session).join("app/README")).unwrap(),
        "one\n"
    );
    for (index, number) in [(1, 7), (2, 9)] {
        let input = &recorded.inputs[index];
        assert_eq!(
            input.github_issue,
            format!("{web}/team/app/issues/{number}")
        );
        assert_eq!(input.repository, "");
        let issue: Value = serde_json::from_slice(
            &fs::read(cwd(&session).join(&input.name).join(ISSUE_FILE)).unwrap(),
        )
        .unwrap();
        assert_eq!(issue["source"], "github_issue");
        assert_eq!(issue["url"], input.github_issue);
        assert_eq!(issue["issue"]["html_url"], input.github_issue);
        assert_eq!(issue["issue"]["number"], number);
        assert_eq!(issue["comments"][0]["body"], format!("Comment on {number}"));
        assert_eq!(issue["complete"], number == 7);
        assert!(issue.get("viewer").is_none());
        assert!(issue["issue"].get("actions").is_none());
        assert_eq!(
            fixture
                .manager
                .destroy_volume(&input.volume)
                .unwrap_err()
                .code,
            ErrorCode::Conflict,
            "a recorded capture must remain available"
        );
    }
    assert_ne!(recorded.inputs[1].volume, recorded.inputs[2].volume);
    assert_eq!(
        http.count("GET", "/user"),
        1,
        "one credential for the batch"
    );
    assert_eq!(http.count("GET", "/repos/team/app"), 0);
    let upstream_reads = http.world.lock().unwrap().seen.len();
    http.world.lock().unwrap().extra = json!({"offline":true});
    fs::remove_file(settings).unwrap();
    let retry = fixture.create(&id, &inputs).unwrap();
    assert_eq!(header(&retry), recorded);
    assert_eq!(http.world.lock().unwrap().seen.len(), upstream_reads);

    fixture.close(&retry);
    fixture.manager.delete(&id).unwrap();
    for input in recorded.inputs.iter().skip(1) {
        fixture.manager.destroy_volume(&input.volume).unwrap();
    }
}

#[test]
fn refuses_wrong_origin_or_unlisted_github_issues_before_any_upstream_read() {
    let fixture = Fixture::new();
    let http = Http::start(route);
    configure(&fixture, &http, "https://git.example.test:8443");
    let address = "https://git.example.test:8443/team/app/issues/7";
    for (input, code) in [
        (
            json!({"name":"issue","github_issue":"https://git.example.test/team/app/issues/7"}),
            ErrorCode::Invalid,
        ),
        (
            json!({"name":"issue","github_issue":"https://git.example.test:8443/team/other/issues/7"}),
            ErrorCode::Forbidden,
        ),
        (
            json!({"name":"issue","github_issue":"https://user@git.example.test:8443/team/app/issues/7"}),
            ErrorCode::Invalid,
        ),
        (
            json!({"name":"issue","github_issue":format!("{address}?a=1")}),
            ErrorCode::Invalid,
        ),
        (
            json!({"name":"issue","github_issue":address,"volume":"ab"}),
            ErrorCode::Invalid,
        ),
        (
            json!({"name":"issue","github_issue":address,"path":"issue.json"}),
            ErrorCode::Invalid,
        ),
    ] {
        let id = new_id();
        let error = fixture.create(&id, &json!([input])).err().unwrap();
        assert_eq!(error.code, code, "{error}");
        assert!(!fixture.manager.path(&id).exists());
    }
    assert_eq!(http.world.lock().unwrap().seen.len(), 0);
}

#[test]
fn refuses_a_pull_or_echoed_credential_as_a_github_issue() {
    let fixture = Fixture::new();
    let http = Http::start(route);
    configure(&fixture, &http, &http.url);
    let inputs = json!([{"name":"issue","github_issue":format!("{}/team/app/issues/7", http.url)}]);
    for (response, code) in [
        (json!({"pull":true}), ErrorCode::NotFound),
        (json!({"echo":true}), ErrorCode::SourceUnavailable),
    ] {
        let id = new_id();
        http.world.lock().unwrap().extra = response;
        let error = fixture.create(&id, &inputs).err().unwrap();
        assert_eq!(error.code, code, "{error}");
        assert!(!error.message.contains(TOKEN));
        assert!(!fixture.manager.path(&id).exists());
        assert_eq!(
            fixture.manager.list_volumes().unwrap(),
            [] as [ev_store::volume::Volume; 0]
        );
    }
}

#[test]
fn refuses_to_reuse_a_tampered_github_issue_capture() {
    let fixture = Fixture::new();
    let http = Http::start(route);
    configure(&fixture, &http, &http.url);
    let inputs = json!([{"name":"issue","github_issue":format!("{}/team/app/issues/7", http.url)}]);
    let session = fixture.create(&new_id(), &inputs).unwrap();
    let capture = fixture
        .manager
        .get_volume(&header(&session).inputs[0].volume)
        .unwrap();
    fs::write(capture.path.join(ISSUE_FILE), b"tampered").unwrap();
    let id = new_id();
    let error = fixture.create(&id, &inputs).err().unwrap();
    assert_eq!(error.code, ErrorCode::Conflict, "{error}");
    assert!(error.message.contains("integrity verification"));
    assert!(!fixture.manager.path(&id).exists());
}
