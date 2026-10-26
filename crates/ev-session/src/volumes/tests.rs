use super::*;
use crate::{Config, fs, new_id};
use std::os::unix::fs::PermissionsExt as _;

struct Fixture {
    root: PathBuf,
    manager: Manager,
    source: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("ev-volumes-{}", new_id()));
        fs::create_dir(&root).unwrap();
        let mut config = Config::new(root.join("sessions"));
        config.user_home = root.join("user");
        config.config_directory = root.join("config");
        config.provider = Arc::new(ev_provider::Factory {
            home: config.config_directory.clone(),
            codex_home: root.join("codex"),
            version: "test".into(),
            environment: BTreeMap::new(),
        });
        fs::create_dir_all(&config.config_directory).unwrap();
        let source = root.join("app");
        fs::create_dir(&source).unwrap();
        git(&source, &["init", "-q", "-b", "main"]);
        fs::write(source.join("README"), "one\n").unwrap();
        git(&source, &["add", "README"]);
        git(&source, &["commit", "-qm", "one"]);
        let settings = config.config_directory.join("settings.json");
        fs::write(
            &settings,
            serde_json::to_vec(
                &json!({"projects":{"app":{"repository":source,"base_branch":"main"}}}),
            )
            .unwrap(),
        )
        .unwrap();
        fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();
        Self {
            root,
            manager: Manager::open(config).unwrap(),
            source,
        }
    }

    fn create(&self, id: &str, inputs: &Value) -> Result<Arc<Session>> {
        self.manager.create_volumes(
            json!({"id":id,"inputs":inputs,"settings":{"provider":"codex","model":"test-model","permissions":"ask"}}),
            Vec::new(),
            false,
            &CancellationToken::new(),
            &|_| {},
        )
    }

    fn close(&self, session: &Session) {
        let id = text(&session.info(), "id").to_owned();
        self.manager.archive(&id, "client", false, false).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.manager.shutdown();
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn git(directory: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(directory)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .stdin(std::process::Stdio::null())
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn cwd(session: &Session) -> PathBuf {
    PathBuf::from(text(&lock(&session.inner).state.session, "cwd"))
}

fn header(session: &Session) -> SessionVolume {
    serde_json::from_value(lock(&session.inner).state.session["volume"].clone()).unwrap()
}

#[test]
fn invalid_project_destination_never_resolves_or_materializes_inputs() {
    let fixture = Fixture::new();
    let project = ev_protocol::WorkProject {
        archived: true,
        id: new_id(),
        name: "Archived".into(),
        description: None,
    };
    fixture
        .manager
        .work_projects()
        .unwrap()
        .put(project.clone(), None)
        .unwrap();
    assert!(!fixture.root.join("managed").exists());
    for destination in [new_id(), project.id] {
        let result = fixture.manager.create_volumes(
            json!({"id":new_id(),"project_id":destination,"inputs":[{"name":"app","resource":"app"}],"settings":{"provider":"codex","model":"test-model","permissions":"ask"}}),
            Vec::new(), false, &CancellationToken::new(), &|_| panic!("invalid placement must never provision"),
        );
        assert!(result.is_err());
        assert!(
            !fixture.root.join("managed").exists(),
            "invalid destination must refuse before invoking the input provisioner"
        );
        assert_eq!(fixture.manager.list().unwrap(), [] as [Value; 0]);
    }
}

#[test]
fn resource_preconditions_reject_retargeting_but_allow_recorded_retries() {
    let fixture = Fixture::new();
    let inputs = json!([{"name":"api","resource":"app","endpoint":fixture.source,"branch":"main"}]);
    let id = new_id();
    let session = fixture.create(&id, &inputs).unwrap();
    let changed = fixture.root.join("changed");
    fs::create_dir(&changed).unwrap();
    git(&changed, &["init", "-q", "-b", "main"]);
    fs::write(changed.join("README"), "other\n").unwrap();
    git(&changed, &["add", "README"]);
    git(&changed, &["commit", "-qm", "other"]);
    let catalog = Catalog::open(
        fixture
            .manager
            .config
            .config_directory
            .join("settings.json"),
    )
    .unwrap();
    let previous = catalog.get("app").unwrap();
    catalog
        .put(
            "app",
            Definition {
                repository: changed.to_string_lossy().into_owned(),
                base_branch: "main".into(),
            },
            Some(previous),
        )
        .unwrap();
    assert!(Arc::ptr_eq(
        &session,
        &fixture.create(&id, &inputs).unwrap()
    ));
    let error = fixture.create(&new_id(), &inputs).err().unwrap();
    assert!(error.to_string().contains("changed"), "{error}");
    let mut branch = inputs;
    branch[0]["endpoint"] = json!(changed);
    branch[0]["branch"] = json!("release");
    let error = fixture.create(&new_id(), &branch).err().unwrap();
    assert!(error.to_string().contains("changed"), "{error}");
}

#[test]
fn sessions_from_one_version_share_its_volume_and_write_independently() {
    let fixture = Fixture::new();
    let (a, b) = (new_id(), new_id());
    let one = fixture
        .create(&a, &json!([{"name":"api","resource":"app"}]))
        .unwrap();
    let two = fixture
        .create(&b, &json!([{"name":"api","resource":"app"}]))
        .unwrap();
    assert!(lock(&one.inner).state.runnable());
    let commit = header(&one).inputs[0].commit.clone();
    assert_eq!(header(&two).inputs[0].commit, commit);

    let api = cwd(&one).join("api");
    assert_eq!(fs::read_to_string(api.join("README")).unwrap(), "one\n");
    assert_eq!(
        git(&api, &["rev-parse", "--abbrev-ref", "HEAD"]),
        format!("ev/task/{a}")
    );
    assert_eq!(git(&api, &["status", "--porcelain"]), "");
    fs::write(api.join("README"), "edited\n").unwrap();
    fs::write(cwd(&one).join("notes.md"), "scratch\n").unwrap();
    assert_eq!(
        fs::read_to_string(cwd(&two).join("api/README")).unwrap(),
        "one\n"
    );

    // one version volume plus one volume per session.
    let volumes = fixture.manager.list_volumes().unwrap();
    assert_eq!(volumes.len(), 3);
    assert_eq!(
        volumes
            .iter()
            .filter(|v| v.labels.get("commit") == Some(&commit))
            .count(),
        1
    );

    // a retry after the source advanced keeps the recorded commit and edits.
    fs::write(fixture.source.join("README"), "two\n").unwrap();
    git(&fixture.source, &["commit", "-qam", "two"]);
    let again = fixture
        .create(&a, &json!([{"name":"api","resource":"app"}]))
        .unwrap();
    assert!(Arc::ptr_eq(&again, &one));
    assert_eq!(header(&again).inputs[0].commit, commit);
    assert_eq!(fs::read_to_string(api.join("README")).unwrap(), "edited\n");
    assert_eq!(fixture.manager.list_volumes().unwrap().len(), 3);
    assert!(
        fixture
            .create(&a, &json!([{"name":"web","resource":"app"}]))
            .is_err()
    );

    // a new session sees the new commit; a pinned one sees the old.
    let newer = fixture
        .create(&new_id(), &json!([{"name":".","resource":"app"}]))
        .unwrap();
    assert_eq!(
        fs::read_to_string(cwd(&newer).join("README")).unwrap(),
        "two\n"
    );
    assert_eq!(
        lock(&newer.inner).state.session["repository"],
        ev_store::project::normalize_repository(fixture.source.to_str().unwrap())
    );
    assert_eq!(
        header(&newer).inputs[0].endpoint,
        fixture.source.to_str().unwrap()
    );
    let pinned = fixture
        .create(
            &new_id(),
            &json!([{"name":"api","resource":"app","commit":commit}]),
        )
        .unwrap();
    assert_eq!(
        fs::read_to_string(cwd(&pinned).join("api/README")).unwrap(),
        "one\n"
    );
}

#[test]
fn outputs_become_inputs_once_their_session_closes() {
    let fixture = Fixture::new();
    let producer = fixture
        .create(&new_id(), &json!([{"name":"api","resource":"app"}]))
        .unwrap();
    fs::create_dir(cwd(&producer).join("report")).unwrap();
    fs::write(cwd(&producer).join("report/findings.md"), "found\n").unwrap();
    let volume = header(&producer).handle;

    let input = json!([{"name":"previous","volume":volume,"path":"report"},{"name":"api","resource":"app"}]);
    let Err(error) = fixture.create(&new_id(), &input) else {
        panic!("a running session's volume is not an input");
    };
    assert!(error.to_string().contains("close session"), "{error}");

    fixture.close(&producer);
    let id = new_id();
    let missing = json!([{"name":"previous","volume":volume,"path":"missing"}]);
    assert!(fixture.create(&id, &missing).is_err());
    assert!(!fixture.manager.path(&id).exists());
    let consumer = fixture.create(&new_id(), &input).unwrap();
    assert_eq!(
        fs::read_to_string(cwd(&consumer).join("previous/findings.md")).unwrap(),
        "found\n"
    );
    assert!(cwd(&consumer).join("api/README").is_file());
    assert!(!cwd(&consumer).join("previous/api").exists());

    // the output stays after close; export and import carry it elsewhere.
    let mut archive = Vec::new();
    fixture
        .manager
        .export_volume(&volume, &mut archive)
        .unwrap();
    let imported = fixture
        .manager
        .import_volume(&"f".repeat(32), BTreeMap::new(), archive.as_slice())
        .unwrap();
    assert_eq!(
        fs::read_to_string(imported.path.join("report/findings.md")).unwrap(),
        "found\n"
    );
}

#[test]
fn invalid_requests_record_nothing() {
    let fixture = Fixture::new();
    for inputs in [
        json!([{"name":"api","resource":"missing"}]),
        json!([{"name":"api","resource":"app","commit":"0".repeat(40)}]),
        json!([{"name":"api","volume":"a".repeat(32)}]),
        json!([{"name":"api"}]),
        json!([{"name":"api","resource":"app","endpoint":"/elsewhere"}]),
        json!([{"name":"../up","resource":"app"}]),
        json!([{"name":"a","resource":"app"},{"name":"a","resource":"app"}]),
    ] {
        let id = new_id();
        assert!(fixture.create(&id, &inputs).is_err(), "{inputs}");
        assert!(!fixture.manager.path(&id).exists(), "{inputs}");
    }
    // only the version volume pulled before the bad names were rejected.
    assert!(
        fixture
            .manager
            .list_volumes()
            .unwrap()
            .iter()
            .all(|v| v.labels.contains_key("commit"))
    );
}

#[test]
fn a_session_volume_lives_and_dies_with_its_session() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create(&id, &json!([])).unwrap();
    let volume = header(&session).handle;
    assert!(cwd(&session).is_dir());
    let error = fixture.manager.destroy_volume(&volume).unwrap_err();
    assert!(error.to_string().contains("delete session"), "{error}");
    fixture.close(&session);
    drop(session);
    fixture.manager.delete(&id).unwrap();
    assert!(fixture.manager.get_volume(&volume).is_err());
    let version = fixture
        .create(&new_id(), &json!([{"name":"api","resource":"app"}]))
        .unwrap();
    let cache = fixture
        .manager
        .list_volumes()
        .unwrap()
        .into_iter()
        .find(|v| v.labels.contains_key("commit"))
        .unwrap();
    // version volumes are caches: removing one leaves sessions intact.
    fixture.manager.destroy_volume(&cache.handle).unwrap();
    assert!(cwd(&version).join("api/README").is_file());
}

#[test]
fn forks_share_the_source_volume_and_keep_it_from_deletion() {
    let fixture = Fixture::new();
    let id = new_id();
    let source = fixture
        .create(&id, &json!([{"name":"api","resource":"app"}]))
        .unwrap();
    let boundary = {
        let mut owner = lock(&source.inner);
        let input = new_id();
        for (kind, key, payload) in [
            (
                "input",
                "input",
                json!({"id":input,"text":"question","mode":"queue"}),
            ),
            ("turn.start", "turn_start", json!({"id":"turn"})),
            (
                "message",
                "message",
                json!({"role":"user","text":"question","input":input}),
            ),
            (
                "message",
                "message",
                json!({"role":"assistant","text":"answer"}),
            ),
        ] {
            source
                .append(&mut owner, kind, key, payload, AppendClass::Normal)
                .unwrap();
        }
        let boundary = owner.state.last_seq;
        source
            .append(
                &mut owner,
                "turn.end",
                "turn_end",
                json!({"id":"turn","status":"done"}),
                AppendClass::Normal,
            )
            .unwrap();
        boundary
    };
    let target = new_id();
    // no fork may start writing while a copy or export reads the volume.
    let reader = fixture
        .manager
        .volume_store()
        .unwrap()
        .reader(&header(&source).handle)
        .unwrap();
    let Err(error) = fixture.manager.fork(&id, &target, boundary) else {
        panic!("a fork started during a read");
    };
    assert_eq!(error.code, ErrorCode::Conflict, "{error}");
    drop(reader);
    let fork = fixture.manager.fork(&id, &target, boundary).unwrap();
    let forked = lock(&fork.inner).state.session.clone();
    assert!(forked["volume"].is_null());
    assert_eq!(PathBuf::from(text(&forked, "cwd")), cwd(&source));
    assert!(lock(&fork.inner).state.runnable());

    fixture.close(&source);
    let volume = header(&source).handle;
    drop(source);
    // the fork still writes there, so the volume is not yet an output.
    let error = fixture
        .manager
        .export_volume(&volume, std::io::sink())
        .unwrap_err();
    assert!(error.to_string().contains("works in"), "{error}");
    let error = fixture.manager.delete(&id).unwrap_err();
    assert!(error.to_string().contains("dependent"), "{error}");
    fixture.close(&fork);
    drop(fork);
    fixture.manager.delete(&target).unwrap();
    fixture.manager.delete(&id).unwrap();
    assert!(
        fixture
            .manager
            .list_volumes()
            .unwrap()
            .iter()
            .all(|v| !v.labels.contains_key("session"))
    );
}

#[test]
fn directory_copies_leave_out_what_git_ignores() {
    let fixture = Fixture::new();
    let checkout = &std::env::temp_dir().join(format!("ev-ignored-{}", new_id()));
    fs::create_dir(checkout).unwrap();
    git(checkout, &["init", "-q", "-b", "main"]);
    fs::write(checkout.join("README"), "one\n").unwrap();
    git(checkout, &["add", "README"]);
    git(checkout, &["commit", "-qm", "one"]);
    fs::write(checkout.join(".gitignore"), "target/\n*.log\n").unwrap();
    fs::create_dir_all(checkout.join("target/debug")).unwrap();
    fs::write(checkout.join("target/debug/ev"), "build output").unwrap();
    fs::write(checkout.join("trace.log"), "noise").unwrap();
    fs::write(checkout.join("new.rs"), "untracked work").unwrap();
    let session = fixture
        .create(&new_id(), &json!([{"name":".","directory":checkout}]))
        .unwrap();
    let copy = cwd(&session);
    assert!(copy.join(".git/HEAD").is_file());
    assert!(copy.join(".gitignore").is_file());
    assert_eq!(
        fs::read_to_string(copy.join("new.rs")).unwrap(),
        "untracked work"
    );
    assert!(!copy.join("target").exists());
    assert!(!copy.join("trace.log").exists());
    assert_eq!(
        git(&copy, &["status", "--porcelain"]),
        "?? .gitignore\n?? new.rs".trim()
    );
    fixture.close(&session);
    fs::remove_dir_all(checkout).unwrap();
}

#[test]
fn organizational_project_is_part_of_the_volume_request_identity() {
    let fixture = Fixture::new();
    let catalog = fixture.manager.work_projects().unwrap();
    let project = ev_protocol::WorkProject {
        archived: false,
        id: new_id(),
        name: "work".into(),
        description: None,
    };
    catalog.put(project.clone(), None).unwrap();
    let id = new_id();
    let plain = fixture.create(&id, &json!([])).unwrap();
    assert_eq!(
        header(&plain).request_hash,
        hash_json(&json!({"id":id,"inputs":[],"pod":null,"project_id":null})).unwrap()
    );
    let mut request = json!({"id":new_id(),"inputs":[],"project_id":project.id,"settings":{"provider":"codex","model":"test-model","permissions":"ask"}});
    let create = |request| {
        fixture.manager.create_volumes(
            request,
            Vec::new(),
            false,
            &CancellationToken::new(),
            &|_| {},
        )
    };
    let session = create(request.clone()).unwrap();
    assert_eq!(session.info()["project_id"], project.id);
    let events = session.events();
    assert_eq!(
        crate::lifecycle::validate_history(&events).unwrap().session["project_id"],
        project.id
    );
    request["project_id"] = json!(new_id());
    assert!(create(request.clone()).is_err());
    request["project_id"] = json!(project.id);
    catalog.remove(&project).unwrap();
    assert!(Arc::ptr_eq(&session, &create(request.clone()).unwrap()));
    request.as_object_mut().unwrap().remove("project_id");
    assert!(create(request).is_err());
}
