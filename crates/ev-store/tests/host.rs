use chrono::{Duration, Utc};
use ev_store::{
    instructions,
    notify::{Action, Center, Notification, from_session},
    routine::{self, Job, Jobs, RunResult, Schedule, Store, Trigger},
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
    fs::write(
        directory.path().join("AGENTS.md"),
        vec![b'a'; (64 << 10) + 1],
    )
    .unwrap();
    assert!(
        instructions::discover(
            directory.path(),
            directory.path().parent().unwrap(),
            Path::new("")
        )
        .unwrap()
        .instruction_sources
        .is_empty()
    );
}
#[test]
fn workflow_definitions_preserve_creation_and_reactivate_changes() {
    let directory = private_temp().unwrap();
    let path = directory.path().join("routines.json");
    let now = Utc::now().fixed_offset();
    let jobs = Jobs::open(&path).unwrap();
    let mut job = Job {
        id: "a".repeat(32),
        name: " test ".into(),
        prompt: " inspect project ".into(),
        cwd: directory.path().to_string_lossy().into(),
        schedule: Schedule {
            every: "30m".into(),
            ..Schedule::default()
        },
        enabled: true,
        ..Job::default()
    };
    job = jobs.put(job, now).unwrap();
    assert_eq!(job.name, "test");
    assert_eq!(job.created, Some(now));
    job.prompt = "inspect another aspect".into();
    job = jobs.put(job, now + Duration::minutes(1)).unwrap();
    assert_eq!(job.activated, Some(now));
    job.schedule.every = "1h".into();
    job = jobs.put(job, now + Duration::minutes(2)).unwrap();
    assert_eq!(job.activated, Some(now + Duration::minutes(2)));
    assert_eq!(job.created, Some(now));
    drop(jobs);
    let jobs = Jobs::open(path).unwrap();
    assert_eq!(jobs.get(&job.id).unwrap().unwrap().prompt, job.prompt);
    jobs.delete(&job.id).unwrap();
    assert!(jobs.list().unwrap().is_empty());
}
#[test]
fn schedules_handle_intervals_once_and_cron_day_or_rule() {
    let now = Utc::now().fixed_offset();
    let interval = Schedule {
        every: "1h30m".into(),
        ..Schedule::default()
    };
    assert_eq!(interval.next(now).unwrap(), now + Duration::minutes(90));
    assert!(
        Schedule {
            every: "4m59s".into(),
            ..Schedule::default()
        }
        .check()
        .is_err()
    );
    assert_eq!(
        Schedule {
            every: ".5h".into(),
            ..Schedule::default()
        }
        .next(now)
        .unwrap(),
        now + Duration::minutes(30)
    );
    let once = Schedule {
        at: Some(now + Duration::hours(1)),
        ..Schedule::default()
    };
    assert_eq!(once.next(now).unwrap(), now + Duration::hours(1));
    assert!(once.next(now + Duration::hours(1)).is_err());
    let cron = Schedule {
        cron: "0 9 1 * mon".into(),
        ..Schedule::default()
    };
    assert!(cron.check().is_ok());
    let next = cron.next(now).unwrap();
    assert!(next > now);
    assert!(
        Schedule {
            cron: "0 0 * * 8".into(),
            ..Schedule::default()
        }
        .check()
        .is_err()
    );
    assert!(
        Trigger {
            kind: "github".into(),
            repository: "owner/repo".into(),
            ..Trigger::default()
        }
        .check(&interval)
        .is_err()
    );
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
    assert_eq!(store.version().unwrap(), 1);
    let reopened = Store::new(directory.path());
    assert_eq!(
        reopened
            .get("label", &"a".repeat(32))
            .unwrap()
            .unwrap()
            .data["title"],
        "test"
    );
    assert_eq!(
        routine::execution_id("workflow", "version"),
        routine::execution_id("workflow", "version")
    );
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
    assert!(frame.notification.unwrap().read);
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
