use chrono::Utc;
use ev_store::{
    instructions,
    notify::{Action, Center, Notification, from_session},
    routine::{RunResult, Store},
};
use serde_json::json;
use std::{fs, path::Path};

fn private_temp() -> std::io::Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt;
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
}
#[test]
fn instruction_sources_are_global_then_ancestors_and_exclude_home() {
    let directory = private_temp().unwrap();
    let home = directory.path().join("home");
    let config = directory.path().join("config");
    let cwd = home.join("project/nested");
    fs::create_dir_all(&cwd).unwrap();
    fs::create_dir_all(&config).unwrap();
    fs::write(home.join("AGENTS.md"), "home excluded").unwrap();
    fs::write(config.join("AGENTS.md"), "global").unwrap();
    fs::write(home.join("project/AGENTS.md"), "project").unwrap();
    fs::write(cwd.join("AGENTS.md"), "local").unwrap();
    let discovered = instructions::discover(&cwd, &home, &config).unwrap();
    assert_eq!(
        discovered
            .instruction_sources
            .iter()
            .map(|source| source.text.as_str())
            .collect::<Vec<_>>(),
        vec!["global", "project", "local"]
    );
    assert!(!discovered.instructions.contains("home excluded"));
}
#[test]
fn managed_instructions_confine_symlinks_and_never_read_state_ancestors() {
    use std::os::unix::fs::symlink;
    let directory = private_temp().unwrap();
    let workspace = directory.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    fs::write(directory.path().join("AGENTS.md"), "state must not leak").unwrap();
    fs::write(directory.path().join("external"), "outside must not leak").unwrap();
    symlink(
        directory.path().join("external"),
        workspace.join("AGENTS.md"),
    )
    .unwrap();
    assert_eq!(
        instructions::discover_managed(&workspace, Path::new(""))
            .unwrap()
            .instructions,
        ""
    );
    fs::remove_file(workspace.join("AGENTS.md")).unwrap();
    fs::write(workspace.join("inside"), "inside instructions").unwrap();
    symlink("inside", workspace.join("AGENTS.md")).unwrap();
    assert_eq!(
        instructions::discover_managed(&workspace, Path::new(""))
            .unwrap()
            .instruction_sources[0]
            .text,
        "inside instructions"
    );
}
#[test]
fn oversized_instructions_are_skipped() {
    let directory = private_temp().unwrap();
    let path = directory.path();
    fs::write(path.join("AGENTS.md"), vec![b'a'; (64 << 10) + 1]).unwrap();
    for (name, discovered) in [
        (
            "discover",
            instructions::discover(path, path.parent().unwrap(), Path::new("")),
        ),
        (
            "discover_managed",
            instructions::discover_managed(path, Path::new("")),
        ),
    ] {
        let discovered = discovered.unwrap();
        assert_eq!(discovered.instruction_sources.len(), 1, "{name}");
        let skipped = &discovered.instruction_sources[0];
        assert!(skipped.path.ends_with("AGENTS.md"), "{name}");
        assert!(skipped.text.starts_with("[skipped: "), "{name}");
        // the model reads the warning, not the file.
        let warning = format!("Skipped instruction file {}", skipped.path);
        assert!(discovered.instructions.contains(&warning), "{name}");
        assert!(!discovered.instructions.contains("aaaa"), "{name}");
    }
}
#[test]
fn instructions_past_the_total_bound_warn_and_keep_their_order() {
    let directory = private_temp().unwrap();
    let home = directory.path().join("home");
    let mut cwd = home.clone();
    let mut files = 0;
    // five near the per-file limit overflow the total at the fifth.
    for name in ["a", "b", "c", "d", "e", "f"] {
        cwd = cwd.join(name);
        fs::create_dir_all(&cwd).unwrap();
        fs::write(cwd.join("AGENTS.md"), name.repeat(60 << 10)).unwrap();
        files += 1;
    }
    fs::write(cwd.join("AGENTS.md"), "leaf").unwrap();
    let discovered = instructions::discover(&cwd, &home, Path::new("")).unwrap();
    let sources = &discovered.instruction_sources;
    assert_eq!(sources.len(), files);
    assert!(sources[3].text.starts_with('d'));
    assert!(sources[4].text.starts_with("[skipped: "));
    assert!(discovered.instructions.contains(&sources[4].path));
    // the small leaf still fits, in the order of the ancestors.
    assert_eq!(sources[5].text, "leaf");
    assert!(discovered.instructions.ends_with("leaf"));
}
#[test]
fn routine_results_are_durable_and_reject_path_escape() {
    let directory = private_temp().unwrap();
    let store = Store::new(directory.path());
    assert!(store.get("../escape", "session").is_err());
    store
        .put(RunResult {
            routine: "label".into(),
            target: "a".repeat(32),
            marker: "m1".into(),
            time: Utc::now().fixed_offset(),
            data: json!({"title":"test"}),
            error: String::new(),
        })
        .unwrap();
    let changed = store.changes("label", Some(0)).unwrap();
    assert_eq!(changed, (1, Some(["a".repeat(32)].into())));
    let reopened = Store::new(directory.path());
    assert_eq!(
        reopened
            .get("label", &"a".repeat(32))
            .unwrap()
            .unwrap()
            .data["title"],
        "test"
    );
}
#[test]
fn routine_changes_name_their_targets_until_forgotten() {
    let directory = private_temp().unwrap();
    let store = Store::new(directory.path());
    let put = |routine: &str, target: &str| {
        store
            .put(RunResult {
                routine: routine.into(),
                target: target.into(),
                time: Utc::now().fixed_offset(),
                ..RunResult::default()
            })
            .unwrap();
    };
    assert_eq!(store.changes("jev", None).unwrap(), (0, None));
    assert_eq!(store.changes("jev", Some(0)).unwrap(), (0, Some([].into())));
    put("jev", "a");
    put("jev", "b");
    put("jev", "a");
    // other routines' writes neither count nor push these out.
    for _ in 0..300 {
        put("label", "a");
    }
    let names = |names: &[&str]| Some(names.iter().map(|n| (*n).to_owned()).collect());
    assert_eq!(
        store.changes("jev", Some(1)).unwrap(),
        (3, names(&["a", "b"]))
    );
    assert_eq!(store.changes("jev", Some(3)).unwrap(), (3, names(&[])));
    for _ in 0..256 {
        put("jev", "c");
    }
    assert_eq!(store.changes("jev", Some(3)).unwrap(), (259, names(&["c"])));
    // the write after count 2 is forgotten.
    assert_eq!(store.changes("jev", Some(2)).unwrap(), (259, None));
}
#[test]
fn primed_routine_results_match_reading_each() {
    let directory = private_temp().unwrap();
    let result = |target: &str| RunResult {
        routine: "jev".into(),
        target: target.into(),
        marker: "m1".into(),
        time: Utc::now().fixed_offset(),
        data: json!({"verdict":"verified"}),
        error: String::new(),
    };
    let store = Store::new(directory.path());
    // no directory yet: every target has none.
    store.prime("jev", ["a", "b"]).unwrap();
    assert!(store.get("jev", "a").unwrap().is_none());
    store.put(result("b")).unwrap();
    assert_eq!(store.get("jev", "b").unwrap().unwrap().marker, "m1");
    let reopened = Store::new(directory.path());
    reopened.prime("jev", ["a", "b", "c", "../x"]).unwrap();
    assert!(reopened.get("jev", "a").unwrap().is_none());
    assert_eq!(reopened.get("jev", "b").unwrap().unwrap().marker, "m1");
    assert!(reopened.get("jev", "../x").is_err());
    reopened.put(result("c")).unwrap();
    assert_eq!(reopened.get("jev", "c").unwrap().unwrap().marker, "m1");
    assert!(reopened.prime("..", ["a"]).is_err());
}
fn notification(state: &str) -> Notification {
    Notification {
        state: state.into(),
        kind: "failed".into(),
        level: "important".into(),
        title: "Failure".into(),
        actions: vec![Action {
            effect: "retry".into(),
            ..Action::default()
        }],
        ..Notification::default()
    }
}
#[test]
fn dismissals_survive_restart_and_new_state_raises_again() {
    let directory = private_temp().unwrap();
    let path = directory.path().join("notifications.json");
    {
        let center = Center::open(&path).unwrap();
        center
            .set("session/test", Some(notification("first")))
            .unwrap();
        center.mark_read(&[], true).unwrap();
        assert!(center.get("session/test").unwrap().unwrap().read);
        center.dismiss("session/test").unwrap();
    }
    let center = Center::open(path).unwrap();
    center
        .set("session/test", Some(notification("first")))
        .unwrap();
    assert_eq!(
        center.list().unwrap().notifications,
        [] as [ev_store::notify::Notification; 0]
    );
    center
        .set("session/test", Some(notification("second")))
        .unwrap();
    assert!(!center.get("session/test").unwrap().unwrap().read);
}
#[test]
fn notifications_keep_snapshot_and_change_delivery_in_order() {
    let directory = private_temp().unwrap();
    let center = Center::open(directory.path().join("notifications.json")).unwrap();
    center
        .set("session/test", Some(notification("first")))
        .unwrap();
    let sub = center.subscribe().unwrap();
    assert_eq!(sub.snapshot.notifications.len(), 1);
    center.mark_read(&[], true).unwrap();
    let frame = sub.receiver.recv().unwrap();
    assert_eq!(frame.kind, "upsert");
    let notification = frame.notification.unwrap();
    assert!(notification.read);
    assert_eq!(frame.version, notification.version);
    assert_eq!(frame.version, sub.snapshot.version + 1);
    // marking read again, or an unknown id, changes and sends nothing.
    let version = center.list().unwrap().version;
    center.mark_read(&[], true).unwrap();
    center
        .mark_read(&["session/test".into(), "x".into()], false)
        .unwrap();
    assert_eq!(center.list().unwrap().version, version);
    assert!(sub.receiver.try_recv().is_err());
    center.dismiss("session/test").unwrap();
    let frame = sub.receiver.recv().unwrap();
    assert_eq!(frame.kind, "remove");
    assert!(frame.version > sub.snapshot.version);
}
#[test]
fn notification_projection_preserves_questions_and_stays_quiet_for_watchers() {
    let session = json!({"id":"s","status":"question","title":"test","question":{"id":"q","call_id":"call","questions":[{"question":"Which?","options":[{"title":"a"},{"title":"b","recommended":true}]}]}});
    let projected = from_session(&session, None, None).unwrap();
    assert_eq!(projected.question.unwrap()["call_id"], "call");
    assert_eq!(projected.actions.len(), 2);
    assert!(projected.actions[1].primary);
    assert!(from_session(&json!({"id":"s","status":"idle","watchers":1,"goal":null,"ended":{"turn":"t","status":"done"}}),None,None).is_none());
    let goal=from_session(&json!({"id":"s","status":"idle","goal":{"id":"g","status":"paused","objective":"ship parser","used":2,"reason":"needs input"}}),None,None).unwrap();
    assert_eq!(goal.kind, "goal");
    assert_eq!(goal.actions[0].effect, "resume_goal");
}

#[test]
fn inherited_turns_stay_quiet_even_after_a_duplicate_was_saved() {
    let directory = private_temp().unwrap();
    let path = directory.path().join("notifications.json");
    let mut session = json!({"id":"fork","status":"idle","ended":{"turn":"a","status":"done"}});
    // reproduce a notification saved before the projection checked the
    // fork marker, then replay the actual summary after a restart.
    Center::open(&path)
        .unwrap()
        .refresh_session(&session, None)
        .unwrap();
    let center = Center::open(&path).unwrap();
    let slot = "session/fork";
    assert_eq!(center.get(slot).unwrap().unwrap().state, "ended:a");
    session["ended"]["inherited"] = json!(true);
    center.refresh_session(&session, None).unwrap();
    assert!(center.get(slot).unwrap().is_none());
    assert!(from_session(&session, None, None).is_none());

    session["ended"] = json!({"turn":"b","status":"done"});
    center.refresh_session(&session, None).unwrap();
    let fresh = center.get(slot).unwrap().unwrap();
    assert_eq!(fresh.state, "ended:b");
    assert_eq!(fresh.kind, "finished");
}

#[test]
fn review_regression_settled_sessions_drop_persisted_approval_notifications() {
    let previous = Notification {
        kind: "approval".into(),
        ..notification("approval:a")
    };
    for session in [
        json!({"id":"s", "status":"running", "ended":{"turn":"t"}}),
        json!({"id":"s", "status":"idle", "parent":"p", "ended":{"turn":"t"}}),
        json!({"id":"s", "status":"idle"}),
    ] {
        assert!(
            from_session(&session, None, Some(&previous)).is_none(),
            "{session}"
        );
    }
}
