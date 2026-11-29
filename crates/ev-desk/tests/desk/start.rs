//! Starting a session (`docs/ev-view/workspace.md`, "Open and create
//! sessions"): Home, the directory page, and the wait for the server,
//! through the window over a source that records what it is asked.

use crate::common;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use common::{Rig, calm};
use ev_client::VolumeSessionCreate;
use ev_desk::app::Setup;
use ev_desk::chrome::composer::Aim;
use ev_desk::mention::Mention;
use ev_host::{Event, Key, Modifiers, Scroll, ScrollUnit, code};
use ev_live::{
    Command, Create, DirectoryUpdate, Firehose, Params, RequestError, SessionKey, Source,
};

/// What the source was asked, and how it answers.
#[derive(Default)]
struct Ledger {
    created: Mutex<Vec<(String, Create)>>,
    volumes: Mutex<Vec<(String, VolumeSessionCreate)>>,
    sent: Mutex<Vec<(SessionKey, Command)>>,
    failures: Mutex<VecDeque<RequestError>>,
    hold: AtomicBool,
    /// Followed sessions go live, and are sent what `streams` records
    /// for them, instead of staying silent.
    live: AtomicBool,
    /// The events the server records from now on, by session id.
    streams: Arc<Mutex<std::collections::HashMap<String, Vec<ev_protocol::Event>>>>,
}

struct Starter(Arc<Ledger>);

impl Source for Starter {
    fn follow(
        &self,
        session: SessionKey,
        _after: u64,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<ev_live::Batch>,
    ) -> ev_live::BoxFuture<'static, ()> {
        if !self.0.live.load(Ordering::SeqCst) {
            return Box::pin(async move { cancel.cancelled().await });
        }
        let streams = Arc::clone(&self.0.streams);
        let id = session.id.to_string();
        Box::pin(async move {
            let live: ev_protocol::Event = serde_json::from_value(serde_json::json!({
                "seq": 0, "time": "2026-10-18T12:00:00+02:00", "type": "live",
                "live": {"status": {"activity": ""}, "controller": "", "text": ""}}))
            .expect("live");
            let signals = vec![
                ev_live::Signal::Connected,
                ev_live::Signal::Event(Box::new(live)),
            ];
            let _ = out.send(ev_live::Batch::now(signals)).await;
            loop {
                tokio::select! {
                    () = cancel.cancelled() => return,
                    () = tokio::time::sleep(std::time::Duration::from_millis(5)) => {}
                }
                let more = streams
                    .lock()
                    .expect("streams")
                    .get_mut(&id)
                    .map(std::mem::take)
                    .unwrap_or_default();
                if !more.is_empty() {
                    let signals = more
                        .into_iter()
                        .map(|e| ev_live::Signal::Event(Box::new(e)))
                        .collect();
                    let _ = out.send(ev_live::Batch::now(signals)).await;
                }
            }
        })
    }

    fn watch(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<DirectoryUpdate>,
    ) -> ev_live::BoxFuture<'static, ()> {
        Box::pin(async move {
            for machine in ["alpha", "beta"] {
                let _ = out
                    .send(DirectoryUpdate::Listing {
                        machine: machine.into(),
                        sessions: Vec::new(),
                    })
                    .await;
            }
            cancel.cancelled().await;
        })
    }

    fn request(
        &self,
        session: SessionKey,
        command: Command,
    ) -> ev_live::BoxFuture<'static, Result<(), RequestError>> {
        self.0.sent.lock().expect("sent").push((session, command));
        Box::pin(async { Ok(()) })
    }

    fn info(
        &self,
        machine: Arc<str>,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::Info, RequestError>> {
        Box::pin(async move {
            if &*machine != "beta" {
                return Err(RequestError::new("no defaults"));
            }
            serde_json::from_value(serde_json::json!({
                "api": 4, "name": &*machine,
                "defaults": {"model": "base-model", "effort": "medium", "permissions": "ask"}
            }))
            .map_err(|e| RequestError::new(&e.to_string()))
        })
    }

    fn models(
        &self,
        machine: Arc<str>,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::Models, RequestError>> {
        Box::pin(async move {
            if &*machine != "beta" {
                return Err(RequestError::new("no model catalog"));
            }
            Ok(ev_live::Models {
                providers: vec![ev_live::Provider {
                    name: "codex".into(),
                    models: vec!["test-model".into()],
                    ..Default::default()
                }],
                efforts: vec!["low".into(), "medium".into(), "high".into()],
                ..Default::default()
            })
        })
    }

    fn create_volume_session(
        &self,
        machine: Arc<str>,
        create: VolumeSessionCreate,
    ) -> ev_live::BoxFuture<'static, Result<SessionKey, RequestError>> {
        let id = create.id.as_str().into();
        self.0
            .volumes
            .lock()
            .unwrap()
            .push((machine.to_string(), create));
        let failure = self.0.failures.lock().unwrap().pop_front();
        Box::pin(async move {
            match failure {
                Some(error) => Err(error),
                None => Ok(SessionKey { machine, id }),
            }
        })
    }

    fn create_session(
        &self,
        machine: Arc<str>,
        create: Create,
    ) -> ev_live::BoxFuture<'static, Result<SessionKey, RequestError>> {
        let ledger = Arc::clone(&self.0);
        Box::pin(async move {
            while ledger.hold.load(Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
            let id = create.id.clone();
            ledger
                .created
                .lock()
                .expect("created")
                .push((machine.to_string(), create));
            match ledger.failures.lock().expect("failures").pop_front() {
                Some(error) => Err(error),
                None => Ok(SessionKey {
                    machine,
                    id: id.as_str().into(),
                }),
            }
        })
    }
}

fn rig() -> (Rig, Arc<Ledger>) {
    let ledger = Arc::new(Ledger::default());
    let mut setup = Setup::new(Arc::new(Starter(Arc::clone(&ledger))));
    setup.restored.sidebar_open = true;
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("both machines are known", |desk| {
        desk.sidebar().snapshot().machines.len() == 2
    });
    (rig, ledger)
}

fn cmd_shift(rig: &mut Rig, c: char, hardware: u16) {
    let key = Key::Char {
        typed: c.to_ascii_uppercase(),
        base: c,
    };
    rig.key(key, Modifiers::META | Modifiers::SHIFT, hardware);
}

fn created(ledger: &Ledger) -> Vec<(String, Create)> {
    ledger.created.lock().expect("created").clone()
}

fn page(rig: &mut Rig) -> Option<&'static str> {
    rig.desk().start_page()
}

#[test]
fn home_creates_nothing_until_a_message_is_sent_then_the_session_opens_with_it() {
    let (mut rig, ledger) = rig();
    // a window with nothing to open starts on Home, and so does Cmd-N
    assert_eq!(page(&mut rig), Some("home"));
    rig.cmd('n', code::N);
    assert_eq!(page(&mut rig), Some("home"));
    assert!(
        created(&ledger).is_empty(),
        "opening the page asks for nothing"
    );
    // the server takes its time: the page is the wait, and the message
    // typed now goes out when the session exists
    ledger.hold.store(true, Ordering::SeqCst);
    rig.type_text("  fix the build  ");
    rig.enter(false);
    assert_eq!(page(&mut rig), Some("starting"));
    assert!(
        rig.center_of("Starting a General session on alpha\u{2026}")
            .is_some()
    );
    ledger.hold.store(false, Ordering::SeqCst);
    rig.settle("the session opens", |desk| desk.active_key().is_some());
    let made = created(&ledger);
    assert_eq!(made.len(), 1);
    let (machine, create) = &made[0];
    assert_eq!(machine, "alpha", "no filter: the first machine");
    assert!(create.general && create.cwd.is_empty());
    assert_eq!(page(&mut rig), None);
    let key = rig.desk().active_key().cloned().expect("a tab");
    assert_eq!(&*key.id, create.id);
    rig.settle("the first message is sent", |_| {
        !ledger.sent.lock().expect("sent").is_empty()
    });
    let sent = ledger.sent.lock().expect("sent").clone();
    assert!(
        matches!(&sent[0], (k, Command::Submit { text, .. }) if *k == key && text == "fix the build"),
        "{sent:?}"
    );
}

const GIT: &str = "code=git:https://github.com/acme/app.git#main";
const PR: &str = "review=github-pr:https://github.com/acme/app/pull/42";
const JIRA: &str = "ticket=jira:https://acme.atlassian.net/browse/APP-42";

fn nothing_created(ledger: &Ledger) {
    assert_eq!(created(ledger), [] as [(String, Create); 0]);
    assert!(ledger.volumes.lock().unwrap().is_empty());
}

fn tab(rig: &mut Rig) {
    rig.key(Key::Tab, Modifiers::NONE, code::TAB);
}

fn focused_label(rig: &Rig) -> &str {
    let driver = rig.script.handler();
    let id = driver.focused_node_id().expect("focus");
    driver
        .geometry()
        .iter()
        .find(|n| n.id() == id)
        .expect("focused node")
        .label()
}

fn batch(rig: &mut Rig, disclosure: &str) {
    rig.click_label(disclosure);
    rig.click_label("Advanced");
    rig.click_label("Edit batch");
}

#[test]
fn sources_tab_in_folder_first_order_on_narrow_home_without_moving_the_message() {
    let (mut rig, ledger) = rig();
    rig.resize(640.0, Rig::window_size().1);
    let message = rig.rect_of("New session message").unwrap();
    assert!(rig.center_of("Folder name").is_none());
    rig.click_label("Add sources");
    assert_eq!(rig.rect_of("New session message"), Some(message));
    let mut last_y = f32::NEG_INFINITY;
    for label in [
        "Folder name",
        "Git repository",
        "Git URL",
        "Branch",
        "Add source",
    ] {
        assert_eq!(focused_label(&rig), label);
        let (x, y, w, h) = rig.rect_of(label).unwrap();
        assert!(x >= message.0 && x + w <= message.0 + message.2 + 0.5);
        assert!(y > last_y && y + h <= message.1, "{label}: {y}");
        last_y = y;
        match label {
            "Folder name" => rig.type_text("code"),
            "Git URL" => rig.type_text("https://github.com/acme/app.git"),
            "Branch" => rig.type_text("main"),
            _ => {}
        }
        if label != "Add source" {
            tab(&mut rig);
        }
    }
    rig.enter(false);
    assert!(rig.center_of("Sources (1)").is_some());
    assert!(rig.center_of("Edit code").is_some());
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.center_of("Folder name").is_none());
    assert!(focused_label(&rig).starts_with("Send a message"));
    assert_eq!(rig.rect_of("New session message"), Some(message));
    cmd_shift(&mut rig, 'n', code::N);
    assert_eq!(page(&mut rig), Some("directory"));
    rig.cmd('n', code::N);
    rig.click_label("Sources (1)");
    rig.click_label("Remove code");
    assert!(rig.center_of("Add sources").is_some());
    assert_eq!(rig.desk().start_message(), Some(""));
    nothing_created(&ledger);
}

#[test]
fn source_type_menu_closes_when_tab_leaves_the_options() {
    let (mut rig, _) = rig();
    rig.click_label("Add sources");
    tab(&mut rig);
    rig.enter(false);
    assert!(rig.center_of("Jira ticket").is_some());
    for _ in 0..16 {
        if rig.center_of("Jira ticket").is_none() {
            return;
        }
        tab(&mut rig);
    }
    panic!("the source type menu stayed open after focus left");
}

#[test]
fn a_local_git_path_with_spaces_can_be_renamed_in_the_form() {
    let (mut rig, ledger) = rig();
    batch(&mut rig, "Add sources");
    rig.type_text("code=git:/work/My Repo#main");
    rig.click_label("Apply batch");
    rig.click_label("Edit code");
    rig.cmd('a', code::A);
    rig.type_text("renamed");
    rig.click_label("Save source");
    assert!(rig.center_of("Edit renamed").is_some());
    nothing_created(&ledger);
}

#[test]
fn source_form_adds_edits_and_removes_in_order() {
    let (mut rig, ledger) = rig();
    rig.click_label("Add sources");
    rig.click_label("Advanced");
    let commit = "0123456789abcdef0123456789abcdef01234567";
    let commit_field = rig
        .script
        .handler()
        .geometry()
        .iter()
        .find(|n| n.role() == ev_ui::Role::TextField && n.label() == "Git commit (optional)")
        .unwrap()
        .rect();
    rig.click(commit_field.x + 5.0, commit_field.y + commit_field.h / 2.0);
    rig.type_text(commit);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.click_label("Add sources");
    rig.type_text("code");
    tab(&mut rig);
    tab(&mut rig);
    rig.type_text("https://github.com/acme/app.git");
    rig.enter(false);
    assert_eq!(focused_label(&rig), "Branch");
    assert!(
        rig.center_of("Enter a Git branch without spaces or #.")
            .is_some()
    );
    rig.type_text("main");
    rig.click_label("Add source");

    rig.type_text("review");
    tab(&mut rig);
    rig.enter(false);
    rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
    rig.enter(false);
    tab(&mut rig);
    assert_eq!(focused_label(&rig), "Pull request URL");
    assert!(rig.center_of("Branch").is_none());
    rig.type_text("https://github.com/acme/app/pull/42");
    rig.click_label("Add source");

    rig.type_text("ticket");
    rig.click_label("Git repository");
    rig.click_label("Jira ticket");
    tab(&mut rig);
    assert_eq!(focused_label(&rig), "Jira ticket URL");
    rig.type_text("https://acme.atlassian.net/browse/APP-42");
    rig.enter(false);
    assert!(rig.center_of("Sources (3)").is_some());

    rig.click_label("Edit review");
    rig.cmd('a', code::A);
    rig.type_text("code");
    rig.click_label("Save source");
    assert!(
        rig.center_of("Line 2: duplicate source name code.")
            .is_some()
    );
    rig.cmd('a', code::A);
    rig.type_text("pr");
    rig.click_label("Save source");
    rig.click_label("Remove ticket");
    nothing_created(&ledger);

    rig.click_label("Start");
    rig.settle("the copied inputs were sent", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    let sent = ledger.volumes.lock().unwrap();
    assert_eq!(
        sent[0].1.inputs,
        [
            ev_protocol::VolumeInput::parse(&format!("{GIT}#{commit}")).unwrap(),
            ev_protocol::VolumeInput::parse(&PR.replacen("review=", "pr=", 1)).unwrap(),
        ]
    );
}

#[test]
fn hidden_invalid_batch_blocks_fresh_start_and_cancel_restores_accepted_sources() {
    let (mut rig, ledger) = rig();
    batch(&mut rig, "Add sources");
    rig.type_text(GIT);
    rig.key(Key::Enter, Modifiers::META, code::RETURN);
    rig.click_label("Sources (1)");
    batch(&mut rig, "Sources (1)");
    rig.cmd('a', code::A);
    rig.type_text("not a source");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    cmd_shift(&mut rig, 'n', code::N);
    rig.cmd('n', code::N);
    assert!(rig.center_of("Unapplied source edit").is_some());
    rig.type_text("keep these words");
    rig.enter(false);
    assert!(
        rig.center_of("Apply or cancel the source edit before starting.")
            .is_some()
    );
    rig.click_label("Apply batch");
    assert!(rig.center_of("Line 1: use NAME=SOURCE.").is_some());
    rig.click_label("Cancel");
    assert!(rig.center_of("Edit code").is_some());
    assert_eq!(rig.desk().start_message(), Some("keep these words"));
    nothing_created(&ledger);
}

#[test]
fn sources_refuse_directory_collisions_and_bad_locators_locally() {
    let (mut rig, ledger) = rig();
    rig.desk()
        .stage_home(&[], vec![Mention::Directory("/work".into())], "hello");
    rig.nudge();
    batch(&mut rig, "Add sources");
    rig.type_text(GIT);
    rig.click_label("Apply batch");
    let conflict = "Remove the in-place directory or clear Sources before starting.";
    assert!(rig.center_of(conflict).is_some());
    rig.click_label("Add sources");
    rig.click_label("Start");
    assert!(
        rig.center_of("Apply or cancel the source edit before starting.")
            .is_some()
    );
    nothing_created(&ledger);

    rig.desk()
        .stage_home(&[], vec![Mention::Repository("acme/app".into())], "hello");
    rig.nudge();
    batch(&mut rig, "Add sources");
    rig.type_text("\napp=jira:https://acme.atlassian.net/browse/APP-42");
    rig.click_label("Apply batch");
    assert!(
        rig.center_of("Line 2: duplicate source name app.")
            .is_some()
    );
    rig.cmd('a', code::A);
    rig.type_text("ticket=git:https://user:secret@example.com/repo");
    rig.click_label("Apply batch");
    assert!(
        rig.center_of("Line 1: expected git:ENDPOINT#BRANCH[#COMMIT].")
            .is_some()
    );
    assert_eq!(rig.desk().start_message(), Some("hello"));
    nothing_created(&ledger);
}

#[test]
fn stage_checks_pull_request_shape_without_requiring_a_specific_host() {
    let (mut rig, ledger) = rig();
    batch(&mut rig, "Add sources");
    rig.type_text("review=github-pr:https://github.example/acme/app/issues/42");
    rig.click_label("Apply batch");
    assert!(
        rig.center_of("Line 1: expected github-pr:https://HOST/OWNER/REPO/pull/NUMBER.")
            .is_some()
    );
    rig.cmd('a', code::A);
    rig.type_text("review=github-pr:https://github.example/acme/app/pull/42/files?diff=split#top");
    rig.click_label("Apply batch");
    assert!(rig.center_of("Apply batch").is_none());
    nothing_created(&ledger);
}

#[test]
fn uncertain_start_can_only_retry_the_original_request_after_edits_and_filter_changes() {
    let (mut rig, ledger) = rig();
    batch(&mut rig, "Add sources");
    rig.type_text(GIT);
    rig.click_label("Apply batch");
    ledger
        .failures
        .lock()
        .unwrap()
        .push_back(RequestError::Uncertain("connection dropped".into()));
    rig.click_label("Start");
    rig.settle("the lost answer is visible", |desk| {
        desk.start_failure()
            .is_some_and(|why| why.starts_with("The answer was lost"))
    });
    batch(&mut rig, "Sources (1)");
    rig.cmd('a', code::A);
    rig.type_text(JIRA);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.center_of("Unapplied source edit").is_some());
    rig.click_label("New session message");
    rig.type_text("updated message");
    rig.click_label("All machines");
    rig.click_label("beta");
    assert!(rig.center_of("Start").is_none());
    rig.click_label("Retry");
    rig.settle("the original session opens", |desk| {
        desk.active_key().is_some()
    });
    assert_eq!(created(&ledger), [] as [(String, Create); 0]);
    let volumes = ledger.volumes.lock().unwrap();
    assert_eq!(volumes.len(), 2);
    assert_eq!(volumes[0], volumes[1]);
    assert_eq!(volumes[0].0, "alpha");
    assert_eq!(
        volumes[0].1.inputs,
        [ev_protocol::VolumeInput::parse(GIT).unwrap()]
    );
}

#[test]
fn source_only_start_opens_without_sending_a_message() {
    let (mut rig, ledger) = rig();
    batch(&mut rig, "Add sources");
    rig.type_text(JIRA);
    rig.click_label("Apply batch");
    nothing_created(&ledger);
    rig.click_label("Start");
    rig.settle("the source-only session opens", |desk| {
        desk.active_key().is_some()
    });
    assert_eq!(created(&ledger), [] as [(String, Create); 0]);
    let volumes = ledger.volumes.lock().unwrap();
    assert_eq!(volumes.len(), 1);
    assert_eq!(
        volumes[0].1.inputs,
        [ev_protocol::VolumeInput::parse(JIRA).unwrap()]
    );
    assert!(ledger.sent.lock().unwrap().is_empty());
    drop(volumes);
    rig.cmd('n', code::N);
    assert!(rig.center_of("Add sources").is_some());
}

#[test]
fn sources_send_ordered_settings_and_retry_the_frozen_request_before_first_message() {
    let (mut rig, ledger) = rig();
    let project = "project-1";
    rig.desk().stage_home(
        &[(project, "Project")],
        vec![
            Mention::Machine("beta".into()),
            Mention::Project {
                id: project.into(),
                name: "Project".into(),
            },
        ],
        "",
    );
    rig.nudge();
    rig.type_text("@repo:acme/app#topic");
    rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    assert_eq!(rig.desk().start_message(), Some(""));
    batch(&mut rig, "Add sources");
    rig.type_text(&format!("{GIT}\n{PR}\n{JIRA}"));
    rig.click_label("Apply batch");
    nothing_created(&ledger);
    rig.settle("beta settings are loaded", |desk| desk.start_lists_in());
    rig.click_label("base-model");
    rig.click_label("test-model");
    rig.click_label("medium");
    rig.click_label("high");
    rig.click_label("Permissions: ask");
    rig.click_label("read-only");
    ledger
        .failures
        .lock()
        .unwrap()
        .push_back(RequestError::new("prepare failed"));
    rig.click_label("New session message");
    rig.type_text("first message");
    assert_eq!(rig.desk().start_message(), Some("first message"));
    rig.enter(false);
    rig.settle("the failure is visible", |desk| {
        desk.start_failure().is_some()
    });
    assert_eq!(rig.desk().start_message(), Some("first message"));
    assert!(ledger.sent.lock().unwrap().is_empty());
    rig.click_label("Sources (3)");
    rig.click_label("Sources (3)");
    rig.click_label("Retry");
    rig.settle("first message after preparation", |_| {
        !ledger.sent.lock().unwrap().is_empty()
    });
    assert_eq!(created(&ledger), [] as [(String, Create); 0]);
    let volumes = ledger.volumes.lock().unwrap();
    assert_eq!(volumes.len(), 2);
    assert_eq!(
        volumes[0], volumes[1],
        "retry must be exact, including ID and machine"
    );
    let (machine, request) = &volumes[0];
    assert_eq!(machine, "beta");
    assert_eq!(request.project_id.as_deref(), Some(project));
    assert_eq!(
        request.settings,
        ev_protocol::Settings {
            provider: "codex".into(),
            model: "test-model".into(),
            effort: "high".into(),
            permissions: "read-only".into(),
        }
    );
    assert!(request.pod.is_none());
    assert_eq!(
        request.inputs,
        [
            "app=git:https://github.com/acme/app.git#topic",
            GIT,
            PR,
            JIRA
        ]
        .map(|line| ev_protocol::VolumeInput::parse(line).unwrap())
    );
    let sent = ledger.sent.lock().unwrap();
    assert!(matches!(&sent[..], [(key, Command::Submit { text, .. })]
        if &*key.machine == "beta" && *key.id == request.id && text == "first message"));
}

#[test]
fn home_auto_submits_an_indented_bang_as_the_first_message() {
    let (mut rig, ledger) = rig();
    let draft = " !pwd";
    rig.type_text(draft);
    rig.enter(false);
    rig.settle("the indented message is sent", |_| {
        !ledger.sent.lock().expect("sent").is_empty()
    });
    let key = rig.desk().active_key().cloned().expect("a tab");
    let sent = ledger.sent.lock().expect("sent");
    assert!(
        matches!(&sent[..], [(k, Command::Submit { text, .. })] if *k == key && text == draft),
        "{sent:?}"
    );
}

#[test]
fn home_handoff_of_a_shell_draft_requires_a_fresh_enter_in_the_session() {
    let (mut rig, ledger) = rig();
    let draft = "!pwd  ";
    rig.type_text(draft);
    rig.enter(false);
    rig.settle("the session composer presents shell mode", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.field.text() == draft)
    });
    assert!(rig.center_of("Shell mode").is_some());
    assert!(ledger.sent.lock().expect("sent").is_empty());
    assert!(!rig.desk().feed().expect("feed").composer.sending());

    rig.cmd('l', code::L);
    rig.enter(false);
    rig.settle("the explicit shell command is sent", |_| {
        !ledger.sent.lock().expect("sent").is_empty()
    });
    let key = rig.desk().active_key().cloned().expect("a tab");
    let sent = ledger.sent.lock().expect("sent");
    assert!(
        matches!(&sent[..], [(k, Command::Shell { command, .. })] if *k == key && command == "pwd  "),
        "{sent:?}"
    );
}

#[test]
fn a_refusal_shows_its_words_and_a_retry_asks_again_under_the_same_id() {
    let (mut rig, ledger) = rig();
    let why = format!(
        "{}Free space on the server and retry.",
        "The provider could not prepare the workspace. ".repeat(35)
    );
    let failure = format!("Could not start the session: {why}");
    ledger
        .failures
        .lock()
        .unwrap()
        .push_back(RequestError::new(&why));
    rig.resize(640.0, 400.0);
    rig.type_text("hello");
    let before = rig.rect_of("New session message").expect("draft");
    rig.enter(false);
    rig.settle("the refusal is the page's state", |desk| {
        desk.start_failure() == Some(failure.as_str())
    });
    rig.pump();
    let failed = rig.rect_of("New session message").expect("retained draft");
    assert_eq!(before, failed, "wrapped feedback moved the field");
    let feedback = |rig: &Rig| {
        let node = rig
            .script
            .handler()
            .geometry()
            .iter()
            .find(|node| node.label() == failure)
            .expect("full provider recovery message");
        (node.rect(), node.clip())
    };
    let (label, clip) = feedback(&rig);
    assert!(
        label.h > clip.h && clip.h > 0.0 && clip.y + clip.h <= failed.1,
        "long recovery message scrolls above the field: {label:?} {clip:?}"
    );
    let point = (clip.x + clip.w / 2.0, clip.y + clip.h - 1.0);
    let scroll = |rig: &mut Rig, delta| {
        rig.send(Event::Scroll(
            Scroll::new((0.0, delta), ScrollUnit::Pixels).with_position(point),
        ));
        rig.pump();
    };
    scroll(&mut rig, -10000.0);
    let (end, clip) = feedback(&rig);
    assert!(
        end.y < label.y && end.y + end.h <= clip.y + clip.h + 0.5,
        "scroll to the recovery instructions: {end:?} {clip:?}"
    );
    assert_eq!(rig.rect_of("New session message"), Some(before));
    scroll(&mut rig, 10000.0);
    rig.click_label("Retry");
    rig.settle("the session opens", |desk| desk.active_key().is_some());
    let made = created(&ledger);
    assert_eq!(made.len(), 2, "one request, asked twice");
    assert_eq!(made[0].1.id, made[1].1.id, "a retry keeps the id");
}

#[test]
fn the_directory_page_checks_the_path_picks_the_machine_and_starts_there() {
    let (mut rig, ledger) = rig();
    cmd_shift(&mut rig, 'n', code::N);
    assert_eq!(page(&mut rig), Some("directory"));
    rig.click_label("beta");
    rig.type_text("relative/path");
    rig.click_label("Start in directory");
    assert!(
        rig.center_of(ev_desk::start_words::BAD_PATH).is_some(),
        "the old wording"
    );
    assert!(created(&ledger).is_empty(), "nothing was sent");
    // a corrected path clears the complaint and starts the session
    rig.type_text("x");
    assert!(rig.center_of(ev_desk::start_words::BAD_PATH).is_none());
    rig.click_label("Clear");
    rig.type_text("~/work/repo");
    rig.click_label("Start in directory");
    rig.settle("the session opens", |desk| desk.active_key().is_some());
    let made = created(&ledger);
    assert_eq!(made.len(), 1);
    assert_eq!(made[0].0, "beta");
    assert_eq!(made[0].1.cwd, "~/work/repo");
    assert!(!made[0].1.general);
    assert_eq!(
        rig.desk().active_key().map(|k| k.machine.to_string()),
        Some("beta".to_owned())
    );
}

#[test]
fn start_without_a_project_asks_for_a_general_session_and_escape_leaves_a_page() {
    let (mut rig, ledger) = rig();
    // New in the sidebar's header is Home
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.click_label("New");
    assert_eq!(page(&mut rig), Some("home"));
    // More > New in directory... is the directory page
    rig.click_label("More");
    rig.click_label("New in directory\u{2026}");
    assert_eq!(page(&mut rig), Some("directory"));
    rig.click_label("Start without a project");
    rig.settle("the session opens", |desk| desk.active_key().is_some());
    let made = created(&ledger);
    assert_eq!(made.len(), 1);
    assert!(made[0].1.general && made[0].1.cwd.is_empty());
    // a page over an open conversation, and Escape back to it
    let key = rig.desk().active_key().cloned().expect("a tab");
    rig.cmd('n', code::N);
    assert_eq!(page(&mut rig), Some("home"));
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert_eq!(page(&mut rig), None);
    assert_eq!(rig.desk().active_key(), Some(&key));
}

#[test]
fn a_directory_session_being_prepared_owns_its_composer_notice() {
    let (mut rig, ledger) = rig();
    ledger.hold.store(true, Ordering::SeqCst);
    rig.desk().open_directory_page();
    rig.nudge();
    rig.click_label("Start without a project");
    rig.until_shown("New session message");
    let input = rig.rect_of("New session message").expect("first message");
    let message = "Session setup is taking longer than expected.";
    rig.desk().notify(message.into());
    rig.nudge();
    rig.until_shown(message);
    let notice = rig
        .script
        .handler()
        .geometry()
        .iter()
        .find(|node| node.label() == message)
        .expect("timed notice");
    let rect = notice.rect();
    assert!(
        !notice.in_float() && rect.y + rect.h <= input.1,
        "notice belongs above the first message"
    );
    assert_eq!(rig.rect_of("New session message"), Some(input));
    ledger.hold.store(false, Ordering::SeqCst);
    rig.settle("the session opens", |desk| desk.active_key().is_some());
}

#[test]
fn a_new_session_runs_on_the_machine_the_sidebar_filters_to() {
    let (mut rig, ledger) = rig();
    rig.click_label("All machines");
    rig.click_label("beta");
    rig.cmd('n', code::N);
    rig.type_text("go");
    rig.enter(false);
    rig.settle("the session opens", |desk| desk.active_key().is_some());
    assert_eq!(created(&ledger)[0].0, "beta");
}

#[test]
fn what_was_typed_on_home_survives_closing_the_page() {
    let (mut rig, ledger) = rig();
    rig.click_label("More");
    rig.click_label("New in directory\u{2026}");
    rig.click_label("Start without a project");
    rig.settle("the session opens", |desk| desk.active_key().is_some());
    let key = rig.desk().active_key().cloned().expect("a tab");
    rig.cmd('n', code::N);
    assert_eq!(page(&mut rig), Some("home"));
    rig.type_text("half a thought");
    // Escape closes the page, and so does opening a conversation
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert_eq!(page(&mut rig), None);
    rig.desk().open_session(&key);
    rig.pump();
    rig.cmd('n', code::N);
    rig.pump();
    // the words are in the box: sending it sends them
    rig.enter(false);
    rig.settle("the second session is asked for", |_| {
        created(&ledger).len() == 2
    });
    rig.settle("the first message is sent", |_| {
        ledger
            .sent
            .lock()
            .expect("sent")
            .iter()
            .any(|(_, c)| matches!(c, Command::Submit { text, .. } if text == "half a thought"))
    });
}

#[test]
fn a_home_tab_outlives_its_neighbor_and_becomes_the_session_it_started() {
    use ev_desk::keys::{Action, PaneAction};
    let (mut rig, ledger) = rig();
    let first = SessionKey::new("alpha", "first");
    let second = SessionKey::new("alpha", "second");
    rig.desk().open_session(&first);
    rig.desk().open_session(&second);
    rig.desk().run(Action::Pane(PaneAction::Beside));
    rig.nudge();
    ledger.hold.store(true, Ordering::SeqCst);
    rig.cmd('n', code::N);
    rig.type_text("keep this first message");
    rig.enter(false);
    assert_eq!(page(&mut rig), Some("starting"));
    // the session beside Home closes; Home is a tab of its own and stays
    let at = rig.desk().tabs().find(&second).unwrap();
    rig.desk().close_tab(at);
    assert_eq!(page(&mut rig), Some("starting"));
    ledger.hold.store(false, Ordering::SeqCst);
    rig.settle("the started session takes Home's tab", |desk| {
        !created(&ledger).is_empty() && desk.start_page().is_none()
    });
    let started = rig
        .desk()
        .active_key()
        .cloned()
        .expect("the started session");
    assert!(started != first && started != second);
    rig.settle("the message is sent", |_| {
        ledger.sent.lock().unwrap().iter().any(
            |(_, c)| matches!(c, Command::Submit { text, .. } if text == "keep this first message"),
        )
    });
}

/// The events of turn `n` of a started session: `prompt` and `answer`.
fn turn(n: u32, prompt: &str, answer: &str) -> Vec<ev_protocol::Event> {
    use serde_json::json;
    let line = |seq: u32, kind: &str, body: serde_json::Value| {
        let mut line = json!({"seq": seq, "time": "2026-10-18T10:00:00Z", "type": kind});
        line[kind.replace('.', "_")] = body;
        serde_json::from_value(line).expect("an event")
    };
    let seq = 1 + n * 5;
    let (input, id) = (format!("i{n}"), format!("t{n}"));
    let usage = json!({"input_tokens": 10, "output_tokens": 5});
    vec![
        line(
            seq,
            "input",
            json!({"id": input, "text": prompt, "mode": "queue"}),
        ),
        line(seq + 1, "turn.start", json!({"id": id})),
        line(
            seq + 2,
            "message",
            json!({"role": "user", "text": prompt, "input": input}),
        ),
        line(
            seq + 3,
            "message",
            json!({"role": "assistant", "text": answer}),
        ),
        line(
            seq + 4,
            "turn.end",
            json!({"id": id, "status": "done", "usage": usage}),
        ),
    ]
}

/// The first message sent from Home is a send like any other: the new
/// session's feed follows its answer as it streams, and keeps following
/// it after the session moves into a column of its own.
#[test]
fn a_session_started_from_home_follows_its_answer_beside_another() {
    use ev_desk::keys::{Action, PaneAction};
    let (mut rig, ledger) = rig();
    ledger.live.store(true, Ordering::SeqCst);
    let first = SessionKey::new("alpha", "first");
    rig.desk().open_session(&first);
    rig.nudge();
    rig.cmd('n', code::N);
    rig.type_text("list a hundred things");
    rig.enter(false);
    rig.settle("the session opens", |desk| {
        desk.active_key().is_some_and(|key| *key != first)
    });
    let key = rig.desk().active_key().cloned().expect("a tab");
    rig.settle("the first message is sent", |_| {
        !ledger.sent.lock().expect("sent").is_empty()
    });
    let list = |from: usize| {
        (from..from + 60)
            .map(|n| format!("{n}. a thing worth listing on its own line"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let arrive = |rig: &mut Rig, events: Vec<ev_protocol::Event>| {
        let rows = |desk: &mut ev_desk::app::Desk| {
            let at = desk.tabs().find(&key).unwrap();
            desk.tabs().get(at).unwrap().data.snapshot().rows.len()
        };
        let before = rows(rig.desk());
        ledger
            .streams
            .lock()
            .expect("streams")
            .entry(key.id.to_string())
            .or_default()
            .extend(events);
        rig.settle("the answer arrives", |desk| rows(desk) > before);
        rig.pump();
        let at = rig.desk().tabs().find(&key).unwrap();
        let feed = &rig.desk().tabs().get(at).unwrap().data;
        (feed.following(), feed.end_below())
    };
    assert_eq!(
        arrive(&mut rig, turn(0, "list a hundred things", &list(1))),
        (true, false),
        "the first answer is followed"
    );
    rig.desk().run(Action::Pane(PaneAction::Beside));
    rig.pump();
    assert_eq!(rig.desk().panes().panes().len(), 2);
    assert_eq!(
        arrive(&mut rig, turn(1, "more", &list(61))),
        (true, false),
        "the moved session follows the next answer"
    );
}

/// What the sessions were sent, without the claims that precede actions.
fn sent(ledger: &Ledger) -> Vec<Command> {
    let sent = ledger.sent.lock().expect("sent");
    sent.iter()
        .map(|(_, command)| command.clone())
        .filter(|command| !matches!(command, Command::Claim))
        .collect()
}

#[test]
fn home_takes_plan_as_a_mode_and_the_session_plans_the_words_after_it() {
    let (mut rig, ledger) = rig();
    rig.type_text("/plan fix the build");
    // as in a session's box: the command leaves the text, the box keeps
    // the words and says the mode by its color and placeholder alone
    assert_eq!(rig.desk().start_message(), Some("fix the build"));
    assert_eq!(rig.desk().start_aim(), Some(Aim::Plan));
    rig.enter(false);
    rig.settle("the session plans the first message", |_| {
        sent(&ledger)
            .iter()
            .any(|c| matches!(c, Command::Submit { .. }))
    });
    let sent = sent(&ledger);
    assert!(
        matches!(
            &sent[..],
            [Command::Planning { enabled: true }, Command::Submit { text, .. }]
                if text == "fix the build"
        ),
        "Plan mode first, then the words, never `/plan`: {sent:?}"
    );
}

#[test]
fn home_takes_goal_as_a_mode_and_its_words_become_the_goal() {
    let (mut rig, ledger) = rig();
    rig.type_text("/goal ship the release");
    assert_eq!(rig.desk().start_message(), Some("ship the release"));
    assert_eq!(rig.desk().start_aim(), Some(Aim::Goal));
    rig.enter(false);
    rig.settle("the goal is set", |_| !sent(&ledger).is_empty());
    let sent = sent(&ledger);
    assert!(
        matches!(&sent[..], [Command::Goal(_)]),
        "the words are the goal, not a message: {sent:?}"
    );
}

#[test]
fn backspace_in_homes_empty_box_leaves_its_mode() {
    let (mut rig, ledger) = rig();
    rig.type_text("/plan ");
    assert_eq!(rig.desk().start_aim(), Some(Aim::Plan));
    assert_eq!(rig.desk().start_message(), Some(""));
    rig.key(Key::Backspace, Modifiers::NONE, code::BACKSPACE);
    assert_eq!(rig.desk().start_aim(), None);
    rig.type_text("plain words");
    rig.enter(false);
    rig.settle("the message is sent", |_| !sent(&ledger).is_empty());
    let sent = sent(&ledger);
    assert!(
        matches!(&sent[..], [Command::Submit { text, .. }] if text == "plain words"),
        "{sent:?}"
    );
}

#[test]
fn sources_typed_into_the_box_become_pills_and_start_copies_them() {
    let (mut rig, ledger) = rig();
    // a repository and a pull request, typed where they are meant
    rig.type_text("port the cache from @cirocosta/ev-fonts as in @cirocosta/ev#4127 please");
    assert_eq!(
        rig.desk().start_message(),
        Some("port the cache from ev-fonts as in ev#4127 please"),
        "each finished reference became a pill in place"
    );
    rig.click_label("Start");
    rig.settle("the copied inputs were sent", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    let sent = ledger.volumes.lock().unwrap();
    let inputs = &sent[0].1.inputs;
    assert_eq!(inputs.len(), 2);
    assert_eq!(inputs[0].name, "ev-fonts");
    assert_eq!(
        inputs[0].repository,
        "https://github.com/cirocosta/ev-fonts.git"
    );
    assert_eq!(inputs[1].name, "pr-4127");
    assert_eq!(
        inputs[1].pull_request,
        "https://github.com/cirocosta/ev/pull/4127"
    );
}

#[test]
fn a_reference_that_does_not_read_keeps_home_from_starting() {
    let (mut rig, ledger) = rig();
    rig.type_text("review @gh-pr:cirocosta/ev#tip now");
    // the token stays as typed, Enter does not start
    rig.enter(false);
    rig.pump();
    nothing_created(&ledger);
    assert_eq!(
        rig.desk().start_message(),
        Some("review @gh-pr:cirocosta/ev#tip now")
    );
    // places and plain words are still the picker's: @alpha is not refused
    rig.type_text(" ");
    assert!(rig.rect_of("Fix the red reference, or esc on it").is_none());
}
