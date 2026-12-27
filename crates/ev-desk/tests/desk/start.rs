//! Starting a session (`docs/desk.md`, "Open and create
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
use ev_desk::record::workbench::RecentKind;
use ev_desk::wiring::Mail;
use ev_host::{
    Button, Event, Host, Key, Modifiers, Pointer, PointerKind, Scroll, ScrollUnit, code,
};
use ev_live::{
    Command, Create, DirectoryUpdate, Firehose, Params, RequestError, SessionKey, Source,
};

/// What the source was asked, and how it answers.
#[derive(Default)]
struct Ledger {
    machines: Option<[&'static str; 2]>,
    created: Mutex<Vec<(String, Create)>>,
    volumes: Mutex<Vec<(String, VolumeSessionCreate)>>,
    sent: Mutex<Vec<(SessionKey, Command)>>,
    failures: Mutex<VecDeque<RequestError>>,
    /// Errors for the next commands; empty: accept.
    refusals: Mutex<VecDeque<RequestError>>,
    hold: AtomicBool,
    /// Commands arrive, and their answers wait.
    unanswered: AtomicBool,
    route: Mutex<Option<ev_live::DirectoryRoute>>,
    absent_route: Mutex<Option<ev_live::DirectoryRoute>>,
    /// Followed sessions go live, and are sent what `streams` records
    /// for them, instead of staying silent.
    live: AtomicBool,
    /// The events the server records from now on, by session id.
    streams: Arc<Mutex<std::collections::HashMap<String, Vec<ev_protocol::Event>>>>,
    /// Recorded replay for the failed-source fixture, before its live marker.
    failed_journal: Vec<ev_protocol::Event>,
    /// The sessions alpha lists.
    listed: Mutex<Vec<ev_live::Summary>>,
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
        let ledger = Arc::clone(&self.0);
        let streams = Arc::clone(&self.0.streams);
        let id = session.id.to_string();
        Box::pin(async move {
            while !ledger.live.load(Ordering::SeqCst) {
                tokio::select! {
                    () = cancel.cancelled() => return,
                    () = tokio::time::sleep(std::time::Duration::from_millis(5)) => {}
                }
            }
            let mut batch = common::started_session(&id, "fixture-incarnation");
            if id == "failed" {
                let live = batch.signals.pop().unwrap();
                batch.signals.pop(); // replace the session record with the fixture journal
                batch.signals.extend(
                    ledger
                        .failed_journal
                        .iter()
                        .cloned()
                        .map(|e| ev_live::Signal::Event(Box::new(e))),
                );
                batch.signals.push(live);
            }
            let _ = out.send(batch).await;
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
        let listed = self.0.listed.lock().expect("listed").clone();
        let [first, second] = self.0.machines.unwrap_or(["alpha", "beta"]);
        common::listed::watch_listings([(first, listed), (second, Vec::new())], cancel, out)
    }

    common::record_bound_commands!();

    fn request(
        &self,
        session: SessionKey,
        command: Command,
    ) -> ev_live::BoxFuture<'static, Result<(), RequestError>> {
        self.0.sent.lock().expect("sent").push((session, command));
        let refusal = self.0.refusals.lock().expect("refusals").pop_front();
        let ledger = Arc::clone(&self.0);
        Box::pin(async move {
            while ledger.unanswered.load(Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
            refusal.map_or(Ok(()), Err)
        })
    }

    fn request_planning(
        &self,
        session: SessionKey,
        enabled: bool,
    ) -> ev_live::BoxFuture<'static, Result<Option<ev_protocol::command::Accepted>, RequestError>>
    {
        let answer = self.request(session, Command::Planning { enabled });
        Box::pin(async move {
            answer.await?;
            Ok(Some(ev_protocol::command::Accepted {
                seq: 2,
                lineage: Some("fixture".into()),
                ..Default::default()
            }))
        })
    }

    fn request_on_route(
        &self,
        session: SessionKey,
        command: Command,
        route: ev_live::DirectoryRoute,
    ) -> ev_live::BoxFuture<'static, Result<Option<ev_protocol::command::TitleEdit>, RequestError>>
    {
        if !route.is_current() || self.0.route.lock().unwrap().as_ref() != Some(&route) {
            return Box::pin(async { Err(RequestError::new("Original write route retired")) });
        }
        let answer = self.request(session, command);
        Box::pin(async move { answer.await.map(|()| None) })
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

    fn directory_route(&self, machine: &str) -> Option<ev_live::DirectoryRoute> {
        self.registered_route(machine)
            .or_else(|| self.0.absent_route.lock().unwrap().clone())
    }

    fn registered_route(&self, machine: &str) -> Option<ev_live::DirectoryRoute> {
        if machine == "alpha" {
            self.0.route.lock().unwrap().clone()
        } else {
            None
        }
    }

    fn create_routed_volume_session(
        &self,
        machine: Arc<str>,
        route: ev_live::DirectoryRoute,
        create: VolumeSessionCreate,
        progress: Box<dyn Fn(&str) + Send>,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::CreatedSession, RequestError>> {
        if !route.is_current() {
            return Box::pin(async { Err(RequestError::new("Original route retired")) });
        }
        self.create_volume_session(machine, create, progress)
    }

    fn create_volume_session(
        &self,
        machine: Arc<str>,
        create: VolumeSessionCreate,
        progress: Box<dyn Fn(&str) + Send>,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::CreatedSession, RequestError>> {
        let id = create.id.as_str().into();
        self.0
            .volumes
            .lock()
            .unwrap()
            .push((machine.to_string(), create));
        let failure = self.0.failures.lock().unwrap().pop_front();
        let ledger = Arc::clone(&self.0);
        Box::pin(async move {
            progress("Resolving Git source code");
            while ledger.hold.load(Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
            match failure {
                Some(error) => Err(error),
                None => Ok(ev_live::CreatedSession {
                    key: SessionKey { machine, id },
                    incarnation: Some("fixture-incarnation".into()),
                }),
            }
        })
    }

    fn create_session(
        &self,
        machine: Arc<str>,
        route: Option<ev_live::DirectoryRoute>,
        create: Create,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::CreatedSession, RequestError>> {
        let ledger = Arc::clone(&self.0);
        Box::pin(async move {
            if route.as_ref().is_some_and(|route| !route.is_current()) {
                return Err(RequestError::new("Original route retired"));
            }
            let id = create.id.clone();
            ledger
                .created
                .lock()
                .expect("created")
                .push((machine.to_string(), create));
            while ledger.hold.load(Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
            match ledger.failures.lock().expect("failures").pop_front() {
                Some(error) => Err(error),
                None => Ok(ev_live::CreatedSession {
                    key: SessionKey {
                        machine,
                        id: id.as_str().into(),
                    },
                    incarnation: Some("fixture-incarnation".into()),
                }),
            }
        })
    }
}

fn rig() -> (Rig, Arc<Ledger>) {
    rig_with_records(None)
}

fn rig_with_records(records: Option<ev_desk::record::Records>) -> (Rig, Arc<Ledger>) {
    rig_over(Arc::new(Ledger::default()), records)
}

fn rig_over(ledger: Arc<Ledger>, records: Option<ev_desk::record::Records>) -> (Rig, Arc<Ledger>) {
    let mut setup = Setup::new(Arc::new(Starter(Arc::clone(&ledger))));
    if let Some(records) = records {
        let (persist, restored) = ev_desk::persist::Persist::open(records).unwrap();
        setup.persist = Some(persist);
        setup.restored = restored;
    }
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
    ledger.live.store(true, Ordering::SeqCst);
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
        matches!(&sent[0], (k, Command::PlanQueue { expected_planning: false, text, .. }) if *k == key && text == "fix the build"),
        "{sent:?}"
    );
}

fn held_plain_home() -> (Rig, Arc<Ledger>, String) {
    let (mut rig, ledger) = rig();
    ledger.hold.store(true, Ordering::SeqCst);
    ledger.live.store(true, Ordering::SeqCst);
    rig.type_text("original draft");
    rig.enter(false);
    rig.settle("plain create admitted", |_| created(&ledger).len() == 1);
    let id = created(&ledger)[0].1.id.clone();
    (rig, ledger, id)
}

#[test]
fn held_plain_home_directory_does_not_replace_the_request() {
    let (mut rig, ledger, id) = held_plain_home();
    cmd_shift(&mut rig, 'n', code::N);
    assert_eq!(page(&mut rig), Some("starting"));
    ledger.hold.store(false, Ordering::SeqCst);
    rig.until_shown("Session created. Continue to finish setup.");
    assert_eq!(rig.desk().start_message(), Some("original draft"));
    assert_eq!(sent(&ledger), []);
    rig.click_label("Continue setup");
    rig.settle("original message sent", |_| !sent(&ledger).is_empty());
    assert!(
        matches!(&ledger.sent.lock().unwrap()[..], [(key, Command::PlanQueue { text, .. })] if key.id.as_ref() == id && text == "original draft")
    );
    assert_eq!(created(&ledger).len(), 1);
}

fn quit_host(mut rig: Rig) {
    rig.script.command(ev_host::Command::QuitRequested);
    rig.settle("quit accepted", |desk| desk.quit_requested());
    assert!(rig.script.host().quit_called);
}

#[test]
fn durable_source_only_restores_typed_input_and_does_not_resurrect_after_start() {
    let scratch = tempfile::tempdir().unwrap();
    let records = ev_desk::record::Records::new(scratch.path());
    let (mut rig, ledger) = rig_with_records(Some(records.clone()));
    let hash = "0123456789abcdef0123456789abcdef01234567";
    rig.desk().stage_home(
        vec![Mention::Machine("beta".into())],
        &format!("@code=git:https://github.com/acme/app.git#topic#{hash} "),
    );
    rig.nudge();
    let words = rig.desk().start_message().unwrap().to_owned();
    rig.click_label(LABELS);
    rig.type_text("release");
    quit_host(rig);
    let (mut rig, ledger) = rig_over(ledger, Some(records.clone()));
    rig.desk().open_home();
    rig.nudge();
    assert_eq!(rig.desk().start_message(), Some(words.as_str()));
    assert!(ledger.volumes.lock().unwrap().is_empty());
    rig.click_label("Start");
    rig.settle("explicit volume handoff", |desk| {
        desk.active_key().is_some()
    });
    {
        let volumes = ledger.volumes.lock().unwrap();
        let [(machine, request)] = volumes.as_slice() else {
            panic!("expected one create")
        };
        assert_eq!(machine, "beta");
        assert_eq!(label_names(request.labels.as_ref()), ["release"]);
        let input = &request.inputs[0];
        assert_eq!(
            (
                &*input.name,
                &*input.branch,
                &*input.commit,
                &*input.repository
            ),
            ("code", "topic", hash, "https://github.com/acme/app.git")
        );
    }
    quit_host(rig);
    let (mut rig, _) = rig_over(ledger, Some(records));
    rig.desk().open_home();
    assert_eq!(rig.desk().start_message(), Some(""));
}

#[test]
fn durable_editor_extended_literal_survives_quit() {
    let dir = tempfile::tempdir().unwrap();
    let records = ev_desk::record::Records::new(dir.path());
    let (mut rig, ledger) = rig_with_records(Some(records.clone()));
    rig.type_text("@types/node");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.type_text("s");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert_eq!(rig.desk().start_message(), Some("@types/nodes"));
    quit_host(rig);
    let (mut rig, ledger) = rig_over(ledger, Some(records));
    assert_eq!(rig.desk().start_message(), Some("@types/nodes"));
    rig.click_label("Start");
    rig.settle("literal plain create", |_| !created(&ledger).is_empty());
    assert!(ledger.volumes.lock().unwrap().is_empty());
}

#[test]
fn durable_editor_escape_before_an_attached_pill_survives_quit() {
    let dir = tempfile::tempdir().unwrap();
    let records = ev_desk::record::Records::new(dir.path());
    let (mut rig, ledger) = rig_with_records(Some(records.clone()));
    rig.type_text("@code=git:git@gitlab.com:team/app.git#topic ");
    assert_eq!(rig.desk().start_message(), Some("app "));
    rig.key(Key::Home, Modifiers::NONE, code::HOME);
    rig.type_text("@acme/");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    let words = Some("@acme/app ");
    assert_eq!(rig.desk().start_message(), words);
    quit_host(rig);
    let (mut rig, ledger) = rig_over(ledger, Some(records));
    assert_eq!(rig.desk().start_message(), words);
    assert!(ledger.volumes.lock().unwrap().is_empty());
    rig.click_label("Start");
    rig.settle("explicit volume create", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    let volumes = ledger.volumes.lock().unwrap();
    let [input] = volumes[0].1.inputs.as_slice() else {
        panic!("one source")
    };
    assert_eq!(
        (&*input.name, &*input.repository, &*input.branch),
        ("code", "git@gitlab.com:team/app.git", "topic")
    );
}

#[test]
fn durable_editor_branch_with_hash_survives_quit() {
    let dir = tempfile::tempdir().unwrap();
    let records = ev_desk::record::Records::new(dir.path());
    let (mut rig, ledger) = rig_with_records(Some(records.clone()));
    rig.type_text("@git:git@gitlab.com:team/tool.git ");
    rig.key(Key::Left, Modifiers::NONE, code::ARROW_LEFT);
    rig.key(Key::Left, Modifiers::NONE, code::ARROW_LEFT);
    rig.enter(false);
    rig.click_label("default branch");
    rig.type_text("fix/#42");
    rig.enter(false);
    assert_eq!(rig.desk().start_message(), Some("tool "));
    quit_host(rig);
    let (mut rig, ledger) = rig_over(ledger, Some(records));
    assert_eq!(rig.desk().start_message(), Some("tool "));
    rig.click_label("Start");
    rig.settle("explicit volume create", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    let volumes = ledger.volumes.lock().unwrap();
    let [input] = volumes[0].1.inputs.as_slice() else {
        panic!("one source")
    };
    assert_eq!(
        (
            &*input.repository,
            &*input.name,
            &*input.branch,
            &*input.commit
        ),
        ("git@gitlab.com:team/tool.git", "tool", "fix/#42", "")
    );
}

#[test]
fn durable_label_only_survives_relaunch() {
    let scratch = tempfile::tempdir().unwrap();
    let records = ev_desk::record::Records::new(scratch.path());
    let (mut rig, ledger) = rig_with_records(Some(records.clone()));
    rig.click_label(LABELS);
    rig.type_text("release");
    quit_host(rig);
    let (mut rig, ledger) = rig_over(ledger, Some(records));
    rig.desk().open_home();
    rig.nudge();
    assert_eq!(created(&ledger), [] as [(String, Create); 0]);
    rig.type_text("now start");
    rig.click_label("Start");
    rig.settle("user started", |_| !created(&ledger).is_empty());
    assert_eq!(
        label_names(created(&ledger)[0].1.labels.as_ref()),
        ["release"]
    );
}

#[test]
fn durable_home_keeps_the_effective_machine_until_explicit_reselection() {
    let scratch = tempfile::tempdir().unwrap();
    let records = ev_desk::record::Records::new(scratch.path());
    let (mut rig, _) = rig_with_records(Some(records.clone()));
    rig.type_text("only for alpha");
    assert_eq!(rig.desk().start_line().unwrap()[0], "Runs on alpha");
    assert_eq!(rig.desk().start_mentions(), [] as [String; 0]);
    quit_host(rig);

    let ledger = Arc::new(Ledger {
        machines: Some(["beta", "gamma"]),
        ..Ledger::default()
    });
    let (mut rig, ledger) = rig_over(ledger, Some(records));
    rig.desk().open_home();
    rig.nudge();
    assert_eq!(rig.desk().start_message(), Some("only for alpha"));
    rig.enter(false);
    rig.settle("Start refused or delivered", |desk| {
        desk.notice()
            .is_some_and(|n| n.contains("alpha is unavailable"))
            || !created(&ledger).is_empty()
    });
    assert_eq!(created(&ledger), [] as [(String, Create); 0]);
    assert_eq!(rig.desk().start_line().unwrap()[0], "Runs on alpha");
    rig.type_text(" @beta");
    rig.enter(false);
    assert_eq!(rig.desk().start_line().unwrap()[0], "Runs on beta");
    rig.enter(false);
    rig.settle("explicit beta start", |_| !created(&ledger).is_empty());
    assert_eq!(created(&ledger)[0].0, "beta");
}

#[test]
fn durable_mode_and_unavailable_machine_never_retarget() {
    let scratch = tempfile::tempdir().unwrap();
    let records = ev_desk::record::Records::new(scratch.path());
    let (mut rig, ledger) = rig_with_records(Some(records.clone()));
    rig.desk()
        .stage_home(vec![Mention::Machine("retired".into())], "");
    rig.nudge();
    rig.type_text("/plan ");
    rig.type_text("work here");
    assert_eq!(rig.desk().start_aim(), Some(Aim::Plan));
    quit_host(rig);
    let (mut rig, ledger) = rig_over(ledger, Some(records));
    rig.desk().open_home();
    rig.nudge();
    assert_eq!(rig.desk().start_aim(), Some(Aim::Plan));
    assert_eq!(rig.desk().start_line().unwrap()[0], "Runs on retired");
    rig.enter(false);
    assert_eq!(created(&ledger), [] as [(String, Create); 0]);
    assert_eq!(sent(&ledger), []);
}

#[test]
fn durable_image_only_needs_explicit_removal() {
    let scratch = tempfile::tempdir().unwrap();
    let records = ev_desk::record::Records::new(scratch.path());
    let (mut rig, ledger) = rig_with_records(Some(records.clone()));
    rig.script.host_mut().clipboard_image = Some(common::png(50, 50));
    rig.cmd('v', code::V);
    rig.settle("local selection", |d| !d.home_chips().is_empty());
    let name = rig.desk().home_chips()[0].name.clone();
    quit_host(rig);
    let (mut rig, ledger) = rig_over(ledger, Some(records.clone()));
    rig.desk().open_home();
    rig.nudge();
    assert_eq!(rig.desk().home_chips()[0].name, name);
    assert!(matches!(
        rig.desk().home_chips()[0].state,
        ev_desk::chrome::attach::State::Failed(_)
    ));
    rig.enter(false);
    rig.click_label("Start");
    assert_eq!(created(&ledger), [] as [(String, Create); 0]);
    assert_eq!(sent(&ledger), []);
    rig.click_label("Remove");
    assert!(rig.desk().home_chips().is_empty());
    quit_host(rig);
    let (mut rig, _) = rig_over(ledger, Some(records));
    assert!(rig.desk().home_chips().is_empty());
}

#[test]
fn durable_unavailable_ref_survives_unrelated_commit_until_discard() {
    for reference in [
        serde_json::json!({"version":7,"opaque":true}),
        serde_json::json!({"version":1,"digest":"0".repeat(64)}),
    ] {
        let scratch = tempfile::tempdir().unwrap();
        let records = ev_desk::record::Records::new(scratch.path());
        let path = records.workbench();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = ev_desk::record::workbench::WorkbenchFile::default();
        file.content
            .extra
            .insert("home_draft".into(), reference.clone());
        std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
        let (mut rig, ledger) = rig_with_records(Some(records.clone()));
        rig.desk().set_sidebar_width(333.0);
        quit_host(rig);
        let file: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(file["content"]["home_draft"], reference);
        let (mut rig, ledger) = rig_over(ledger, Some(records.clone()));
        rig.desk().open_home();
        rig.nudge();
        rig.click_label("Discard unavailable Home draft");
        quit_host(rig);
        let file: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(file["content"].get("home_draft").is_none());
        let (mut rig, _) = rig_over(ledger, Some(records));
        assert_eq!(rig.desk().start_message(), Some(""));
    }
}

#[test]
fn durable_failed_payload_keeps_previous_reference_and_retries_latest() {
    let scratch = tempfile::tempdir().unwrap();
    let records = ev_desk::record::Records::new(scratch.path());
    let (mut rig, ledger) = rig_with_records(Some(records.clone()));
    rig.type_text("old");
    quit_host(rig);
    let manifest = || -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(records.workbench()).unwrap()).unwrap()
    };
    let old = manifest()["content"]["home_draft"].clone();
    let (mut rig, ledger) = rig_over(ledger, Some(records.clone()));
    let payloads = records.workbench_directory().join("draft-payloads");
    let moved = scratch.path().join("prior");
    std::fs::rename(&payloads, &moved).unwrap();
    std::fs::write(&payloads, "blocked").unwrap();
    rig.desk().stage_home(Vec::new(), "new");
    rig.nudge();
    rig.script.command(ev_host::Command::QuitRequested);
    rig.settle("failed Quit", |d| {
        d.notice()
            .is_some_and(|n| n.contains("Could not save workspace state"))
    });
    assert!(!rig.script.host().quit_called);
    assert_eq!(rig.desk().start_message(), Some("new"));
    assert_eq!(manifest()["content"]["home_draft"], old);
    std::fs::remove_file(&payloads).unwrap();
    std::fs::rename(moved, payloads).unwrap();
    rig.type_text("est");
    quit_host(rig);
    let (mut rig, _) = rig_over(ledger, Some(records));
    assert_eq!(rig.desk().start_message(), Some("newest"));
}

fn quit_relaunch_home(park: bool) {
    let scratch = tempfile::tempdir().unwrap();
    let records = ev_desk::record::Records::new(scratch.path());
    let words = "café 🦀 @acme/app";
    let (mut rig, ledger) = rig_with_records(Some(records.clone()));
    rig.desk().open_home();
    rig.nudge();
    rig.type_text(words);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert_eq!(rig.desk().start_message(), Some(words));
    if park {
        rig.desk().open_directory_page();
        rig.nudge();
        assert_eq!(page(&mut rig), Some("directory"));
    }
    rig.script.command(ev_host::Command::QuitRequested);
    rig.settle("quit accepted", |desk| desk.quit_requested());
    assert!(rig.script.host().quit_called);
    drop(rig);
    let (mut rig, ledger) = rig_over(ledger, Some(records));
    rig.desk().open_home();
    rig.nudge();
    assert_eq!(rig.desk().start_message(), Some(words));
    assert_eq!(created(&ledger), [] as [(String, Create); 0]);
    assert!(ledger.volumes.lock().unwrap().is_empty());
    assert_eq!(sent(&ledger), []);
    rig.click_label("Start");
    rig.settle("explicit plain create, not a source", |_| {
        !created(&ledger).is_empty()
    });
    assert!(ledger.volumes.lock().unwrap().is_empty());
}

#[test]
fn visible_home_quit_relaunch() {
    quit_relaunch_home(false);
}

#[test]
fn parked_home_quit_relaunch() {
    quit_relaunch_home(true);
}

#[test]
fn held_plain_home_blocks_true_quit_until_explicit_discard() {
    let (mut rig, ledger, _) = held_plain_home();
    rig.desk()
        .open_session(&SessionKey::new("alpha", "neighbor"));
    rig.nudge();
    assert!(!rig.desk().home_shown());
    rig.script.command(ev_host::Command::QuitRequested);
    rig.pump();
    assert!(!rig.script.host().quit_called);
    assert!(!rig.desk().quit_requested());
    ledger.hold.store(false, Ordering::SeqCst);
    rig.until_shown("Session created. Continue to finish setup.");
    // Tab through the presented controls, without assuming a sidebar tab order.
    let nodes = rig.script.handler().geometry().iter().count();
    assert!(
        (0..nodes).any(|_| {
            rig.key(Key::Tab, Modifiers::NONE, code::TAB);
            let handler = rig.script.handler();
            handler
                .focused_node_id()
                .and_then(|id| handler.geometry().get(id))
                .is_some_and(|node| node.label() == "Discard setup")
        }),
        "Tab reaches Discard setup"
    );
    rig.enter(false);
    assert_eq!(rig.desk().start_message(), Some("original draft"));
    assert_eq!(page(&mut rig), Some("home"));
    rig.script.command(ev_host::Command::QuitRequested);
    rig.settle("ordinary Home can quit", |desk| desk.quit_requested());
    assert!(rig.script.host().quit_called);
    assert_eq!(created(&ledger).len(), 1);
    assert_eq!(sent(&ledger), []);
}

#[test]
fn held_plain_home_checks_original_route_at_finish_and_retry() {
    let (mut rig, ledger) = rig();
    let (original, retire) = ev_live::DirectoryRoute::staged();
    *ledger.route.lock().unwrap() = Some(original);
    ledger.hold.store(true, Ordering::SeqCst);
    rig.type_text("only on the original connection");
    rig.enter(false);
    rig.settle("original plain create admitted", |_| {
        created(&ledger).len() == 1
    });
    rig.cmd('w', code::W);
    ledger.hold.store(false, Ordering::SeqCst);
    rig.until_shown("Session created. Continue to finish setup.");
    retire();
    *ledger.route.lock().unwrap() = Some(ev_live::DirectoryRoute::staged().0);
    rig.click_label("Continue setup");
    assert!(
        rig.desk()
            .start_failure()
            .unwrap()
            .contains("original machine connection")
    );
    rig.click_label("Retry");
    rig.settle("exact retry refuses a retired route", |desk| {
        desk.start_failure()
            .is_some_and(|s| s.contains("Original route retired"))
    });
    assert_eq!(created(&ledger).len(), 1);
    assert!(rig.desk().active_key().is_none());
    assert_eq!(sent(&ledger), []);
    assert_eq!(
        rig.desk().start_message(),
        Some("only on the original connection")
    );
}

const LABELS: &str = "Labels (comma separated)";

#[test]
fn home_composer_sends_labels_separately_from_the_first_message() {
    let (mut rig, ledger) = rig();
    ledger.live.store(true, Ordering::SeqCst);
    rig.type_text("fix the build");
    rig.click_label(LABELS);
    rig.type_text("release, backend");
    assert_eq!(rig.desk().start_message(), Some("fix the build"));
    rig.click_label("Start");
    rig.settle("the labeled session opens", |desk| {
        desk.active_key().is_some()
    });
    let made = created(&ledger);
    assert_eq!(made.len(), 1);
    assert!(made[0].1.general);
    let labels = made[0].1.labels.as_ref().unwrap();
    assert_eq!(labels.len(), 2);
    assert!(labels.iter().any(|label| label.name == "release"));
    assert!(labels.iter().any(|label| label.name == "backend"));
    assert!(labels[0].id < labels[1].id);
    rig.settle("the original prompt is sent", |_| {
        !ledger.sent.lock().unwrap().is_empty()
    });
    assert!(matches!(&ledger.sent.lock().unwrap()[0].1,
        Command::PlanQueue { text, .. } if text == "fix the build"));
}

/// A session alpha lists under `label`.
fn labelled_summary(label: ev_protocol::session_labels::Label) -> ev_live::Summary {
    ev_live::Summary {
        incarnation: None,
        key: SessionKey::new("alpha", "older"),
        title: "older".into(),
        status: ev_live::SessionStatus::Idle,
        updated_ms: 1,
        parent: None,
        depth: 0,
        cwd: "/w".into(),
        activity: "".into(),
        last_turn: None,
        extra: Some(Arc::new(ev_live::Extra {
            organization_labels: Some(Arc::from([label])),
            ..ev_live::Extra::default()
        })),
    }
}

#[test]
fn home_reuses_the_label_another_session_has_by_that_name() {
    let migrated = ev_protocol::session_labels::Label {
        id: format!("project:{}", "a".repeat(32)),
        name: "release".into(),
    };
    let ledger = Arc::new(Ledger::default());
    ledger
        .listed
        .lock()
        .unwrap()
        .push(labelled_summary(migrated.clone()));
    let (mut rig, ledger) = rig_over(ledger, None);
    rig.settle("the listed label", |desk| {
        !desk.sidebar().snapshot().label_choices.is_empty()
    });
    rig.type_text("fix the build");
    rig.click_label(LABELS);
    rig.type_text("release");
    rig.click_label("Start");
    rig.settle("the session is asked for", |_| !created(&ledger).is_empty());
    assert_eq!(created(&ledger)[0].1.labels, Some(vec![migrated]));
}

#[test]
fn malformed_labels_leave_the_home_prompt_unsent() {
    let (mut rig, ledger) = rig();
    rig.type_text("keep this prompt");
    rig.click_label(LABELS);
    rig.type_text("release,,backend");
    rig.click_label("Start");
    assert_eq!(rig.desk().start_message(), Some("keep this prompt"));
    assert!(
        rig.center_of("Use nonblank label names of at most 256 bytes, separated by commas.")
            .is_some()
    );
    nothing_created(&ledger);
}

const GIT: &str = "code=git:https://github.com/acme/app.git#main";
const PR: &str = "review=github-pr:https://github.com/acme/app/pull/42";
const JIRA: &str = "ticket=jira:https://acme.atlassian.net/browse/APP-42";

fn nothing_created(ledger: &Ledger) {
    assert_eq!(created(ledger), [] as [(String, Create); 0]);
    assert_eq!(ledger.volumes.lock().unwrap().as_slice(), []);
}

/// The names of a request's labels, sorted.
fn label_names(labels: Option<&Vec<ev_protocol::session_labels::Label>>) -> Vec<&str> {
    let mut names: Vec<_> = labels
        .expect("labels")
        .iter()
        .map(|label| label.name.as_str())
        .collect();
    names.sort_unstable();
    names
}

#[test]
fn uncertain_start_can_only_retry_the_original_request_after_edits_and_filter_changes() {
    let (mut rig, ledger) = rig();
    rig.type_text("@code=git:https://github.com/acme/app.git#main ");
    rig.click_label(LABELS);
    rig.type_text("release, backend");
    ledger
        .failures
        .lock()
        .unwrap()
        .push_back(RequestError::Uncertain("connection dropped".into()));
    rig.click_label("Start");
    rig.settle("the lost answer is visible", |desk| {
        desk.start_failure()
            .is_some_and(|why| why.contains("Setup may still be running"))
    });
    // another source and other words: only the original can be retried
    assert!(rig.center_of("Edit sources").is_none());
    rig.cmd('l', code::L);
    rig.type_text(" @https://acme.atlassian.net/browse/APP-42 updated message");
    rig.click_label("Filter sessions");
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
        label_names(volumes[0].1.labels.as_ref()),
        ["backend", "release"]
    );
    assert_eq!(
        volumes[0].1.inputs,
        [ev_protocol::VolumeInput::parse(GIT).unwrap()]
    );
}

#[test]
fn sourced_start_shows_its_message_and_progress_and_queues_a_follow_up() {
    let (mut rig, ledger) = rig();
    ledger.live.store(true, Ordering::SeqCst);
    ledger.hold.store(true, Ordering::SeqCst);
    rig.type_text("@code=git:https://github.com/acme/app.git#main review it");
    rig.click_label("Start");
    rig.settle("the pending conversation owns the request", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    rig.settle("the feed shows the message and what happens", |desk| {
        desk.pending_setup_shown("app review it")
            && desk.pending_setup_shown("Resolving Git source code")
    });
    assert!(rig.center_of("What would you like to do?").is_none());
    let boxed = |rig: &mut Rig| {
        let composer = rig.desk().pending_composer().expect("the pending page");
        composer.field.text().to_owned()
    };
    assert_eq!(boxed(&mut rig), "", "the box is empty for a follow-up");
    rig.type_text("then run the tests");
    rig.enter(false);
    assert_eq!(boxed(&mut rig), "");
    assert!(rig.center_of("Queued").is_some());
    rig.type_text("not entered");
    assert_eq!(ledger.sent.lock().unwrap().as_slice(), []);
    ledger.hold.store(false, Ordering::SeqCst);
    rig.settle("both messages are sent in order", |_| {
        sent(&ledger).len() == 2
    });
    let texts: Vec<_> = sent(&ledger)
        .into_iter()
        .map(|command| match command {
            Command::PlanQueue { text, .. } => text,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(texts, ["app review it", "then run the tests"]);
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "not entered"
    );
}

/// One key press as the window gets it: text while a field takes input,
/// and a `bare` key while macOS knows of none, as between two pages.
fn press_letter(rig: &mut Rig, letter: char, bare: bool) {
    let event = if bare {
        let mut key = ev_host::KeyEvent::new(ev_host::KeyState::Down, Key::char(letter));
        key.text = Some(letter.into());
        Event::Key(key)
    } else {
        Event::Text(
            ev_host::TextEvent::Commit(letter.into()),
            ev_host::Time::default(),
        )
    };
    rig.send(event);
}

/// Typing does not stop for Start: every letter pressed while Home, the
/// session's first page and its tab take over from each other is in the
/// follow-up, in order.
#[test]
fn letters_typed_while_the_pages_change_make_the_follow_up() {
    // how many letters come with Enter, before the next frame
    for (ahead, bare) in [(0, false), (1, false), (3, false), (0, true), (3, true)] {
        let (mut rig, ledger) = rig();
        ledger.live.store(true, Ordering::SeqCst);
        ledger.hold.store(true, Ordering::SeqCst);
        rig.type_text("@code=git:https://github.com/acme/app.git#main review it");
        rig.send(Event::Key(
            ev_host::KeyEvent::new(ev_host::KeyState::Down, Key::Enter).with_code(code::RETURN),
        ));
        let mut typed = String::new();
        let mut letters = ('a'..='z').cycle();
        for _ in 0..ahead {
            typed.push(letters.next().unwrap());
            press_letter(&mut rig, typed.chars().last().unwrap(), bare);
        }
        // a letter in every frame, over both handoffs
        for at in 0..400 {
            rig.frame_once();
            let letter = letters.next().unwrap();
            press_letter(&mut rig, letter, bare);
            typed.push(letter);
            if at == 20 {
                assert!(rig.desk().pending_setup_shown("app review it"));
                ledger.hold.store(false, Ordering::SeqCst);
            }
            if at > 40 && rig.desk().feed().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        rig.pump();
        let feed = rig.desk().feed().expect("the session's tab");
        assert_eq!(
            feed.composer.field.text(),
            typed,
            "{ahead} ahead, bare: {bare}"
        );
    }
}

/// The message shows in every frame after Start, also when the session
/// takes the page over at once.
#[test]
fn the_page_start_opens_is_never_blank() {
    for at_once in [false, true] {
        let (mut rig, ledger) = rig();
        ledger.hold.store(!at_once, Ordering::SeqCst);
        rig.type_text("@code=git:https://github.com/acme/app.git#main review it");
        rig.send(Event::Key(
            ev_host::KeyEvent::new(ev_host::KeyState::Down, Key::Enter).with_code(code::RETURN),
        ));
        let (width, height) = Rig::window_size();
        // the conversation, without the sidebar and the box
        let feed = ev_draw::geom::Rect::new(300.0, 40.0, width - 300.0, height - 200.0);
        for frame in 0..12 {
            rig.frame_once();
            let home = rig.rect_of("What would you like to do?").is_some();
            let inked = common::ink::glyphs_in(&rig, feed).len();
            assert!(
                home || inked > 0,
                "at once: {at_once}, frame {frame} is blank"
            );
            // the server's answer is there before the next frame
            std::thread::sleep(std::time::Duration::from_millis(10));
            rig.send(Event::Visibility(true));
        }
        assert_eq!(rig.desk().feed().is_some(), at_once);
    }
}

#[test]
fn a_follow_up_removed_while_the_session_is_made_returns_to_the_box() {
    let (mut rig, ledger) = rig();
    ledger.live.store(true, Ordering::SeqCst);
    ledger.hold.store(true, Ordering::SeqCst);
    rig.type_text("@code=git:https://github.com/acme/app.git#main review it");
    rig.click_label("Start");
    rig.settle("the create is asked", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    rig.type_text("a second thought");
    rig.enter(false);
    rig.click_label("Remove pending input");
    assert!(rig.center_of("Queued").is_none());
    assert_eq!(
        rig.desk().pending_composer().unwrap().field.text(),
        "a second thought"
    );
    ledger.hold.store(false, Ordering::SeqCst);
    rig.settle("the first message is sent", |_| !sent(&ledger).is_empty());
    for _ in 0..5 {
        rig.pump();
    }
    assert_eq!(sent(&ledger).len(), 1);
}

/// Start fixes the first message. What is typed while the workspace is
/// prepared was never sent, so it must not travel with it.
#[test]
fn text_typed_after_start_is_not_part_of_the_first_message() {
    let (mut rig, ledger) = rig();
    ledger.live.store(true, Ordering::SeqCst);
    ledger.hold.store(true, Ordering::SeqCst);
    rig.type_text("@code=git:https://github.com/acme/app.git#main count the files");
    rig.click_label("Start");
    rig.settle("the create is asked", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    rig.type_text("asdsadada");
    ledger.hold.store(false, Ordering::SeqCst);
    rig.settle("the first message is sent", |_| {
        !ledger.sent.lock().unwrap().is_empty()
    });
    let commands = sent(&ledger);
    assert!(
        matches!(&commands[..], [Command::PlanQueue { text, .. }] if text.ends_with("count the files")),
        "{commands:?}"
    );
}

#[test]
fn a_ready_reply_on_a_retired_route_cannot_send_or_retarget_the_draft() {
    let (mut rig, ledger) = rig();
    let (route, retire) = ev_live::DirectoryRoute::staged();
    *ledger.route.lock().unwrap() = Some(route);
    ledger.hold.store(true, Ordering::SeqCst);
    rig.type_text("@code=git:https://github.com/acme/app.git#main review the checkout");
    rig.enter(false);
    rig.settle("original route accepted the request", |desk| {
        desk.pending_setup_shown("Resolving Git source code")
    });
    retire();
    let (replacement, _retire_replacement) = ev_live::DirectoryRoute::staged();
    *ledger.route.lock().unwrap() = Some(replacement);
    ledger.hold.store(false, Ordering::SeqCst);
    rig.settle("retired result remains unsent", |desk| {
        desk.start_failure()
            .is_some_and(|error| error.contains("original machine"))
    });
    rig.click_label("Retry");
    rig.settle("retry still uses the old route", |desk| {
        desk.start_failure()
            .is_some_and(|error| error.contains("Original route retired"))
    });
    assert!(
        rig.desk()
            .start_message()
            .unwrap()
            .contains("review the checkout")
    );
    assert!(rig.desk().active_key().is_none());
    assert_eq!(ledger.volumes.lock().unwrap().len(), 1);
    assert_eq!(sent(&ledger), []);
}

/// A start that ends behind another tab takes neither the screen nor the
/// keyboard, and what the reader entered for it goes out all the same: a
/// message must not wait unsaid for a look at its tab.
#[test]
fn a_background_start_sends_what_was_entered_and_takes_nothing() {
    let (mut rig, ledger) = rig();
    ledger.live.store(true, Ordering::SeqCst);
    ledger.hold.store(true, Ordering::SeqCst);
    rig.type_text("@code=git:https://github.com/acme/app.git#main review the checkout");
    rig.enter(false);
    rig.settle("the create is in progress", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    rig.type_text("then run the tests");
    rig.enter(false);
    rig.type_text("not entered");
    rig.settle("setup is painted", |desk| {
        desk.pending_setup_shown("Preparing workspace")
    });
    let id = ledger.volumes.lock().unwrap()[0].1.id.clone();
    let other = SessionKey::new("alpha", "elsewhere");
    rig.desk().open_session(&other);
    rig.pump();
    ledger.hold.store(false, Ordering::SeqCst);
    rig.settle("both go out from the background", |desk| {
        desk.tabs().len() == 2 && sent(&ledger).len() == 2
    });
    assert_eq!(rig.desk().active_key(), Some(&other));
    assert!(!rig.desk().pending_setup_shown("Preparing workspace"));
    rig.type_text("here");
    assert_eq!(rig.desk().feed().unwrap().composer.field.text(), "here");
    let started = SessionKey::new("alpha", &id);
    let texts: Vec<_> = ledger
        .sent
        .lock()
        .unwrap()
        .iter()
        .map(|(key, command)| match command {
            Command::PlanQueue { text, .. } if key == &started => text.clone(),
            other => panic!("{other:?} to {key:?}"),
        })
        .collect();
    assert_eq!(texts, ["app review the checkout", "then run the tests"]);
    rig.desk().open_session(&started);
    rig.pump();
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "not entered"
    );
}

/// The answer to a message sent behind another tab is all that wakes the
/// window: the next message goes out on it, not at the reader's next move.
#[test]
fn an_answer_behind_another_tab_sends_the_next_message() {
    let (mut rig, ledger) = rig();
    ledger.live.store(true, Ordering::SeqCst);
    ledger.hold.store(true, Ordering::SeqCst);
    ledger.unanswered.store(true, Ordering::SeqCst);
    rig.type_text("@code=git:https://github.com/acme/app.git#main review the checkout");
    rig.enter(false);
    rig.settle("the create is in progress", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    rig.type_text("then run the tests");
    rig.enter(false);
    rig.desk()
        .open_session(&SessionKey::new("alpha", "elsewhere"));
    rig.pump();
    ledger.hold.store(false, Ordering::SeqCst);
    rig.settle("the first goes out", |_| sent(&ledger).len() == 1);
    // the window comes to rest before the answer
    for _ in 0..50 {
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(sent(&ledger).len(), 1);
    ledger.unanswered.store(false, Ordering::SeqCst);
    rig.settle("the next goes out", |_| sent(&ledger).len() == 2);
}

/// The session's files in front of its page look the same when it becomes
/// ready: the message goes out all the same.
#[test]
fn a_message_goes_out_with_a_view_in_front_of_its_page() {
    let (mut rig, ledger) = rig();
    rig.type_text("@code=git:https://github.com/acme/app.git#main review the checkout");
    rig.enter(false);
    rig.settle("the session is there", |desk| desk.active_key().is_some());
    rig.desk().open_files_view();
    for _ in 0..50 {
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(sent(&ledger).len(), 0);
    ledger.live.store(true, Ordering::SeqCst);
    rig.settle("it goes out", |_| sent(&ledger).len() == 1);
}

/// The answer to a send is taken by the pane it belongs to, not only by the
/// one with the keyboard.
#[test]
fn an_answered_send_settles_in_the_other_pane() {
    let (mut rig, ledger) = rig();
    ledger.live.store(true, Ordering::SeqCst);
    let (a, b) = (
        SessionKey::new("alpha", "one"),
        SessionKey::new("alpha", "two"),
    );
    for key in [&a, &b] {
        rig.desk().open_session(key);
        rig.settle("it is live", |desk| {
            (desk.tabs().active_tab())
                .is_some_and(|tab| tab.data.snapshot().status == ev_live::Status::Live)
        });
    }
    rig.key(
        ev_host::Key::Right,
        ev_host::Modifiers::META | ev_host::Modifiers::ALT,
        ev_host::code::ARROW_RIGHT,
    );
    assert_eq!(rig.desk().panes().panes().len(), 2);
    let sending = |desk: &mut ev_desk::app::Desk| {
        let at = desk.tabs().find(&b).unwrap();
        desk.tabs().get(at).unwrap().data.composer.sending()
    };
    ledger.unanswered.store(true, Ordering::SeqCst);
    rig.type_text("a question");
    rig.enter(false);
    rig.desk().open_session(&a);
    for _ in 0..50 {
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(rig.desk().active_key(), Some(&a));
    assert!(sending(rig.desk()));
    ledger.unanswered.store(false, Ordering::SeqCst);
    rig.settle("the send is done", |desk| !sending(desk));
}

#[test]
fn closing_a_pending_start_does_not_send_its_draft() {
    let (mut rig, ledger) = rig();
    ledger.hold.store(true, Ordering::SeqCst);
    rig.type_text("@code=git:https://github.com/acme/app.git#main review the checkout");
    rig.enter(false);
    rig.settle("the create is in progress", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    rig.click_label("Close Tab");
    assert!(rig.center_of("Discard draft").is_some());
    assert!(
        rig.desk()
            .start_message()
            .unwrap()
            .contains("review the checkout")
    );
    ledger.hold.store(false, Ordering::SeqCst);
    for _ in 0..20 {
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(ledger.sent.lock().unwrap().as_slice(), []);
    rig.click_label("Discard draft");
    assert!(rig.center_of("Preparing workspace").is_none());
    assert!(rig.desk().active_key().is_none());
    assert_eq!(ledger.sent.lock().unwrap().as_slice(), []);
}

#[test]
fn ready_mail_in_the_close_click_frame_does_not_send_the_draft() {
    let (mut rig, ledger) = rig();
    ledger.hold.store(true, Ordering::SeqCst);
    rig.type_text("@code=git:https://github.com/acme/app.git#main keep me unsent");
    rig.enter(false);
    rig.settle("launch is waiting for ready", |desk| {
        desk.pending_setup_shown("Resolving Git source code")
    });
    let id = ledger.volumes.lock().unwrap()[0].1.id.clone();
    let close = rig.center_of("Close Tab").unwrap();
    let click = |kind| {
        Event::Pointer(Pointer {
            kind,
            position: (close.x, close.y),
            button: Some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: ev_host::Time::default(),
        })
    };
    rig.send(click(PointerKind::Down));
    rig.pump();
    rig.send(click(PointerKind::Up));
    let waker = rig.script.host().waker();
    let key = SessionKey::new("alpha", &id);
    rig.desk().inbox().push(
        Mail::Created(
            id,
            Ok(ev_live::CreatedSession {
                key,
                incarnation: Some("fixture-incarnation".into()),
            }),
        ),
        &waker,
    );
    rig.pump();
    assert!(rig.center_of("Discard draft").is_some());
    assert!(rig.desk().active_key().is_none());
    rig.click_label("Discard draft");
    assert!(rig.desk().active_key().is_none());
    assert_eq!(sent(&ledger), []);
}

fn save_off_layout_draft(records: &ev_desk::record::Records, key: &SessionKey) {
    let (mut rig, _) = rig_with_records(Some(records.clone()));
    rig.desk().open_session(key);
    rig.pump();
    rig.cmd('l', code::L);
    rig.type_text("saved session draft");
    rig.click_label("Close Tab");
    rig.desk().shutdown();
}

#[test]
fn an_off_layout_saved_draft_stops_handoff_after_relaunch() {
    let dir = tempfile::tempdir().unwrap();
    let records = ev_desk::record::Records::new(dir.path());
    let key = SessionKey::new("alpha", "existing");
    save_off_layout_draft(&records, &key);
    let gate = Arc::new(ev_desk::record::DraftReadGate::default());
    let (mut rig, ledger) = rig_with_records(Some(records.with_draft_read_gate(Arc::clone(&gate))));
    assert!(rig.desk().tabs().is_empty());
    let (absent, retire_absent) = ev_live::DirectoryRoute::staged();
    *ledger.absent_route.lock().unwrap() = Some(absent);
    ledger.hold.store(true, Ordering::SeqCst);
    rig.type_text("@code=git:https://github.com/acme/app.git#main pending draft");
    rig.enter(false);
    rig.settle("the new launch is waiting for ready", |desk| {
        desk.pending_setup_shown("Resolving Git source code")
    });
    let id = ledger.volumes.lock().unwrap()[0].1.id.clone();
    let waker = rig.script.host().waker();
    // Simulate a ready answer whose destination already has local work.
    rig.desk().inbox().push(
        Mail::Created(
            id,
            Ok(ev_live::CreatedSession {
                key: key.clone(),
                incarnation: Some("fixture-incarnation".into()),
            }),
        ),
        &waker,
    );
    rig.pump();
    assert!(
        rig.desk()
            .start_failure()
            .is_some_and(|why| why.contains("already has a draft"))
    );
    assert_eq!(gate.started(), 0, "Ready must only consult metadata");
    assert_eq!(sent(&ledger), []);
    rig.desk().open_session(&key);
    rig.settle("the destination read is held", |_| gate.started() == 1);
    let other = SessionKey::new("alpha", "unrelated");
    rig.desk().open_session(&other);
    rig.pump();
    rig.cmd('l', code::L);
    rig.type_text("unrelated input");
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "unrelated input"
    );
    for n in 0..12 {
        rig.desk()
            .open_session(&SessionKey::new("alpha", &format!("pressure-{n}")));
    }
    assert!(
        rig.desk().tabs().find(&key).is_some(),
        "tab pressure must not evict the unresolved draft"
    );
    rig.desk().open_session(&key);
    assert_eq!(rig.desk().feed().unwrap().composer.field.text(), "");
    // Discovery registered beta, rotating the folder cache's shared absence
    // stamp, but alpha is still unregistered.
    retire_absent();
    let (absent, _) = ev_live::DirectoryRoute::staged();
    *ledger.absent_route.lock().unwrap() = Some(absent);
    gate.release();
    rig.settle("saved text is restored as the baseline", |desk| {
        desk.feed().unwrap().composer.field.text() == "saved session draft"
    });
    assert_eq!(gate.started(), 1);
    rig.click_label("app pending draft");
    assert!(
        rig.desk()
            .start_message()
            .unwrap()
            .contains("pending draft")
    );
    assert_eq!(sent(&ledger), []);
}

#[test]
fn direct_handoff_keeps_an_open_or_closed_session_draft() {
    for close in [false, true] {
        let (mut rig, ledger) = rig();
        ledger
            .failures
            .lock()
            .unwrap()
            .push_back(RequestError::Uncertain("lost create reply".into()));
        rig.type_text("home draft");
        rig.enter(false);
        rig.settle("the create reply is unknown", |desk| {
            desk.start_failure().is_some()
        });
        let id = created(&ledger)[0].1.id.clone();
        let key = SessionKey::new("alpha", &id);
        rig.desk().open_session(&key);
        rig.pump();
        rig.cmd('l', code::L);
        rig.type_text("existing session draft");
        if close {
            rig.click_label("Close Tab");
        }
        rig.cmd('n', code::N);
        let waker = rig.script.host().waker();
        rig.desk().inbox().push(
            Mail::Created(
                id,
                Ok(ev_live::CreatedSession {
                    key: key.clone(),
                    incarnation: Some("fixture-incarnation".into()),
                }),
            ),
            &waker,
        );
        rig.pump();
        assert!(
            rig.desk()
                .start_failure()
                .is_some_and(|why| why.contains("already has a draft"))
        );
        assert_eq!(rig.desk().start_message(), Some("home draft"));
        assert_eq!(sent(&ledger).len(), 0);
        rig.desk().open_session(&key);
        assert_eq!(
            rig.desk().feed().unwrap().composer.field.text(),
            "existing session draft"
        );
    }
}

#[test]
fn direct_handoff_checks_off_layout_saved_drafts_before_reading() {
    let dir = tempfile::tempdir().unwrap();
    let records = ev_desk::record::Records::new(dir.path());
    let key = SessionKey::new("alpha", "existing");
    save_off_layout_draft(&records, &key);
    let gate = Arc::new(ev_desk::record::DraftReadGate::default());
    let (mut rig, ledger) = rig_with_records(Some(records.with_draft_read_gate(Arc::clone(&gate))));
    ledger
        .failures
        .lock()
        .unwrap()
        .push_back(RequestError::Uncertain("lost create reply".into()));
    rig.type_text("home draft");
    rig.enter(false);
    rig.settle("the create reply is unknown", |desk| {
        desk.start_failure().is_some()
    });
    let id = created(&ledger)[0].1.id.clone();
    let waker = rig.script.host().waker();
    rig.desk().inbox().push(
        Mail::Created(
            id,
            Ok(ev_live::CreatedSession {
                key: key.clone(),
                incarnation: Some("fixture-incarnation".into()),
            }),
        ),
        &waker,
    );
    rig.pump();
    assert!(
        rig.desk()
            .start_failure()
            .is_some_and(|why| why.contains("already has a draft"))
    );
    assert_eq!(rig.desk().start_message(), Some("home draft"));
    assert_eq!(gate.started(), 0);
    assert_eq!(sent(&ledger).len(), 0);
    rig.desk().open_session(&key);
    rig.settle("the saved draft read is waiting", |_| gate.started() == 1);
    gate.release();
    rig.settle("the saved draft survives", |desk| {
        desk.feed().unwrap().composer.field.text() == "saved session draft"
    });
}

#[test]
fn a_replaced_route_rejects_a_held_saved_draft_read() {
    let dir = tempfile::tempdir().unwrap();
    let records = ev_desk::record::Records::new(dir.path());
    let key = SessionKey::new("alpha", "existing");
    save_off_layout_draft(&records, &key);
    let gate = Arc::new(ev_desk::record::DraftReadGate::default());
    let (mut rig, ledger) = rig_with_records(Some(records.with_draft_read_gate(Arc::clone(&gate))));
    let (route, retire) = ev_live::DirectoryRoute::staged();
    *ledger.route.lock().unwrap() = Some(route);
    rig.desk().open_session(&key);
    rig.settle("the original route's read is held", |_| gate.started() == 1);
    retire();
    let (replacement, _) = ev_live::DirectoryRoute::staged();
    *ledger.route.lock().unwrap() = Some(replacement);
    gate.release();
    deliver_saved_draft_reply(&mut rig);
    assert_eq!(rig.desk().feed().unwrap().composer.field.text(), "");
    rig.click_label("Close Tab");
    rig.desk().open_session(&key);
    rig.settle(
        "reopening reads the preserved draft on the new route",
        |desk| desk.feed().unwrap().composer.field.text() == "saved session draft",
    );
    assert_eq!(gate.started(), 2);
    assert_eq!(sent(&ledger), []);
}

#[test]
fn a_closed_session_draft_stops_the_pending_handoff() {
    let (mut rig, ledger) = rig();
    ledger.hold.store(true, Ordering::SeqCst);
    rig.type_text("@code=git:https://github.com/acme/app.git#main pending draft");
    rig.enter(false);
    rig.settle("setup owns the launch id", |desk| {
        desk.pending_setup_shown("Resolving Git source code")
    });
    let key = {
        let volumes = ledger.volumes.lock().unwrap();
        SessionKey::new(volumes[0].0.as_str(), volumes[0].1.id.as_str())
    };
    rig.desk().open_session(&key);
    rig.pump();
    rig.cmd('l', code::L);
    rig.type_text("saved session draft");
    rig.click_label("Close Tab");
    assert!(rig.desk().active_key().is_none());
    ledger.hold.store(false, Ordering::SeqCst);
    rig.settle("handoff reports the saved draft collision", |desk| {
        desk.start_failure()
            .is_some_and(|error| error.contains("already has a draft"))
    });
    assert!(
        rig.desk()
            .start_message()
            .unwrap()
            .contains("pending draft")
    );
    assert_eq!(sent(&ledger), []);
    rig.desk().open_session(&key);
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "saved session draft"
    );
}

#[test]
fn route_replacement_after_handoff_cannot_redirect_a_shell_draft() {
    let (mut rig, ledger) = rig();
    let (route, retire) = ev_live::DirectoryRoute::staged();
    *ledger.route.lock().unwrap() = Some(route);
    rig.desk()
        .stage_home(vec![Mention::Repository("acme/app".into())], "");
    rig.nudge();
    rig.type_text("!pwd");
    rig.enter(false);
    rig.settle("draft handed off while route is current", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.field.text() == "!pwd")
    });
    retire();
    let (replacement, _retire) = ev_live::DirectoryRoute::staged();
    *ledger.route.lock().unwrap() = Some(replacement);
    rig.cmd('l', code::L);
    rig.enter(false);
    rig.settle("original write refused", |desk| {
        desk.feed()
            .and_then(|f| f.composer.error())
            .is_some_and(|why| why.contains("original session connection changed"))
    });
    assert_eq!(rig.desk().feed().unwrap().composer.field.text(), "!pwd");
    assert_eq!(sent(&ledger), []);
}

#[test]
fn source_only_start_opens_without_waiting_on_or_sending_a_saved_draft() {
    let dir = tempfile::tempdir().unwrap();
    let records = ev_desk::record::Records::new(dir.path());
    let key = SessionKey::new("alpha", "existing");
    save_off_layout_draft(&records, &key);
    let gate = Arc::new(ev_desk::record::DraftReadGate::default());
    let (mut rig, ledger) = rig_with_records(Some(records.with_draft_read_gate(Arc::clone(&gate))));
    ledger.hold.store(true, Ordering::SeqCst);
    // a box of one pill: the source alone starts the session
    rig.type_text("@https://acme.atlassian.net/browse/APP-42 ");
    nothing_created(&ledger);
    rig.click_label("Start");
    // the pending row can paint before the worker records the request.
    rig.settle("source-only setup is pending and submitted", |desk| {
        desk.pending_setup_shown("Preparing workspace")
            && !ledger.volumes.lock().unwrap().is_empty()
    });
    assert_eq!(created(&ledger), []);
    let id = {
        let volumes = ledger.volumes.lock().unwrap();
        assert_eq!(volumes.len(), 1);
        assert_eq!(
            volumes[0].1.inputs,
            [ev_protocol::VolumeInput::parse(
                "APP-42=jira:https://acme.atlassian.net/browse/APP-42"
            )
            .unwrap()]
        );
        volumes[0].1.id.clone()
    };
    let waker = rig.script.host().waker();
    let inbox = rig.desk().inbox().clone();
    inbox.push(
        Mail::Created(
            id,
            Ok(ev_live::CreatedSession {
                key: key.clone(),
                incarnation: Some("fixture-incarnation".into()),
            }),
        ),
        &waker,
    );
    rig.settle("source-only Ready opens while the read is held", |desk| {
        desk.active_key() == Some(&key) && gate.started() == 1
    });
    assert_eq!(rig.desk().feed().unwrap().composer.field.text(), "");
    rig.cmd('l', code::L);
    rig.type_text("newer draft");
    gate.release();
    deliver_saved_draft_reply(&mut rig);
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "newer draft"
    );
    assert_eq!(sent(&ledger), [], "no first message");
}

fn deliver_saved_draft_reply(rig: &mut Rig) {
    let waker = rig.script.host().waker();
    let inbox = rig.desk().inbox().clone();
    // Wait for the actual reply without pumping, then deliver it to the tab.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let reply = loop {
        match inbox.pop() {
            Some(mail @ Mail::DraftRead(_, Ok(_))) => break mail,
            Some(mail) => inbox.push(mail, &waker),
            None => std::thread::sleep(std::time::Duration::from_millis(1)),
        }
        assert!(
            std::time::Instant::now() < until,
            "payload reply did not arrive"
        );
    };
    inbox.push(reply, &waker);
    rig.pump();
}

#[test]
fn sources_send_ordered_settings_and_retry_the_frozen_request_before_first_message() {
    let (mut rig, ledger) = rig();
    ledger.live.store(true, Ordering::SeqCst);
    rig.desk()
        .stage_home(vec![Mention::Machine("beta".into())], "");
    rig.nudge();
    rig.type_text("@repo:acme/app#topic");
    rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    assert_eq!(rig.desk().start_message(), Some(""));
    rig.type_text(
        "@code=git:https://github.com/acme/app.git#main @review=gh-pr:acme/app#42 \
         @ticket=jira:https://acme.atlassian.net/browse/APP-42 ",
    );
    assert_eq!(rig.desk().start_message(), Some("app app#42 APP-42 "));
    rig.click_label(LABELS);
    rig.type_text("release, backend");
    nothing_created(&ledger);
    rig.settle("beta settings are loaded", |desk| desk.start_lists_in());
    rig.click_label("base-model");
    rig.click_label("test-model");
    rig.click_label("medium");
    rig.click_label("high");
    rig.click_label("Permissions: ask");
    rig.click_label("Read-only");
    ledger
        .failures
        .lock()
        .unwrap()
        .push_back(RequestError::new("prepare failed"));
    rig.click_label("New session message");
    rig.cmd('e', code::E);
    rig.type_text("first message");
    assert!(
        rig.desk()
            .start_message()
            .is_some_and(|m| m.ends_with("first message"))
    );
    rig.enter(false);
    rig.settle("the failure is visible", |desk| {
        desk.start_failure().is_some()
    });
    assert!(
        rig.desk()
            .start_message()
            .is_some_and(|m| m.ends_with("first message"))
    );
    assert_eq!(ledger.sent.lock().unwrap().as_slice(), []);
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
    assert_eq!(
        request.settings,
        ev_protocol::Settings {
            provider: "codex".into(),
            model: "test-model".into(),
            effort: "high".into(),
            permissions: "read-only".into(),
        }
    );
    assert!(serde_json::to_value(request).unwrap().get("pod").is_none());
    assert_eq!(label_names(request.labels.as_ref()), ["backend", "release"]);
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
    drop(volumes);
    for _ in 0..5 {
        rig.pump();
    }
    let volumes = ledger.volumes.lock().unwrap();
    let request = &volumes[0].1;
    let sent = ledger.sent.lock().unwrap();
    assert!(
        matches!(&sent[..], [(key, Command::PlanQueue { expected_planning: false, text, .. })]
        if &*key.machine == "beta" && *key.id == request.id && text == "app app#42 APP-42 first message"),
        "unexpected first-message handoff: {sent:?}"
    );
}

#[test]
fn home_message_waits_for_the_follow_to_go_live() {
    let (mut rig, ledger) = rig();
    rig.type_text("first message");
    rig.enter(false);
    rig.settle("the new session opens", |desk| desk.active_key().is_some());
    for _ in 0..5 {
        rig.pump();
    }
    assert_eq!(sent(&ledger), []);
    // Start took it: the box is free, and leaving would keep the words
    let composer = &rig.desk().feed().unwrap().composer;
    assert_eq!(composer.field.text(), "");
    assert_eq!(composer.unsent_text(), "first message");
    ledger.live.store(true, Ordering::SeqCst);
    rig.settle("the live follow sends the message", |_| {
        !sent(&ledger).is_empty()
    });
    assert!(
        matches!(&sent(&ledger)[..], [Command::PlanQueue { expected_planning: false, text, .. }] if text == "first message")
    );
}

#[test]
fn text_typed_in_the_first_live_frame_is_not_part_of_the_plan_or_goal() {
    for command in ["plan", "goal"] {
        let (mut rig, ledger) = rig();
        rig.type_text(&format!("/{command} original"));
        rig.enter(false);
        rig.settle("the new session opens", |desk| desk.active_key().is_some());
        rig.cmd('l', code::L);
        let slot = rig.desk().feed().unwrap().slot().clone();
        let before = slot.generation();
        rig.queue_paste(Some("amended"), None);
        ledger.live.store(true, Ordering::SeqCst);
        common::connection_display::Harness::published(&slot, before, |snap| {
            snap.status == ev_live::Status::Live
        });
        rig.pump();
        rig.settle("what Start took is sent", |_| {
            sent(&ledger).iter().any(|sent| {
                matches!(
                    (command, sent),
                    ("plan", Command::Planning { enabled: true }) | ("goal", Command::Goal(_))
                )
            })
        });
        for _ in 0..5 {
            rig.pump();
        }
        assert_eq!(
            rig.desk().feed().unwrap().composer.field.text(),
            "amended",
            "{command}"
        );
        assert!(
            !format!("{:?}", sent(&ledger)).contains("amended"),
            "{command}: {:?}",
            sent(&ledger)
        );
    }
}

#[test]
fn home_auto_submits_an_indented_bang_as_the_first_message() {
    let (mut rig, ledger) = rig();
    ledger.live.store(true, Ordering::SeqCst);
    let draft = " !pwd";
    rig.type_text(draft);
    rig.enter(false);
    rig.settle("the indented message is sent", |_| {
        !ledger.sent.lock().expect("sent").is_empty()
    });
    let key = rig.desk().active_key().cloned().expect("a tab");
    let sent = ledger.sent.lock().expect("sent");
    assert!(
        matches!(&sent[..], [(k, Command::PlanQueue { expected_planning: false, text, .. })] if *k == key && text == draft),
        "{sent:?}"
    );
}

#[test]
fn home_handoff_of_a_shell_draft_requires_a_fresh_enter_in_the_session() {
    check_shell_handoff(false);
    check_shell_handoff(true);
}

fn check_shell_handoff(sourced: bool) {
    let (mut rig, ledger) = rig();
    if sourced {
        rig.desk()
            .stage_home(vec![Mention::Repository("acme/app".into())], "");
        rig.nudge();
    }
    let draft = "!pwd  ";
    rig.type_text(draft);
    rig.enter(false);
    rig.settle("the session composer presents shell mode", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.field.text() == draft)
    });
    assert!(rig.center_of("Shell mode").is_some());
    assert_eq!(ledger.sent.lock().expect("sent").as_slice(), []);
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
    assert_eq!(created(&ledger), [], "nothing was sent");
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
    // New session in the sidebar's header is Home
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.click_label("New session");
    assert_eq!(page(&mut rig), Some("home"));
    cmd_shift(&mut rig, 'n', code::N);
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
    rig.click_label("Filter sessions");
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
    ledger.live.store(true, Ordering::SeqCst);
    cmd_shift(&mut rig, 'n', code::N);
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
            .any(|(_, c)| matches!(c, Command::PlanQueue { expected_planning: false, text, .. } if text == "half a thought"))
    });
}

#[test]
fn a_home_tab_outlives_its_neighbor_and_becomes_the_session_it_started() {
    use ev_desk::keys::{Action, PaneAction};
    let (mut rig, ledger) = rig();
    ledger.live.store(true, Ordering::SeqCst);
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
            |(_, c)| matches!(c, Command::PlanQueue { expected_planning: false, text, .. } if text == "keep this first message"),
        )
    });
}

/// A look at another tab while the session is made loses nothing: Home
/// stays with its words, and the message goes out.
#[test]
fn a_first_message_goes_out_when_the_reader_shows_another_tab_meanwhile() {
    let (mut rig, ledger) = rig();
    ledger.live.store(true, Ordering::SeqCst);
    let first = SessionKey::new("alpha", "first");
    rig.desk().open_session(&first);
    rig.desk().open_details_view();
    rig.nudge();
    let details = rig.desk().views().find_details(&first).expect("Details");
    for view in [false, true] {
        let before = sent(&ledger).len();
        ledger.hold.store(true, Ordering::SeqCst);
        rig.cmd('n', code::N);
        rig.type_text("keep this first message");
        rig.enter(false);
        assert_eq!(page(&mut rig), Some("starting"));
        if view {
            rig.desk().show_view(details);
        } else {
            let at = rig.desk().tabs().find(&first).expect("the first tab");
            rig.desk().activate_tab(at);
        }
        rig.nudge();
        assert_eq!(page(&mut rig), Some("starting"), "view: {view}");
        ledger.hold.store(false, Ordering::SeqCst);
        rig.settle("the message is sent", |_| sent(&ledger).len() == before + 1);
        assert_eq!(rig.desk().active_key(), Some(&first), "view: {view}");
    }
}

/// Words on Home stay in their tab when another one is shown; a blank
/// Home, or the directory page, still makes way.
#[test]
fn only_a_page_without_words_closes_when_another_tab_is_shown() {
    let (mut rig, _ledger) = rig();
    let first = SessionKey::new("alpha", "first");
    rig.desk().open_session(&first);
    rig.desk().open_directory_page();
    rig.nudge();
    rig.desk().activate_tab(0);
    assert_eq!(page(&mut rig), None);
    for (words, left) in [("", None), ("half a thought", Some("home"))] {
        rig.cmd('n', code::N);
        rig.type_text(words);
        let at = rig.desk().tabs().find(&first).expect("the first tab");
        rig.desk().activate_tab(at);
        rig.nudge();
        assert_eq!(page(&mut rig), left, "{words:?}");
    }
    // Home is behind the conversation, whose box has the keyboard
    rig.cmd('l', code::L);
    rig.type_text("for the session");
    assert_eq!(rig.composer_text(), "for the session");
    assert_eq!(rig.desk().start_message(), Some("half a thought"));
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
    check_plan_handoff(false);
    check_plan_handoff(true);
}

fn check_plan_handoff(sourced: bool) {
    let (mut rig, ledger) = rig();
    ledger.live.store(true, Ordering::SeqCst);
    if sourced {
        rig.desk()
            .stage_home(vec![Mention::Repository("acme/app".into())], "");
        rig.nudge();
    }
    rig.type_text("/plan fix the build");
    // as in a session's box: the command leaves the text, the box keeps
    // the words and says the mode by its color and placeholder alone
    assert_eq!(rig.desk().start_message(), Some("fix the build"));
    assert_eq!(rig.desk().start_aim(), Some(Aim::Plan));
    rig.enter(false);
    rig.settle("the session plans the first message", |_| {
        sent(&ledger).iter().any(|c| {
            matches!(
                c,
                Command::PlanQueue {
                    expected_planning: true,
                    ..
                }
            )
        })
    });
    let sent = sent(&ledger);
    assert!(
        matches!(
            &sent[..],
            [Command::Planning { enabled: true }, Command::PlanQueue { expected_planning: true, text, .. }]
                if text == "fix the build"
        ),
        "Plan mode first, then the words, never `/plan`: {sent:?}"
    );
}

#[test]
fn home_takes_goal_as_a_mode_and_its_words_become_the_goal() {
    check_goal_handoff(false);
    check_goal_handoff(true);
}

fn check_goal_handoff(sourced: bool) {
    let (mut rig, ledger) = rig();
    ledger.live.store(true, Ordering::SeqCst);
    if sourced {
        rig.desk()
            .stage_home(vec![Mention::Repository("acme/app".into())], "");
        rig.nudge();
    }
    rig.type_text("/goal ship the release");
    assert_eq!(rig.desk().start_message(), Some("ship the release"));
    assert_eq!(rig.desk().start_aim(), Some(Aim::Goal));
    rig.enter(false);
    rig.settle("the goal is set", |_| !sent(&ledger).is_empty());
    let sent = sent(&ledger);
    assert!(
        matches!(
            &sent[..],
            [Command::Goal(ev_live::GoalCommand::Set {
                expect: ev_protocol::command::ExpectGoal::Absent {},
                take_control: false,
                ..
            })]
        ),
        "the words are the goal, not a message: {sent:?}"
    );
}

#[test]
fn backspace_in_homes_empty_box_leaves_its_mode() {
    let (mut rig, ledger) = rig();
    ledger.live.store(true, Ordering::SeqCst);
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
        matches!(&sent[..], [Command::PlanQueue { expected_planning: false, text, .. }] if text == "plain words"),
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
    // Enter put the caret in the token: the strip drawn under it says why
    // it cannot start, and the footer no longer does
    let drawn = labels(&rig);
    assert!(
        drawn
            .iter()
            .any(|l| l == "\u{201c}tip\u{201d} is not a pull request number"),
        "{drawn:?}"
    );
    assert!(
        !drawn
            .iter()
            .any(|l| l == "Fix the red reference, or esc on it"),
        "{drawn:?}"
    );
}

#[test]
fn a_broken_reference_pasted_with_enter_in_one_frame_does_not_start() {
    use ev_host::{KeyEvent, KeyState, TextEvent, Time};

    let (mut rig, ledger) = rig();
    rig.send(Event::Text(
        TextEvent::Commit("review @gh-pr:cirocosta/ev#tip ".into()),
        Time::default(),
    ));
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::Enter).with_code(code::RETURN),
    ));
    rig.pump();
    nothing_created(&ledger);
    assert_eq!(
        rig.desk().start_message(),
        Some("review @gh-pr:cirocosta/ev#tip ")
    );
}

#[test]
fn start_is_refused_with_a_broken_reference_under_the_caret() {
    let (mut rig, ledger) = rig();
    rig.type_text("review @gh-pr:cirocosta/ev#tip");
    assert_eq!(rig.desk().home_broken(), (1, 0));
    rig.click_label("Start");
    nothing_created(&ledger);
    assert_eq!(
        rig.desk().start_message(),
        Some("review @gh-pr:cirocosta/ev#tip")
    );
}

/// Every label the window drew in the last frame.
fn labels(rig: &Rig) -> Vec<String> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .map(|n| n.label().to_owned())
        .filter(|l| !l.is_empty())
        .collect()
}

#[test]
fn a_broken_reference_still_blocks_start_after_home_reopens() {
    let (mut rig, ledger) = rig();
    rig.type_text("review @gh-pr:cirocosta/ev#tip now");
    assert!(rig.rect_of("Fix the red reference, or esc on it").is_some());
    // Home's tab closes and opens again with its words and pills kept
    rig.desk().run(ev_desk::keys::Action::CloseTab);
    rig.pump();
    rig.cmd('n', code::N);
    rig.pump();
    assert_eq!(
        rig.desk().start_message(),
        Some("review @gh-pr:cirocosta/ev#tip now")
    );
    assert!(
        rig.rect_of("Fix the red reference, or esc on it").is_some(),
        "the reopened page still knows the reference is broken"
    );
    rig.click_label("Start");
    rig.pump();
    nothing_created(&ledger);
}

#[test]
fn sources_started_with_come_back_first_on_a_bare_at() {
    let (mut rig, ledger) = rig();
    rig.type_text("port the cache from @cirocosta/ev-fonts ");
    rig.click_label("Start");
    rig.settle("the session with the source opens", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    rig.settle("the session tab", |desk| desk.active_key().is_some());
    // a new Home: a bare @ offers the repository used before, first
    rig.cmd('n', code::N);
    rig.pump();
    rig.type_text("now @");
    let rows = rig
        .desk()
        .start_picker()
        .map(|(rows, _)| rows)
        .unwrap_or_default();
    assert_eq!(
        rows.first().map(String::as_str),
        Some("cirocosta/ev-fonts"),
        "{rows:?}"
    );
    // Enter takes it: a pill at once
    rig.enter(false);
    assert_eq!(rig.desk().start_message(), Some("now ev-fonts "));
}

/// The repository, branch, folder and pull request of the `n`th input
/// sent.
fn sent_input(ledger: &Ledger, n: usize) -> (String, String, String, String) {
    let volumes = ledger.volumes.lock().unwrap();
    let input = &volumes[n].1.inputs[0];
    (
        input.repository.clone(),
        input.branch.clone(),
        input.name.clone(),
        input.pull_request.clone(),
    )
}

fn branch_123(repository: &str) -> (String, String, String, String) {
    (
        repository.to_owned(),
        "123".to_owned(),
        "app".to_owned(),
        String::new(),
    )
}

#[test]
fn a_numeric_branch_comes_back_from_recents_as_that_branch() {
    let (mut rig, ledger) = rig();
    rig.type_text("look at @git:https://github.com/acme/app.git#123 ");
    rig.click_label("Start");
    rig.settle("the inputs were sent", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    assert_eq!(
        sent_input(&ledger, 0),
        branch_123("https://github.com/acme/app.git")
    );
    rig.settle("the session tab", |desk| desk.active_key().is_some());
    // a new Home: the recent puts back branch 123, not pull request #123
    rig.cmd('n', code::N);
    rig.pump();
    rig.type_text("again @");
    rig.enter(false);
    rig.click_label("Start");
    rig.settle("the second inputs were sent", |_| {
        ledger.volumes.lock().unwrap().len() == 2
    });
    assert_eq!(
        sent_input(&ledger, 1),
        branch_123("https://github.com/acme/app.git")
    );
}

#[test]
fn an_old_numeric_branch_recent_stays_distinct_from_a_pull_request() {
    // a recent saved before the fix, with a real pull request beside it
    let ledger = Arc::new(Ledger::default());
    let mut setup = Setup::new(Arc::new(Starter(Arc::clone(&ledger))));
    setup.restored.sidebar_open = true;
    let recent = |token: &str, label: &str, kind: RecentKind, url: &str, used| {
        ev_desk::record::workbench::RecentSource {
            token: token.into(),
            label: label.into(),
            kind,
            url: url.into(),
            used,
        }
    };
    setup.restored.home = Some(ev_desk::record::workbench::HomePicks {
        recent: vec![
            recent(
                "app=acme/app#123",
                "acme/app",
                RecentKind::Repository,
                "https://github.com/acme/app.git",
                2,
            ),
            recent(
                "acme/app#7",
                "app#7",
                RecentKind::Pull,
                "https://github.com/acme/app/pull/7",
                1,
            ),
        ],
        ..Default::default()
    });
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("both machines are known", |desk| {
        desk.sidebar().snapshot().machines.len() == 2
    });
    rig.type_text("old @");
    let rows = rig
        .desk()
        .start_picker()
        .map(|(rows, _)| rows)
        .unwrap_or_default();
    assert_eq!(rows[..2], ["acme/app", "app#7"], "{rows:?}");
    rig.enter(false);
    rig.click_label("Start");
    rig.settle("the inputs were sent", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    assert_eq!(
        sent_input(&ledger, 0),
        branch_123("https://github.com/acme/app.git")
    );
    rig.settle("the session tab", |desk| desk.active_key().is_some());
    // the pull request recent is still a pull request
    rig.cmd('n', code::N);
    rig.pump();
    rig.type_text("pr @");
    let rows = rig
        .desk()
        .start_picker()
        .map(|(rows, _)| rows)
        .unwrap_or_default();
    assert_eq!(
        rows[..2],
        ["acme/app", "app#7"],
        "one row per source: {rows:?}"
    );
    rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
    rig.enter(false);
    rig.click_label("Start");
    rig.settle("the second inputs were sent", |_| {
        ledger.volumes.lock().unwrap().len() == 2
    });
    let (_, _, name, pull_request) = sent_input(&ledger, 1);
    assert_eq!(
        (name.as_str(), pull_request.as_str()),
        ("pr-7", "https://github.com/acme/app/pull/7")
    );
}

#[test]
fn a_pinned_commit_reaches_the_create_request_after_its_folder_is_renamed() {
    let (mut rig, ledger) = rig();
    let commit = "0123456789abcdef0123456789abcdef01234567";
    rig.type_text(&format!(
        "@git:https://github.com/acme/app.git#main#{commit} "
    ));
    // onto the pill, open its editor, rename the folder
    rig.key(Key::Left, Modifiers::NONE, code::ARROW_LEFT);
    rig.key(Key::Left, Modifiers::NONE, code::ARROW_LEFT);
    rig.enter(false);
    rig.pump();
    rig.cmd('a', code::A);
    rig.type_text("code");
    rig.enter(false);
    rig.pump();
    rig.click_label("Start");
    rig.settle("the inputs were sent", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    let volumes = ledger.volumes.lock().unwrap();
    let input = &volumes[0].1.inputs[0];
    assert_eq!(
        (
            input.name.as_str(),
            input.repository.as_str(),
            input.branch.as_str(),
            input.commit.as_str()
        ),
        ("code", "https://github.com/acme/app.git", "main", commit)
    );
}

#[test]
fn start_takes_a_last_reference_that_nothing_follows() {
    for by_mouse in [true, false] {
        let (mut rig, ledger) = rig();
        rig.type_text("review @cirocosta/ev");
        nothing_created(&ledger);
        if by_mouse {
            // the button sends what the text says, the last reference too
            rig.click_label("Start");
        } else {
            // Enter in the reference attaches it first, in sight
            rig.enter(false);
            assert_eq!(rig.desk().start_message(), Some("review ev "));
            assert_eq!(ledger.volumes.lock().unwrap().as_slice(), []);
            rig.enter(false);
        }
        rig.settle("the inputs were sent", |_| {
            !ledger.volumes.lock().unwrap().is_empty()
        });
        let volumes = ledger.volumes.lock().unwrap();
        let inputs = &volumes[0].1.inputs;
        assert_eq!(inputs.len(), 1, "by mouse: {by_mouse}");
        assert_eq!(inputs[0].repository, "https://github.com/cirocosta/ev.git");
    }
}

#[test]
fn a_source_typed_while_the_session_is_made_stays_words_of_the_draft() {
    let (mut rig, ledger) = rig();
    ledger.live.store(true, Ordering::SeqCst);
    rig.type_text("@acme/app ");
    ledger.hold.store(true, Ordering::SeqCst);
    rig.click_label("Start");
    rig.settle("the create is asked", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    // the request is fixed: what is typed now adds no source to it
    rig.type_text("compare with @acme/lib please");
    assert_eq!(
        rig.desk().pending_composer().unwrap().field.text(),
        "compare with @acme/lib please",
        "no pill while the session is made"
    );
    rig.enter(false);
    ledger.hold.store(false, Ordering::SeqCst);
    rig.settle("the first message is sent", |_| {
        !ledger.sent.lock().unwrap().is_empty()
    });
    let volumes = ledger.volumes.lock().unwrap();
    assert_eq!(volumes.len(), 1);
    let names: Vec<_> = volumes[0]
        .1
        .inputs
        .iter()
        .map(|i| i.name.as_str())
        .collect();
    assert_eq!(names, ["app"]);
    let sent = ledger.sent.lock().unwrap();
    assert!(
        matches!(&sent[..], [(_, Command::PlanQueue { expected_planning: false, text, .. })]
            if text == "compare with @acme/lib please"),
        "{sent:?}"
    );
}

#[test]
fn undo_and_redo_of_a_pill_keep_its_source() {
    let (mut rig, ledger) = rig();
    rig.type_text("review @cirocosta/ev ");
    assert_eq!(rig.desk().start_message(), Some("review ev "));
    // Cmd-Z gives the token back, Shift-Cmd-Z the pill
    rig.cmd('z', code::Z);
    assert_eq!(rig.desk().start_message(), Some("review @cirocosta/ev "));
    cmd_shift(&mut rig, 'z', code::Z);
    assert_eq!(rig.desk().start_message(), Some("review ev "));
    rig.type_text("now");
    rig.click_label("Start");
    rig.settle("the inputs were sent", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    let volumes = ledger.volumes.lock().unwrap();
    let inputs = &volumes[0].1.inputs;
    assert_eq!(inputs.len(), 1, "the redone pill is a source");
    assert_eq!(inputs[0].repository, "https://github.com/cirocosta/ev.git");
}

#[test]
fn two_sources_with_one_short_name_get_two_folders_and_a_rename_cannot_collide() {
    let (mut rig, ledger) = rig();
    rig.type_text("compare @acme/app with @other/app ");
    // onto the second pill: its editor refuses the first one's folder
    rig.key(Key::Left, Modifiers::NONE, code::ARROW_LEFT);
    rig.key(Key::Left, Modifiers::NONE, code::ARROW_LEFT);
    rig.enter(false);
    rig.pump();
    rig.cmd('a', code::A);
    rig.type_text("app");
    rig.enter(false);
    rig.pump();
    let drawn = labels(&rig);
    assert!(
        drawn.iter().any(|l| l == "Another source is already ./app"),
        "{drawn:?}"
    );
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.pump();
    rig.click_label("Start");
    rig.settle("the inputs were sent", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    let volumes = ledger.volumes.lock().unwrap();
    let got: Vec<_> = volumes[0]
        .1
        .inputs
        .iter()
        .map(|i| (i.name.as_str(), i.repository.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("app", "https://github.com/acme/app.git"),
            ("other-app", "https://github.com/other/app.git")
        ]
    );
}

#[test]
fn an_ordinary_edit_that_reads_like_a_redo_attaches_nothing() {
    let (mut rig, ledger) = rig();
    rig.type_text("review @cirocosta/ev ");
    rig.cmd('z', code::Z);
    assert_eq!(rig.desk().start_message(), Some("review @cirocosta/ev "));
    // the words typed over the token, not a redo
    rig.cmd('a', code::A);
    rig.type_text("review ev ");
    assert_eq!(rig.desk().start_message(), Some("review ev "));
    rig.click_label("Start");
    rig.settle("the session is asked for", |_| {
        !ledger.created.lock().unwrap().is_empty() || !ledger.volumes.lock().unwrap().is_empty()
    });
    assert!(
        ledger.volumes.lock().unwrap().is_empty(),
        "no repository is copied"
    );
}

#[test]
fn a_pill_follows_text_added_before_it_outside_the_field() {
    let (mut rig, _ledger) = rig();
    rig.type_text("see @acme/app ");
    assert_eq!(rig.desk().start_message(), Some("see app "));
    // the + adds an @ at the caret, outside the field's own typing
    rig.key(Key::Home, Modifiers::NONE, code::HOME);
    rig.click_label("Add context");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.pump();
    assert_eq!(rig.desk().start_message(), Some("@see app "));
    // Backspace right after the pill takes the pill, not its old place
    rig.key(Key::End, Modifiers::NONE, code::END);
    rig.key(Key::Backspace, Modifiers::NONE, code::BACKSPACE);
    rig.key(Key::Backspace, Modifiers::NONE, code::BACKSPACE);
    rig.pump();
    assert_eq!(rig.desk().start_message(), Some("@see "));
}

#[test]
fn an_arrow_up_into_a_pill_does_not_open_its_editor() {
    let (mut rig, _ledger) = rig();
    rig.type_text("see @acme/app ");
    rig.enter(true);
    // the second line's caret sits under the pill's middle
    rig.type_text("see ap");
    rig.key(Key::Up, Modifiers::NONE, code::ARROW_UP);
    rig.pump();
    assert!(
        rig.rect_of("Done").is_none(),
        "an arrow is no click: the pill's editor stays shut"
    );
    // a click inside the pill still opens it: the pill has no node of
    // its own, so walk clicks along the first line until one lands on it
    let (x, y, _, _) = rig
        .rect_of("Describe a task or ask a question")
        .expect("the message field");
    let opened = (0_u16..120).any(|step| {
        rig.click(x + 2.0 * f32::from(step), y + 12.0);
        rig.pump();
        rig.rect_of("Done").is_some()
    });
    assert!(opened, "a click on the pill opens its editor");
}

#[test]
fn a_reference_is_not_attached_while_an_input_method_composes() {
    use ev_host::{TextEvent, Time};
    let (mut rig, _ledger) = rig();
    rig.type_text("see @acme/app");
    // marked text that starts with a space would end the token
    rig.send(Event::Text(
        TextEvent::Compose {
            text: " ni".to_owned(),
            selection: (3, 3),
            replacement: None,
        },
        Time::default(),
    ));
    rig.pump();
    assert_eq!(
        rig.desk().start_message(),
        Some("see @acme/app ni"),
        "the token stays words while the input method composes"
    );
    // the committed text attaches it
    rig.send(Event::Text(
        TextEvent::Commit(" 你".to_owned()),
        Time::default(),
    ));
    rig.pump();
    assert_eq!(rig.desk().start_message(), Some("see app 你"));
}

#[test]
fn a_recent_source_pinned_otherwise_is_still_offered_beside_its_pill() {
    let (mut rig, ledger) = rig();
    rig.type_text("look at @acme/app#dev ");
    rig.click_label("Start");
    rig.settle("the session with the source opens", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    rig.settle("the session tab", |desk| desk.active_key().is_some());
    let rows = |rig: &mut Rig| {
        rig.desk()
            .start_picker()
            .map(|(rows, _)| rows)
            .unwrap_or_default()
    };
    // the default branch attached: the dev branch is another source
    rig.cmd('n', code::N);
    rig.pump();
    rig.type_text("now @acme/app and @");
    assert_eq!(rows(&mut rig).first().map(String::as_str), Some("acme/app"));
    // the same pin attached: it is not offered again
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.cmd('a', code::A);
    rig.type_text("later @acme/app#dev please @");
    assert_ne!(rows(&mut rig).first().map(String::as_str), Some("acme/app"));
}

#[test]
fn escape_keeps_one_reference_as_text_not_the_same_words_elsewhere() {
    let (mut rig, ledger) = rig();
    rig.type_text("compare @acme/app");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.type_text(" with @acme/app ");
    // the first stays words, the second, the same words, is a pill
    assert_eq!(
        rig.desk().start_message(),
        Some("compare @acme/app with app ")
    );
    rig.click_label("Start");
    rig.settle("the inputs were sent", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    assert_eq!(ledger.volumes.lock().unwrap()[0].1.inputs.len(), 1);
}

#[test]
fn a_mention_and_a_pill_of_one_repository_send_it_once_and_a_folder_clash_sends_nothing() {
    use ev_desk::mention::Mention;
    // the same repository mentioned and pilled: one input
    let (mut first, ledger) = rig();
    let rig_one = &mut first;
    rig_one
        .desk()
        .stage_home(vec![Mention::Repository("acme/app".into())], "");
    rig_one.nudge();
    rig_one.type_text("fix @acme/app ");
    rig_one.click_label("Start");
    rig_one.settle("the inputs were sent", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    let names: Vec<String> = ledger.volumes.lock().unwrap()[0]
        .1
        .inputs
        .iter()
        .map(|i| i.name.clone())
        .collect();
    assert_eq!(names, ["app"]);
    // another repository under the same folder: nothing is sent, and the
    // reader is told how to fix it
    let (mut second, ledger) = rig();
    let rig = &mut second;
    rig.desk()
        .stage_home(vec![Mention::Repository("acme/app".into())], "");
    rig.nudge();
    rig.type_text("compare ");
    rig.type_text("@app=git:https://example.com/other/app.git ");
    rig.click_label("Start");
    rig.pump();
    nothing_created(&ledger);
    assert_eq!(ledger.volumes.lock().unwrap().as_slice(), []);
    assert!(
        rig.desk().notice().is_some_and(|n| n.contains("./app")),
        "{:?}",
        rig.desk().notice()
    );
}

/// The key Home's screen reader snapshot gives the node named `base`.
fn reader_key(rig: &Rig, base: u64) -> u64 {
    rig.script
        .window(rig.window)
        .and_then(|w| w.semantics().cloned())
        .and_then(|s| {
            s.nodes
                .iter()
                .find(|n| ev_desk::home_semantics::base(n.key) == base)
                .map(|n| n.key)
        })
        .expect("Home published its snapshot")
}

#[test]
fn a_reader_press_on_start_while_a_launch_runs_starts_nothing_later() {
    use ev_desk::home_semantics::START;
    let (mut rig, ledger) = rig();
    rig.type_text("fix @acme/app ");
    let start = reader_key(&rig, START);
    ledger
        .failures
        .lock()
        .unwrap()
        .push_back(RequestError::new("no room"));
    ledger.hold.store(true, Ordering::SeqCst);
    rig.click_label("Start");
    rig.pump();
    // the reader presses Start during the launch; the launch then fails
    // and its answer waits for the next build
    rig.send(Event::Semantic {
        key: start,
        action: ev_host::SemanticAction::Press,
    });
    ledger.hold.store(false, Ordering::SeqCst);
    std::thread::sleep(std::time::Duration::from_millis(100));
    rig.settle("the refusal shows", |desk| desk.start_failure().is_some());
    for _ in 0..4 {
        rig.pump();
    }
    assert_eq!(
        ledger.volumes.lock().unwrap().len(),
        1,
        "the press during the launch was not kept for later"
    );
}

#[test]
fn a_reader_element_of_a_started_draft_cannot_start_the_next() {
    use ev_desk::home_semantics::START;
    let (mut rig, ledger) = rig();
    rig.type_text("first task");
    let old = reader_key(&rig, START);
    rig.send(Event::Semantic {
        key: old,
        action: ev_host::SemanticAction::Press,
    });
    rig.settle("the first session is made", |_| {
        ledger.created.lock().unwrap().len() == 1
    });
    rig.settle("the session tab", |desk| desk.active_key().is_some());
    rig.cmd('n', code::N);
    rig.pump();
    rig.type_text("second task");
    assert_ne!(reader_key(&rig, START), old, "a new draft, new keys");
    rig.send(Event::Semantic {
        key: old,
        action: ev_host::SemanticAction::Press,
    });
    for _ in 0..6 {
        rig.pump();
    }
    assert_eq!(
        ledger.created.lock().unwrap().len(),
        1,
        "the old draft's Start acts on nothing"
    );
    assert_eq!(rig.desk().start_message(), Some("second task"));
}

fn edit_recorded_sources(inputs: &[ev_protocol::VolumeInput], message: &str) -> (Rig, Arc<Ledger>) {
    edit_recorded_with_records(inputs, message, None)
}

fn edit_recorded_with_records(
    inputs: &[ev_protocol::VolumeInput],
    message: &str,
    records: Option<ev_desk::record::Records>,
) -> (Rig, Arc<Ledger>) {
    use serde_json::json;
    let mut journal = common::events::Journal::new(
        json!({"id":"failed", "volume":{"handle":"h", "requested":inputs}}),
    );
    if !message.is_empty() {
        journal.push(
            1,
            "input",
            json!({"id":"first", "mode":"queue", "text":message}),
        );
    }
    journal.push(
        2,
        "workspace_error",
        json!({"phase":"fetch", "message":"Configure github.json to fetch this source"}),
    );
    let ledger = Arc::new(Ledger {
        live: AtomicBool::new(true),
        failed_journal: journal
            .text()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect(),
        ..Ledger::default()
    });
    let (mut rig, ledger) = rig_over(ledger, records);
    rig.desk().open_session(&SessionKey::new("alpha", "failed"));
    rig.until_shown("Edit sources");
    rig.click_label("Edit sources");
    nothing_created(&ledger);
    assert_eq!(sent(&ledger), [] as [Command; 0]);
    (rig, ledger)
}

#[test]
fn cleared_recovery_ends_only_when_home_is_put_away() {
    let inputs = [ev_protocol::VolumeInput::parse(GIT).unwrap()];
    let (mut rig, ledger) = edit_recorded_sources(&inputs, "");
    rig.click_label("code");
    rig.click_label("Remove");
    rig.until_gone("code");
    assert!(rig.rect_of("Add context").is_none());
    rig.cmd('w', code::W);
    assert_ne!(page(&mut rig), Some("home"));
    rig.cmd('n', code::N);
    rig.until_shown("New session message");
    rig.type_text("@acme/new ");
    assert_eq!(rig.desk().start_message(), Some("new "));
    rig.until_shown("Add context");
    nothing_created(&ledger);
}

#[test]
fn putting_away_a_literal_prompt_without_sources_keeps_it_literal() {
    let inputs = [ev_protocol::VolumeInput::parse(GIT).unwrap()];
    let (mut rig, ledger) = edit_recorded_sources(&inputs, "");
    rig.click_label("code");
    rig.click_label("Remove");
    rig.until_gone("code");
    rig.click_label("New session message");
    rig.type_text("@acme/literal ");
    assert_eq!(rig.desk().start_message(), Some("@acme/literal "));
    rig.cmd('w', code::W);
    assert_ne!(page(&mut rig), Some("home"));
    rig.cmd('n', code::N);
    rig.until_shown("New session message");
    assert_eq!(rig.desk().start_message(), Some("@acme/literal "));
    assert!(rig.rect_of("Add context").is_none());
    nothing_created(&ledger);
}

#[test]
fn recovered_items_publish_their_clipped_buttons_even_when_only_context_scrolls() {
    use ev_desk::home_semantics::pill_key;
    let inputs = [GIT, PR, JIRA].map(|s| ev_protocol::VolumeInput::parse(s).unwrap());
    let (mut rig, _) = edit_recorded_sources(&inputs, "ok");
    let check = |rig: &Rig| {
        let semantics = rig.script.window(rig.window).unwrap().semantics().unwrap();
        for (id, label) in ["code", "review", "ticket"].into_iter().enumerate() {
            let button = rig
                .script
                .handler()
                .geometry()
                .iter()
                .find(|n| n.label() == label && n.focusable())
                .unwrap();
            let visible = button.rect().intersect(button.clip());
            let item = semantics
                .nodes
                .iter()
                .find(|n| ev_desk::home_semantics::base(n.key) == pill_key(id as u64))
                .unwrap();
            let want = if visible.is_empty() {
                (0., 0., 0., 0.)
            } else {
                (visible.x, visible.y, visible.w, visible.h)
            };
            assert_eq!(
                (item.rect.x, item.rect.y, item.rect.width, item.rect.height),
                want,
                "{label}"
            );
        }
    };
    check(&rig);
    rig.resize(640., 420.);
    check(&rig);
    let button = rig
        .script
        .handler()
        .geometry()
        .iter()
        .find(|n| n.label() == "code")
        .unwrap();
    let before = button.rect();
    let clip = button.clip();
    assert!(before.intersect(clip).h < before.h);
    rig.send(Event::Scroll(
        Scroll::new((0., -32.), ScrollUnit::Pixels)
            .with_position((clip.x + clip.w / 2., clip.y + clip.h / 2.)),
    ));
    rig.pump();
    check(&rig);
    assert_ne!(rig.rect_of("code").unwrap().1, before.y);

    let snapshot = rig
        .script
        .window(rig.window)
        .unwrap()
        .semantics()
        .unwrap()
        .clone();
    assert!(rig.nudge() > 0);
    assert!(Arc::ptr_eq(
        &snapshot,
        rig.script.window(rig.window).unwrap().semantics().unwrap()
    ));
}

#[test]
fn edit_recorded_pr_resubmits_its_source_and_queued_message() {
    let inputs = [ev_protocol::VolumeInput::parse(
        "pr-2373=github-pr:https://github.com/cirocosta/ev/pull/2373",
    )
    .unwrap()];
    let message = "ev#2373 review ev#2373 and keep @acme/literal";
    let (mut rig, ledger) = edit_recorded_sources(&inputs, message);
    assert_eq!(rig.desk().start_message(), Some(message));
    rig.click_label("Start");
    rig.settle("the new session receives the queued message", |_| {
        !sent(&ledger).is_empty()
    });
    assert_eq!(ledger.volumes.lock().unwrap()[0].1.inputs, inputs);
    assert_eq!(created(&ledger), [] as [(String, Create); 0]);
    assert!(matches!(&sent(&ledger)[..], [Command::PlanQueue {text, ..}] if text == message));
}

#[test]
fn edit_recorded_pins_and_jira_without_parsing_the_prompt() {
    let inputs = ["code=git:https://github.com/acme/app.git#release/v2#0123456789012345678901234567890123456789", JIRA].map(|s| ev_protocol::VolumeInput::parse(s).unwrap());
    let message = "  literal app, APP-42 and @git: not another source\n\n@acme/app ";
    let dir = tempfile::tempdir().unwrap();
    let records = ev_desk::record::Records::new(dir.path());
    let (rig, ledger) = edit_recorded_with_records(&inputs, message, Some(records.clone()));
    quit_host(rig);
    let (mut rig, ledger) = rig_over(ledger, Some(records));
    rig.desk().open_home();
    rig.nudge();
    assert_eq!(rig.desk().start_message(), Some(message));
    nothing_created(&ledger);
    rig.click_label("Start");
    rig.settle("the new session receives the literal message", |_| {
        !sent(&ledger).is_empty()
    });
    assert_eq!(ledger.volumes.lock().unwrap()[0].1.inputs, inputs);
    assert!(
        matches!(&sent(&ledger)[..], [Command::PlanQueue {text, ..}] if text == message),
        "{:?}",
        sent(&ledger)
    );
}

#[test]
fn edit_recorded_named_replacement_and_text_history_leave_the_source_alone() {
    let inputs = [ev_protocol::VolumeInput::parse(GIT).unwrap()];
    let original = "app @acme/literal";
    let edited = "apple @acme/literal";
    let (mut rig, ledger) = edit_recorded_sources(&inputs, original);
    rig.key(Key::Right, Modifiers::META, code::ARROW_RIGHT);
    rig.send(Event::Text(
        ev_host::TextEvent::CommitReplacing {
            text: "apple".into(),
            range: (0, 3),
        },
        ev_host::Time::default(),
    ));
    rig.pump();
    assert_eq!(rig.desk().start_message(), Some(edited));
    rig.cmd('z', code::Z);
    assert_eq!(rig.desk().start_message(), Some(original));
    cmd_shift(&mut rig, 'z', code::Z);
    assert_eq!(rig.desk().start_message(), Some(edited));
    rig.cmd('a', code::A);
    rig.key(Key::Backspace, Modifiers::NONE, code::BACKSPACE);
    assert_eq!(rig.desk().start_message(), Some(""));
    rig.cmd('z', code::Z);
    assert_eq!(rig.desk().start_message(), Some(edited));
    nothing_created(&ledger);
    rig.click_label("Start");
    rig.settle("the edited prompt is queued", |_| !sent(&ledger).is_empty());
    assert_eq!(ledger.volumes.lock().unwrap()[0].1.inputs, inputs);
    assert!(matches!(&sent(&ledger)[..], [Command::PlanQueue {text, ..}] if text == edited));
}

#[test]
fn edit_recorded_remove_stays_removed_across_text_undo_and_relaunch() {
    let dir = tempfile::tempdir().unwrap();
    let records = ev_desk::record::Records::new(dir.path());
    let inputs = [ev_protocol::VolumeInput::parse(GIT).unwrap()];
    let message = "code app @acme/literal";
    let (rig, ledger) = edit_recorded_with_records(&inputs, message, Some(records.clone()));
    quit_host(rig);
    let (mut rig, ledger) = rig_over(ledger, Some(records.clone()));
    rig.desk().open_home();
    rig.nudge();
    assert_eq!(rig.desk().start_message(), Some(message));
    rig.click_label("code");
    rig.click_label("Remove");
    rig.until_gone("code");
    assert_eq!(rig.desk().start_message(), Some(message));
    rig.click_label("New session message");
    rig.key(Key::Right, Modifiers::META, code::ARROW_RIGHT);
    rig.type_text("!");
    assert_eq!(rig.desk().start_message(), Some("code app @acme/literal!"));
    rig.cmd('z', code::Z);
    assert_eq!(rig.desk().start_message(), Some(message));
    quit_host(rig);
    let (mut rig, ledger) = rig_over(ledger, Some(records));
    rig.desk().open_home();
    rig.nudge();
    nothing_created(&ledger);
    rig.click_label("Start");
    rig.settle("the plain prompt is queued", |_| !sent(&ledger).is_empty());
    assert!(ledger.volumes.lock().unwrap().is_empty());
    assert_eq!(created(&ledger).len(), 1);
    assert!(matches!(&sent(&ledger)[..], [Command::PlanQueue {text, ..}] if text == message));
}

#[test]
fn edit_recorded_source_only_edits_the_checkout_and_retries_only_on_request() {
    let mut inputs = [ev_protocol::VolumeInput::parse(&format!(
        "{GIT}#0123456789abcdef0123456789abcdef01234567"
    ))
    .unwrap()];
    let (mut rig, ledger) = edit_recorded_sources(&inputs, "");
    rig.click_label("code");
    rig.cmd('a', code::A);
    rig.type_text("src");
    rig.click_label("default branch");
    rig.cmd('a', code::A);
    rig.type_text("next");
    rig.click_label("Done");
    assert_eq!(rig.desk().start_message(), Some(""));
    nothing_created(&ledger);
    ledger
        .failures
        .lock()
        .unwrap()
        .push_back(RequestError::new("not available"));
    rig.click_label("Start");
    rig.until_shown("Retry");
    inputs[0].name = "src".into();
    inputs[0].branch = "next".into();
    inputs[0].commit.clear();
    {
        let volumes = ledger.volumes.lock().unwrap();
        assert_eq!(volumes.len(), 1);
        assert_eq!(volumes[0].1.inputs, inputs);
    }
    rig.click_label("Retry");
    rig.settle("retried session is live", |desk| {
        desk.active_key().is_some_and(|key| &*key.id != "failed")
    });
    let volumes = ledger.volumes.lock().unwrap();
    assert_eq!(volumes.len(), 2);
    assert_eq!(volumes[0], volumes[1]);
    assert_eq!(sent(&ledger), [] as [Command; 0]);
}

#[test]
fn edit_recorded_shell_prompt_requires_a_fresh_enter_in_the_created_session() {
    let inputs = [ev_protocol::VolumeInput::parse(GIT).unwrap()];
    let draft = "!pwd  ";
    let (mut rig, ledger) = edit_recorded_sources(&inputs, draft);
    assert_eq!(rig.desk().start_message(), Some(draft));
    rig.click_label("Start");
    rig.settle("the session presents the shell draft", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.field.text() == draft)
    });
    assert_eq!(ledger.volumes.lock().unwrap()[0].1.inputs, inputs);
    assert_eq!(sent(&ledger), [] as [Command; 0]);
    assert!(!rig.desk().feed().unwrap().composer.sending());
}

#[test]
fn edit_recorded_unsupported_source_leaves_the_failed_session_open() {
    let inputs = [GIT, "bug=github-issue:https://github.com/acme/app/issues/1"]
        .map(|s| ev_protocol::VolumeInput::parse(s).unwrap());
    let (mut rig, ledger) = edit_recorded_sources(&inputs, "keep bug");
    rig.until_shown("Home cannot edit the recorded source 'bug'.");
    assert!(rig.desk().start_message().is_none());
    nothing_created(&ledger);
}

/// Fails the setup of a Start after `later` was entered behind it, then
/// takes Edit sources back to Home.
fn edit_sources_after(start: &str, later: &str) -> String {
    let (mut rig, ledger) = rig();
    ledger.hold.store(true, Ordering::SeqCst);
    ledger
        .failures
        .lock()
        .unwrap()
        .push_back(RequestError::new("repository not found"));
    rig.type_text(start);
    rig.click_label("Start");
    rig.settle("the create is asked", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    if !later.is_empty() {
        rig.type_text(later);
        rig.enter(false);
    }
    ledger.hold.store(false, Ordering::SeqCst);
    rig.settle("setup failed", |desk| desk.start_failure().is_some());
    rig.click_label("Edit sources");
    rig.desk().start_message().expect("Home's box").to_owned()
}

/// A source alone is no message: the first one held is the reader's.
#[test]
fn edit_sources_keeps_the_message_entered_after_a_source_only_start() {
    let message = edit_sources_after(
        "@code=git:https://github.com/acme/app.git#main",
        "then run the tests",
    );
    assert!(message.contains("then run the tests"), "{message:?}");
}

#[test]
fn edit_sources_shows_a_shell_first_message_once() {
    let message = edit_sources_after("!ls @code=git:https://github.com/acme/app.git#main", "");
    assert_eq!(message.matches("!ls").count(), 1, "{message:?}");
}

/// A message never goes without the one before it: when the server says no
/// to the first, all of them are the reader's to review, in order.
#[test]
fn a_refused_first_message_returns_every_message_to_the_box() {
    let (mut rig, ledger) = rig();
    ledger.live.store(true, Ordering::SeqCst);
    ledger.hold.store(true, Ordering::SeqCst);
    ledger
        .refusals
        .lock()
        .unwrap()
        .push_back(RequestError::new("message too large"));
    rig.type_text("@code=git:https://github.com/acme/app.git#main review it");
    rig.click_label("Start");
    rig.settle("the create is asked", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    rig.type_text("then run the tests");
    rig.enter(false);
    rig.type_text("not entered");
    ledger.hold.store(false, Ordering::SeqCst);
    rig.settle("the first message is refused", |desk| {
        desk.feed()
            .is_some_and(|tab| tab.composer.error().is_some())
    });
    for _ in 0..10 {
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(sent(&ledger).len(), 1, "{:?}", sent(&ledger));
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "app review it\nthen run the tests\nnot entered"
    );
}

#[test]
fn escape_on_home_closes_an_open_menu_before_the_page() {
    let (mut rig, _ledger) = rig();
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.click_label("New session");
    rig.click_label("Default permissions");
    // Cmd-N on Home puts the keyboard back in the box, the menu still up
    rig.cmd('n', code::N);
    assert!(rig.center_of("Read-only").is_some(), "the menu is open");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.center_of("Read-only").is_none(), "the menu closed");
    assert_eq!(page(&mut rig), Some("home"), "and the page stays");
}

#[test]
fn plan_mode_comes_back_with_the_words() {
    let (mut rig, _ledger) = rig();
    rig.type_text("/plan fix the build");
    assert_eq!(rig.desk().start_aim(), Some(Aim::Plan));
    rig.cmd('w', code::W);
    rig.cmd('n', code::N);
    assert_eq!(rig.desk().start_message(), Some("fix the build"));
    assert_eq!(rig.desk().start_aim(), Some(Aim::Plan));
}

#[test]
fn words_for_a_refused_directory_start_join_homes_draft() {
    let (mut rig, ledger) = rig();
    rig.type_text("a long prompt written on Home");
    rig.desk().open_directory_page();
    rig.nudge();
    ledger
        .failures
        .lock()
        .unwrap()
        .push_back(RequestError::new("refused"));
    rig.click_label("Start without a project");
    rig.until_shown("New session message");
    rig.settle("refused", |desk| desk.start_failure().is_some());
    rig.click_label("New session message");
    rig.type_text("x");
    // Escape: back to the directory page
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert_eq!(page(&mut rig), Some("directory"));
    rig.cmd('n', code::N);
    assert_eq!(
        rig.desk().start_message(),
        Some("a long prompt written on Home\nx")
    );
}

/// Hold one source-backed start, put another Home draft away, then try to
/// edit the failed start's sources. The latter must not take its place.
fn edit_sources_with_other_draft(draft: impl FnOnce(&mut Rig)) -> (Rig, Arc<Ledger>) {
    let (mut rig, ledger) = rig();
    ledger.hold.store(true, Ordering::SeqCst);
    ledger
        .failures
        .lock()
        .unwrap()
        .push_back(RequestError::new("repository not found"));
    rig.type_text("@code=git:https://github.com/acme/app.git#main count the files");
    rig.click_label("Start");
    rig.settle("the create is asked", |_| {
        !ledger.volumes.lock().unwrap().is_empty()
    });
    rig.cmd('n', code::N);
    draft(&mut rig);
    rig.cmd('w', code::W);
    ledger.hold.store(false, Ordering::SeqCst);
    rig.until_shown("Edit sources");
    rig.click_label("Edit sources");
    assert_eq!(page(&mut rig), None, "the failed start stays");
    rig.until_shown("Send or clear the New session draft before editing these sources.");
    rig.cmd('n', code::N);
    (rig, ledger)
}

#[test]
fn edit_sources_does_not_replace_a_draft_that_is_put_away() {
    let (mut rig, _) = edit_sources_with_other_draft(|rig| {
        rig.type_text("the other long task");
    });
    assert_eq!(rig.desk().start_message(), Some("the other long task"));
}

#[test]
fn edit_sources_keeps_a_put_away_label_only_draft() {
    let (mut rig, ledger) = edit_sources_with_other_draft(|rig| {
        rig.click_label(LABELS);
        rig.type_text("release");
        assert_eq!(rig.desk().start_message(), Some(""));
    });
    rig.type_text("second prompt");
    rig.click_label("Start");
    rig.settle("the second session is asked for", |_| {
        !created(&ledger).is_empty()
    });
    let created = created(&ledger);
    assert_eq!(label_names(created[0].1.labels.as_ref()), ["release"]);
}

#[test]
fn edit_sources_keeps_a_put_away_repository_only_draft() {
    let (mut rig, _) = edit_sources_with_other_draft(|rig| {
        rig.desk()
            .stage_home(vec![Mention::Repository("acme/other".into())], "");
        rig.nudge();
        assert_eq!(rig.desk().start_message(), Some(""));
    });
    assert!(
        rig.desk()
            .start_mentions()
            .iter()
            .any(|m| m.contains("acme/other"))
    );
}

#[test]
fn a_label_only_home_stays_when_another_tab_is_shown() {
    let (mut rig, ledger) = rig();
    let first = SessionKey::new("alpha", "first");
    rig.desk().open_session(&first);
    rig.cmd('n', code::N);
    rig.click_label(LABELS);
    rig.type_text("release");
    assert_eq!(rig.desk().start_message(), Some(""));
    let at = rig.desk().tabs().find(&first).expect("the first tab");
    rig.desk().activate_tab(at);
    rig.nudge();
    assert_eq!(page(&mut rig), Some("home"), "labels alone are a draft");
    rig.cmd('n', code::N);
    rig.type_text("a prompt");
    rig.click_label("Start");
    rig.settle("the session is asked for", |_| !created(&ledger).is_empty());
    let created = created(&ledger);
    assert_eq!(label_names(created[0].1.labels.as_ref()), ["release"]);
}

#[test]
fn deleting_the_first_of_two_same_named_sources_keeps_the_second() {
    use ev_host::{KeyEvent, KeyState};
    let key = |key, modifiers, code| {
        Event::Key(
            KeyEvent::new(KeyState::Down, key)
                .with_modifiers(modifiers)
                .with_code(code),
        )
    };
    // the caret may have left the edit by the time a frame sees it
    for caret_moves in [false, true] {
        let (mut rig, ledger) = rig();
        rig.type_text("@acme/app @other/app fix");
        assert_eq!(rig.desk().start_message(), Some("app app fix"));
        // select the first word and its space, then delete the selection
        rig.key(Key::Left, Modifiers::META, code::ARROW_LEFT);
        rig.key(Key::Right, Modifiers::SHIFT, code::ARROW_RIGHT);
        rig.key(Key::Right, Modifiers::SHIFT, code::ARROW_RIGHT);
        rig.send(key(Key::Backspace, Modifiers::NONE, code::BACKSPACE));
        if caret_moves {
            rig.send(key(Key::Right, Modifiers::META, code::ARROW_RIGHT));
        }
        rig.pump();
        assert_eq!(rig.desk().start_message(), Some("app fix"));
        rig.click_label("Start");
        rig.settle("the copied inputs were sent", |_| {
            !ledger.volumes.lock().unwrap().is_empty()
        });
        let sent = ledger.volumes.lock().unwrap();
        let repositories: Vec<_> = sent[0].1.inputs.iter().map(|i| &i.repository).collect();
        assert_eq!(repositories, ["https://github.com/other/app.git"]);
    }
}

#[test]
fn a_source_typed_and_left_in_one_frame_becomes_a_pill() {
    use ev_host::{KeyEvent, KeyState, TextEvent, Time};
    let (mut rig, _ledger) = rig();
    rig.send(Event::Text(
        TextEvent::Commit("@acme/app ".into()),
        Time::from_nanos(0),
    ));
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::Left)
            .with_modifiers(Modifiers::META)
            .with_code(code::ARROW_LEFT),
    ));
    rig.pump();
    assert_eq!(rig.desk().start_message(), Some("app "));
}
