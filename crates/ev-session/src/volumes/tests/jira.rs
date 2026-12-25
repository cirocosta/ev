use super::*;
use crate::github::tests::{Fixture as Http, Reply, Request as HttpRequest, World};

const TOKEN: &str = "jira-fixture-secret";
const AUTH: &str = "Basic Zml4dHVyZUBleGFtcGxlLmNvbTpqaXJhLWZpeHR1cmUtc2VjcmV0";

fn route(world: &mut World, request: &HttpRequest, _: &str) -> Reply {
    if request.method != "GET"
        || request.path != "/rest/api/3/issue/PAY-123"
        || request.authorization.as_deref() != Some(AUTH)
        || request.query.get("fields").map(String::as_str)
            != Some("summary,description,labels,status,issuetype,issuelinks,attachment,subtasks")
        || request.query.get("updateHistory").map(String::as_str) != Some("false")
    {
        return Reply::Text(400, TOKEN.into());
    }
    match world.extra["response"].as_str() {
        Some("rate limited") => return Reply::Text(429, TOKEN.into()),
        Some("unusable") => return Reply::Text(200, TOKEN.into()),
        _ => {}
    }
    let mut issue: Value = serde_json::from_str(include_str!("fixtures/jira-issue.json")).unwrap();
    for field in ["summary", "labels", "attachment", "issuelinks", "subtasks"] {
        if let Some(value) = world.extra.get(field) {
            issue["fields"][field] = value.clone();
        }
    }
    Reply::Json(200, issue)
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
fn missing_and_invalid_jira_settings_refuse_before_admission() {
    let fixture = Fixture::new();
    let http = Http::start(route);
    let id = new_id();
    let inputs = inputs(&http);
    let error = fixture.create(&id, &inputs).err().unwrap();
    assert_eq!(error.code, ErrorCode::Invalid);
    assert!(error.message.contains("Jira is not configured"));
    assert!(!fixture.manager.path(&id).exists());

    let settings = configure(&fixture, &http);
    ev_store::fs::replace(&settings, b"not JSON").unwrap();
    let error = fixture.create(&id, &inputs).err().unwrap();
    assert_eq!(error.code, ErrorCode::Invalid);
    assert!(error.message.contains("check the server's jira.json"));
    assert!(!fixture.manager.path(&id).exists());
    assert_eq!(http.world.lock().unwrap().seen.as_slice(), &[]);

    configure(&fixture, &http);
    fixture.create(&id, &inputs).unwrap();
}

#[test]
fn transient_jira_responses_are_retryable_before_admission() {
    let fixture = Fixture::new();
    let http = Http::start(route);
    configure(&fixture, &http);
    let inputs = inputs(&http);
    let id = new_id();
    for (response, message) in [
        (
            "rate limited",
            "Jira is rate limiting reads; try again later",
        ),
        ("unusable", "Jira did not return a usable response"),
    ] {
        http.world.lock().unwrap().extra = json!({"response": response});
        let error = fixture.create(&id, &inputs).err().unwrap();
        assert_eq!(error.code.as_str(), "source_unavailable");
        assert_eq!(error.message, message);
        assert!(!fixture.manager.path(&id).exists());
    }
    http.world.lock().unwrap().extra = Value::Null;
    fixture.create(&id, &inputs).unwrap();
    assert!(fixture.manager.path(&id).exists());
    assert_eq!(http.count("GET", "/rest/api/3/issue/PAY-123"), 3);
}

#[test]
fn captures_projected_references_and_hashes_content_not_label_order() {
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
            "description":"Own description","labels":["alpha","zeta"],"status":"To Do","type":"Story",
            "linked_issues":[{"key":"PAY-2","relationship":"blocks"},
                             {"key":"OPS-7","relationship":"is blocked by"}],
            "attachments":[{"id":"10100","filename":"sample.txt","size":12,"mime_type":"text/plain"}],
            "subtasks":["PAY-124"]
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
    http.world.lock().unwrap().extra["subtasks"] = json!([{"key":"PAY-125"}]);
    let changed = fixture.create(&new_id(), &inputs).unwrap();
    assert_ne!(header(&changed).inputs[0].volume, first_capture.volume);
    assert_eq!(
        fixture
            .manager
            .list_volumes()
            .unwrap()
            .iter()
            .filter(|v| IssueSource::for_volume(v) == Some(IssueSource::Jira))
            .count(),
        2
    );
    let retry = fixture.create(&id, &inputs).unwrap();
    assert_eq!(header(&retry).inputs[0].volume, first_capture.volume);
    assert_eq!(http.count("GET", "/rest/api/3/issue/PAY-123"), 3);
    assert_eq!(http.world.lock().unwrap().seen.len(), 3);
}

#[test]
fn rejects_unusable_references_before_publishing() {
    let fixture = Fixture::new();
    let http = Http::start(route);
    configure(&fixture, &http);
    for fields in [
        json!({"subtasks":[{"key":"not an issue key"}]}),
        json!({"attachment":[{"id":"10100","filename":TOKEN,"size":12,"mimeType":"text/plain"}]}),
    ] {
        http.world.lock().unwrap().extra = fields;
        let id = new_id();
        let error = fixture.create(&id, &inputs(&http)).err().unwrap();
        assert_eq!(error.code.as_str(), "source_unavailable");
        assert!(!error.message.contains(TOKEN));
        assert!(!fixture.manager.path(&id).exists());
        assert_eq!(fixture.manager.list_volumes().unwrap().as_slice(), &[]);
    }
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
        json!({"name":"ticket","jira":format!("{}/browse/PAY-123#", http.url)}),
        json!({"name":"ticket","jira":format!("{}/browse/PAY-123/", http.url)}),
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
fn refuses_to_reuse_a_capture_with_invalid_files() {
    let fixture = Fixture::new();
    let http = Http::start(route);
    configure(&fixture, &http);
    let inputs = inputs(&http);
    let session = fixture.create(&new_id(), &inputs).unwrap();
    let handle = &header(&session).inputs[0].volume;
    let data = fixture.manager.get_volume(handle).unwrap().path;
    let issue = data.join(ISSUE_FILE);
    let bytes = fs::read(&issue).unwrap();
    let refuses_reuse = || {
        let id = new_id();
        let error = fixture.create(&id, &inputs).err().unwrap();
        assert_eq!(error.code, ErrorCode::Conflict, "{error}");
        assert!(error.message.contains("integrity verification"));
        assert!(!fixture.manager.path(&id).exists());
    };

    let extra = data.join("extra.txt");
    fs::write(&extra, b"unexpected file").unwrap();
    refuses_reuse();
    fs::remove_file(extra).unwrap();
    fs::remove_file(&issue).unwrap();
    refuses_reuse();
    fs::create_dir(&issue).unwrap();
    refuses_reuse();
    fs::remove_dir(&issue).unwrap();
    fs::File::create(&issue)
        .unwrap()
        .set_len(super::super::capture::MAX_ISSUE_CAPTURE + 1)
        .unwrap();
    refuses_reuse();
    fs::write(&issue, b"{}\n").unwrap();
    refuses_reuse();
    fs::write(&issue, &bytes).unwrap();
    let retry = fixture.create(&new_id(), &inputs).unwrap();
    assert_eq!(&header(&retry).inputs[0].volume, handle);
    assert_eq!(
        fs::read(cwd(&retry).join("ticket").join(ISSUE_FILE)).unwrap(),
        bytes
    );
}

#[test]
fn jira_retirement_replay_allows_creates_and_rechecks_capture_references() {
    let mut fixture = Fixture::new();
    let http = Http::start(route);
    configure(&fixture, &http);
    let inputs = inputs(&http);
    let input: VolumeInput = serde_json::from_value(inputs[0].clone()).unwrap();
    let capture = fixture
        .manager
        .resolve_jira(
            &input,
            &fixture.manager.volume_store().unwrap(),
            &CancellationToken::new(),
        )
        .unwrap();
    let handle = &capture.volume;
    let path = fixture.manager.get_volume(handle).unwrap().path;
    let settings = || crate::Settings {
        provider: "codex".into(),
        model: "test-model".into(),
        permissions: "ask".into(),
        ..Default::default()
    };
    let worker = new_id();
    let session = fixture
        .manager
        .create(
            &worker,
            path.to_str().unwrap(),
            Vec::new(),
            settings(),
            None,
        )
        .unwrap();
    fixture.close(&session);
    drop(session);
    let mut config = (*fixture.manager.config).clone();
    config.bugs = None;
    fixture.manager.shutdown().unwrap();
    std::fs::remove_file(config.directory.join(crate::catalog::CACHE_FILE_NAME)).unwrap();
    fixture.manager = Manager::open(config).unwrap();
    assert!(fixture.manager.with_links(&worker, |_, _| ()).is_none());

    let manager = &fixture.manager;
    let dependent = new_id();
    std::thread::scope(|scope| {
        let (entered, scanning) = std::sync::mpsc::channel();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let remove = scope.spawn(move || {
            super::super::BEFORE_WORKING_REPLAY.set(Some(Box::new(move || {
                entered.send(()).unwrap();
                let _ = held.recv();
            })));
            manager.destroy_volume(handle)
        });
        scanning.recv_timeout(Duration::from_secs(10)).unwrap();
        let (finished, created) = std::sync::mpsc::channel();
        let dependent = &dependent;
        let fixture = &fixture;
        let inputs = &inputs;
        scope.spawn(move || {
            let result = manager.create(
                &new_id(),
                fixture.source.to_str().unwrap(),
                Vec::new(),
                settings(),
                None,
            );
            if finished.send(result.map(|_| ())).is_ok() {
                let _ = finished.send(fixture.create(dependent, inputs).map(|_| ()));
            }
        });
        // Keep the scan held until the unrelated create reports completion.
        // Release even on a timeout, so the old implementation can unwind.
        let result = created.recv_timeout(Duration::from_secs(5));
        let admitted = if matches!(result, Ok(Ok(()))) {
            Some(created.recv_timeout(Duration::from_secs(10)))
        } else {
            None
        };
        drop(release);
        result
            .expect("unrelated create blocked by journal replay")
            .unwrap();
        admitted
            .unwrap()
            .expect("Jira admission blocked by journal replay")
            .unwrap();
        let error = remove.join().unwrap().unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict, "{error}");
        assert!(error.message.contains(dependent), "{error}");
        assert!(
            error.message.contains("retains this Jira capture"),
            "{error}"
        );
    });
    assert!(path.is_dir());
    fixture.close(&manager.get(&dependent).unwrap());
    manager.delete(&dependent).unwrap();
    manager.destroy_volume(handle).unwrap();
}

#[test]
fn jira_retirement_does_not_wait_for_a_store_reader() {
    let fixture = Fixture::new();
    let http = Http::start(route);
    configure(&fixture, &http);
    let volumes = fixture.manager.volume_store().unwrap();
    let input: VolumeInput = serde_json::from_value(inputs(&http)[0].clone()).unwrap();
    let capture = fixture
        .manager
        .resolve_jira(&input, &volumes, &CancellationToken::new())
        .unwrap();
    let reader = volumes.reader(&capture.volume).unwrap();
    let start = std::time::Instant::now();
    let error = fixture.manager.destroy_volume(&capture.volume).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict, "{error}");
    assert!(start.elapsed() < Duration::from_millis(1500));
    assert!(reader.volume().path.exists());
    drop(reader);
    fixture.manager.destroy_volume(&capture.volume).unwrap();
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
        .resolve_inputs(&request.inputs, &CancellationToken::new(), &|_| {})
        .unwrap();
    let capture = resolved[1].volume.clone();
    let handle = Volumes::new_handle().unwrap();
    let path = fixture.manager.volume_store().unwrap().path(&handle);
    let settings = fixture.manager.project_settings(&request.settings).unwrap();
    let volume = SessionVolume {
        handle,
        request_hash: request.identity_hash(false).unwrap(),
        requested: Vec::new(),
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
    let issue = fixture
        .manager
        .get_volume(&capture)
        .unwrap()
        .path
        .join(ISSUE_FILE);
    let bytes = fs::read(&issue).unwrap();
    fs::write(&issue, b"{}\n").unwrap();
    let error = fixture.create(&id, &inputs).err().unwrap();
    assert_eq!(error.code, ErrorCode::Unavailable, "{error}");
    assert!(error.message.contains("integrity verification"));
    assert!(
        !path.exists(),
        "failed composition must not publish partial files"
    );
    fs::write(&issue, &bytes).unwrap();
    let session = fixture.create(&id, &inputs).unwrap();
    assert_eq!(header(&session), volume);
    assert_eq!(
        fs::read_to_string(path.join("app/README")).unwrap(),
        "one\n"
    );
    assert_eq!(
        fs::read(path.join("ticket").join(ISSUE_FILE)).unwrap(),
        bytes
    );
    fixture.close(&session);
    fixture.manager.delete(&id).unwrap();
    fixture.manager.destroy_volume(&capture).unwrap();
}

#[test]
fn a_session_recorded_before_its_capture_retains_it() {
    let fixture = Fixture::new();
    let http = Http::start(route);
    configure(&fixture, &http);
    let id = new_id();
    let request = json!({"id":id,"inputs":inputs(&http),
        "settings":{"provider":"codex","model":"test-model","permissions":"ask"}});
    let session = fixture
        .manager
        .create_volumes_early(
            request,
            Vec::new(),
            false,
            &CancellationToken::new(),
            &|_| {},
            &|_| {},
        )
        .unwrap();
    let recorded = lock(&session.inner).journal.records(0).next().unwrap();
    assert_eq!(recorded["session"]["volume"]["inputs"], json!([]));
    let capture = header(&session).inputs[0].volume.clone();
    let refused = |fixture: &Fixture| {
        let error = fixture.manager.destroy_volume(&capture).unwrap_err();
        assert!(error.message.contains("retains this Jira"), "{error}");
    };
    refused(&fixture);
    fixture.close(&session);
    refused(&fixture);
}

#[test]
fn a_session_whose_sources_failed_holds_no_other_capture() {
    let fixture = Fixture::new();
    let http = Http::start(route);
    configure(&fixture, &http);
    let input: VolumeInput = serde_json::from_value(inputs(&http)[0].clone()).unwrap();
    let store = fixture.manager.volume_store().unwrap();
    let cancel = CancellationToken::new();
    let unused = fixture.manager.resolve_jira(&input, &store, &cancel);
    let unused = unused.unwrap().volume;
    let mut sources = inputs(&http);
    sources.as_array_mut().unwrap().push(json!({
        "path":"app","git":{"repository":fixture.source,"base_branch":"missing"}}));
    let request = json!({"id":new_id(),"inputs":sources,
        "settings":{"provider":"codex","model":"test-model","permissions":"ask"}});
    let failed =
        fixture
            .manager
            .create_volumes_early(request, Vec::new(), false, &cancel, &|_| {}, &|_| {});
    assert!(failed.is_err());
    fixture.manager.destroy_volume(&unused).unwrap();
}
