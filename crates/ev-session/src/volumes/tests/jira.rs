use super::*;
use crate::github::tests::{Fixture as Http, Reply, Request as HttpRequest, World};

const TOKEN: &str = "jira-fixture-secret";
const AUTH: &str = "Basic Zml4dHVyZUBleGFtcGxlLmNvbTpqaXJhLWZpeHR1cmUtc2VjcmV0";

fn route(world: &mut World, request: &HttpRequest, _: &str) -> Reply {
    if request.method != "GET"
        || request.path != "/rest/api/3/issue/PAY-123"
        || request.authorization.as_deref() != Some(AUTH)
        || request.query.get("fields").map(String::as_str)
            != Some("summary,description,labels,status,issuetype")
        || request.query.get("updateHistory").map(String::as_str) != Some("false")
    {
        return Reply::Text(400, TOKEN.into());
    }
    Reply::Json(
        200,
        json!({"key":"PAY-123","fields":{
            "summary": world.extra.get("summary").and_then(Value::as_str).unwrap_or("Fixture ticket"),
            "description": {"type":"doc","version":1,"content":[{"type":"paragraph","content":[{"type":"text","text":"Own description"}]}]},
            "labels": world.extra.get("labels").cloned().unwrap_or_else(|| json!(["zeta","alpha"])),
            "status":{"name":"To Do"}, "issuetype":{"name":"Story"},
            "parent":{"key":"PAY-1"}, "subtasks":[{"key":"PAY-124"}],
            "issuelinks":[{"key":"PAY-2"}], "comment":{"body":"forbidden comment"},
            "attachment":[{"filename":"secret.txt"}], "unrequested":TOKEN
        }}),
    )
}

fn configure(fixture: &Fixture, http: &Http) -> PathBuf {
    let settings = fixture.manager.config.config_directory.join("jira.json");
    ev_store::fs::replace(
        &settings,
        &serde_json::to_vec(&json!({
            "site":http.url,"email":"fixture@example.com","token":TOKEN
        }))
        .unwrap(),
    )
    .unwrap();
    settings
}

fn inputs(http: &Http) -> Value {
    json!([{"name":"ticket","jira":format!("{}/browse/PAY-123", http.url)}])
}

#[test]
fn captures_only_owned_fields_and_hashes_content_not_label_order() {
    let fixture = Fixture::new();
    let http = Http::start(route);
    configure(&fixture, &http);
    let inputs = inputs(&http);
    let id = new_id();
    let first = fixture.create(&id, &inputs).unwrap();
    let first_capture = header(&first).inputs.remove(0);
    let ticket = cwd(&first).join("ticket");
    assert_eq!(fs::read_dir(&ticket).unwrap().count(), 1);
    let bytes = fs::read(ticket.join("issue.json")).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap(),
        json!({
            "url":first_capture.jira,"key":"PAY-123","summary":"Fixture ticket",
            "description":"Own description","labels":["alpha","zeta"],"status":"To Do","type":"Story"
        })
    );
    assert!(
        !fs::read_to_string(fixture.manager.path(&id))
            .unwrap()
            .contains(TOKEN)
    );
    http.world.lock().unwrap().extra = json!({"labels":["alpha","zeta"]});
    let same = fixture.create(&new_id(), &inputs).unwrap();
    assert_eq!(header(&same).inputs[0].volume, first_capture.volume);
    http.world.lock().unwrap().extra["summary"] = json!("Changed content");
    let changed = fixture.create(&new_id(), &inputs).unwrap();
    assert_ne!(header(&changed).inputs[0].volume, first_capture.volume);
    assert_eq!(
        fixture
            .manager
            .list_volumes()
            .unwrap()
            .iter()
            .filter(|v| is_jira_capture(v))
            .count(),
        2
    );
    let retry = fixture.create(&id, &inputs).unwrap();
    assert_eq!(header(&retry).inputs[0].volume, first_capture.volume);
    assert_eq!(http.count("GET", "/rest/api/3/issue/PAY-123"), 3);
    assert_eq!(http.world.lock().unwrap().seen.len(), 3);
}

#[test]
fn refuses_wrong_origin_and_mixed_selectors_before_network_and_redacts_errors() {
    let fixture = Fixture::new();
    let http = Http::start(route);
    let other = Http::start(route);
    configure(&fixture, &http);
    for input in [
        inputs(&other)[0].clone(),
        json!({"name":"ticket","jira":format!("{}/browse/PAY-123?secret={TOKEN}", http.url)}),
        json!({"name":"ticket","jira":inputs(&http)[0]["jira"],"volume":"a".repeat(64)}),
        json!({"name":"ticket","jira":inputs(&http)[0]["jira"],"path":"issue.json"}),
    ] {
        let id = new_id();
        let error = fixture.create(&id, &json!([input])).err().unwrap();
        assert_eq!(error.code, ErrorCode::Invalid, "{error}");
        assert!(!error.message.contains(TOKEN));
        assert!(!fixture.manager.path(&id).exists());
    }
    assert_eq!(http.world.lock().unwrap().seen.as_slice(), &[]);
    assert_eq!(other.world.lock().unwrap().seen.as_slice(), &[]);
    http.world.lock().unwrap().extra = json!({"summary":TOKEN});
    let error = fixture.create(&new_id(), &inputs(&http)).err().unwrap();
    assert!(!error.message.contains(TOKEN));
    assert_eq!(fixture.manager.list_volumes().unwrap().as_slice(), &[]);
    assert_eq!(http.count("GET", "/rest/api/3/issue/PAY-123"), 1);
}

#[test]
fn recorded_mixed_inputs_survive_restart_offline_and_keep_capture_live() {
    let mut fixture = Fixture::new();
    let http = Http::start(route);
    let settings_path = configure(&fixture, &http);
    let inputs = json!([
        {"name":"app","repository":fixture.source,"branch":"main"},
        inputs(&http)[0]
    ]);
    let id = new_id();
    let request: Request = serde_json::from_value(json!({"id":id,"inputs":inputs})).unwrap();
    let resolved = fixture
        .manager
        .resolve_inputs(&request.inputs, &CancellationToken::new())
        .unwrap();
    let capture = resolved[1].volume.clone();
    let handle = Volumes::new_handle().unwrap();
    let path = fixture.manager.volume_store().unwrap().path(&handle);
    let settings = fixture.manager.project_settings(&request.settings).unwrap();
    let volume = SessionVolume {
        handle,
        request_hash: request.identity_hash(false).unwrap(),
        inputs: resolved,
    };
    // Leave the session where an interruption after admission would.
    fixture
        .manager
        .create_raw(
            json!({"id":id,"cwd":path,"settings":settings,"volume":volume}),
            Vec::new(),
        )
        .unwrap();
    assert!(!path.exists());
    assert_eq!(
        fixture.manager.destroy_volume(&capture).unwrap_err().code,
        ErrorCode::Conflict
    );
    fs::remove_file(settings_path).unwrap();
    drop(http);
    let mut config = (*fixture.manager.config).clone();
    config.bugs = None;
    fixture.manager.shutdown().unwrap();
    fixture.manager = Manager::open(config).unwrap();
    assert_eq!(
        fixture.manager.destroy_volume(&capture).unwrap_err().code,
        ErrorCode::Conflict
    );
    let session = fixture.create(&id, &inputs).unwrap();
    assert_eq!(header(&session), volume);
    assert_eq!(
        fs::read_to_string(path.join("app/README")).unwrap(),
        "one\n"
    );
    assert!(path.join("ticket/issue.json").exists());
    fixture.close(&session);
    fixture.manager.delete(&id).unwrap();
    fixture.manager.destroy_volume(&capture).unwrap();
}
