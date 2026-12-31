mod async_questions;
mod attach;
mod codemode;
mod compact_requests;
mod credentials;
mod followers;
mod github_mcp;
mod goal_stalls;
mod groups;
mod human_shell;
mod input_retries;
mod listing;
mod mcp_turns;
mod origins;
mod prefix;
mod provider_calls;
mod reasoning_effort;
mod records;
mod requests;
mod retries;
mod save_attachment;
pub(crate) mod schedules;
mod shell_lifecycle;
mod turn_notices;
mod unload;

use super::*;
use crate::journal::AppendClass;
use ev_protocol::model::{Message, ToolCall, Usage};
use ev_provider::{Error, Progress, Provider, Request, Response};
use std::{
    collections::VecDeque,
    thread,
    time::{Duration, Instant},
};

// A human save advances the generation in every live tool context.
pub(crate) static HUMAN_SAVES: Mutex<()> = Mutex::new(());

#[test]
fn a_single_patch_only_probes_reads_and_diffs_the_selected_record() {
    let _saves = lock(&HUMAN_SAVES);
    let (root, manager, session) = fixture(&Script::new(vec![]));
    session.claim("editor").unwrap();
    let cwd = root.to_str().unwrap();
    for n in 0..34 {
        let dir = format!("dir {n}");
        fs::create_dir(root.join(&dir)).unwrap();
        let relative = format!("{dir}/same name.rs");
        fs::write(root.join(&relative), "before\n").unwrap();
        let mut file = crate::files::read_file(cwd, &relative).unwrap();
        file["content"] = json!(format!("selected {n}\n"));
        session.save_file("editor", file).unwrap();
    }
    let measure = |read: &dyn Fn() -> Value| {
        crate::files::CHANGE_WORK.set(Some(Vec::new()));
        let response = read();
        let steps = crate::files::CHANGE_WORK.take().unwrap();
        let counts = ["exists", "read", "hunks"]
            .map(|step| steps.iter().filter(|(kind, _)| *kind == step).count());
        (response, steps, counts)
    };
    let (all, _, counts) = measure(&|| session.changes().unwrap());
    assert_eq!(all["files"].as_array().unwrap().len(), 34);
    assert_eq!(counts, [68, 34, 34]);
    let relative = "dir 12/same name.rs";
    let absolute = root.join(relative);
    let (single, steps, counts) = measure(&|| session.file_change(relative));
    assert_eq!(single["files"], json!([all["files"][12]]));
    assert_eq!(counts, [2, 1, 1]);
    assert!(
        steps
            .iter()
            .all(|(_, path)| Some(path.as_str()) == absolute.to_str())
    );
    let (missing, _, counts) = measure(&|| session.file_change("unrecorded/same name.rs"));
    assert_eq!(missing, json!({"files":[]}));
    assert_eq!(counts, [0; 3]);
    // Older records may give the same file a different spelling.
    let alias = root.join("dir 12/./same name.rs");
    let edit = ev_tools::files::edit_summary(&alias, "selected 12\n", "latest\n", false);
    fs::write(&absolute, "latest\n").unwrap();
    {
        let mut owner = lock(&session.inner);
        for (kind, key, payload) in [
            ("turn.start", "turn_start", json!({"id":"legacy"})),
            (
                "message",
                "message",
                json!({"role":"assistant","tool_calls":[{"id":"legacy-edit","name":"edit_file","arguments":{}}]}),
            ),
            (
                "message",
                "message",
                json!({"role":"tool","tool_call_id":"legacy-edit","text":"ok","facts":{"edit":edit}}),
            ),
            (
                "turn.end",
                "turn_end",
                json!({"id":"legacy","status":"done"}),
            ),
        ] {
            session
                .append(&mut owner, kind, key, payload, AppendClass::Normal)
                .unwrap();
        }
    }
    let row = &session.file_change(relative)["files"][0];
    assert_eq!(row["edits"], 2);
    assert_eq!(
        row["net"]["hunks"][0]["lines"],
        json!(["-before", "+latest"])
    );
    assert_eq!(row["note"], "");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

fn kinds(events: &[Value], kind: &str) -> usize {
    events.iter().filter(|e| text(e, "type") == kind).count()
}

fn title(n: usize) -> MetaChange {
    MetaChange {
        title: Some(format!("title {n}")),
        ..MetaChange::default()
    }
}

/// A model that answers with `replies` in turn, then "done", and keeps each
/// request. A cleared `release` holds its calls until it is set or they
/// are cancelled.
#[derive(Clone)]
pub(crate) struct Script {
    pub(crate) replies: Arc<Mutex<VecDeque<Message>>>,
    pub(crate) requests: Arc<Mutex<Vec<Request>>>,
    pub(crate) release: Arc<AtomicBool>,
    pub(crate) usage: Usage,
    pub(crate) commentary_phase: bool,
    /// Cleared as a reply is about to return.
    pub(crate) disable: Option<Arc<AtomicBool>>,
    /// The error the next call returns in place of a reply, once.
    pub(crate) failure: Arc<Mutex<Option<Error>>>,
}
impl Default for Script {
    fn default() -> Self {
        Self {
            replies: Arc::default(),
            requests: Arc::default(),
            release: Arc::new(AtomicBool::new(true)),
            usage: Usage::default(),
            commentary_phase: false,
            disable: None,
            failure: Arc::default(),
        }
    }
}
impl Script {
    fn new(messages: Vec<Message>) -> Self {
        Self {
            replies: Arc::new(Mutex::new(messages.into())),
            usage: Usage {
                input_tokens: 3,
                output_tokens: 2,
                ..Default::default()
            },
            ..Self::default()
        }
    }
    pub(crate) fn reply(&self, message: Message) {
        lock(&self.replies).push_back(message);
    }
    pub(crate) fn requests(&self) -> Vec<Request> {
        lock(&self.requests).clone()
    }
}
impl Provider for Script {
    fn model(&self) -> &'static str {
        "test-model"
    }
    fn supports_commentary_phase(&self) -> bool {
        self.commentary_phase
    }
    fn complete(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        _progress: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        lock(&self.requests).push(request.clone());
        while !self.release.load(Ordering::Acquire) {
            if cancel.load(Ordering::Acquire) {
                return Err(Error::Cancelled);
            }
            thread::sleep(Duration::from_millis(2));
        }
        if let Some(disable) = &self.disable {
            disable.store(false, Ordering::Release);
        }
        if let Some(failure) = lock(&self.failure).take() {
            return Err(failure);
        }
        Ok(Response {
            message: lock(&self.replies).pop_front().unwrap_or_else(|| Message {
                role: "assistant".into(),
                text: "done".into(),
                ..Message::default()
            }),
            usage: self.usage,
            stats: ev_provider::Stats::default(),
        })
    }
}
impl RuntimeFactory for Script {
    fn provider(&self, _settings: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(self.clone()))
    }
}
pub(crate) fn private_config(directory: PathBuf) -> Config {
    let root = directory.parent().unwrap().to_path_buf();
    let mut config = Config::new(directory);
    config.config_directory = root.join("home");
    config.user_home = root.clone();
    config.provider = Arc::new(ev_provider::Factory {
        home: config.config_directory.clone(),
        codex_home: root.join("codex"),
        environment: BTreeMap::new(),
        version: "test".into(),
    });
    config
}
fn fixture(script: &Script) -> (PathBuf, Manager, Arc<Session>) {
    fixture_with(Arc::new(script.clone()))
}
fn fixture_with(runtime: Arc<dyn RuntimeFactory>) -> (PathBuf, Manager, Arc<Session>) {
    fixture_as(runtime, settings_for_test())
}
fn fixture_as(
    runtime: Arc<dyn RuntimeFactory>,
    settings: Settings,
) -> (PathBuf, Manager, Arc<Session>) {
    let root = std::env::temp_dir().join(format!("ev-session-test-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(runtime);
    config.user_home = root.clone();
    config.config_directory = root.join("home");
    let manager = Manager::open(config).unwrap();
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec!["PATH=/usr/bin:/bin".into()],
            settings,
            None,
        )
        .unwrap();
    (root, manager, session)
}
pub(crate) fn input(text: &str) -> Input {
    Input {
        id: new_id(),
        text: text.into(),
        mode: "steer".into(),
        ..Input::default()
    }
}
pub(crate) fn wait(mut condition: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(Instant::now() < until, "timed out waiting for session");
        thread::sleep(Duration::from_millis(5));
    }
}
pub(crate) fn done(session: &Session) {
    wait(|| {
        text(&session.info(), "status") == "idle"
            && session
                .events()
                .iter()
                .any(|e| text(e, "type") == "turn.end")
    });
}
fn input_turn_end<'a>(events: &'a [Value], input_id: &str) -> Option<&'a Value> {
    // a prompt opens with a user message; a compaction request is consumed
    // by a discard instead. Neither is visible while the input is queued.
    let delivery = events.iter().position(|event| match text(event, "type") {
        "message" => event["message"]["role"] == "user" && event["message"]["input"] == input_id,
        "discard" => {
            event["discard"]["reason"] == ev_protocol::COMPACT_REQUESTED
                && event["discard"]["input"] == input_id
        }
        _ => false,
    })?;
    let start = events[..delivery]
        .iter()
        .rfind(|event| event["type"] == "turn.start")?;
    events[delivery + 1..].iter().find(|event| {
        event["type"] == "turn.end" && event["turn_end"]["id"] == start["turn_start"]["id"]
    })
}

fn wait_for_input_turn(session: &Session, input_id: &str) -> Value {
    let mut end = None;
    wait(|| {
        end = input_turn_end(&session.events(), input_id).cloned();
        end.is_some()
    });
    end.unwrap()
}

#[test]
fn input_turn_end_ignores_the_previous_workers_end() {
    let (root, manager, session) = fixture(&Script::default());
    session.submit("client", input("first")).unwrap();
    done(&session);
    wait(|| lock(&session.inner).cancel.is_none());

    // model the previous worker's tail: the end is durable, but its token
    // still keeps start_turn from opening queued work.
    lock(&session.inner).cancel = Some(Arc::new(AtomicBool::new(false)));
    let next = input("next");
    session.submit("client", next.clone()).unwrap();
    done(&session);
    let premature = input_turn_end(&session.events(), &next.id).is_some();
    lock(&session.inner).cancel = None;
    session.start_turn();
    wait(|| kinds(&session.events(), "turn.end") == 2);
    let events = session.events();
    assert_eq!(
        input_turn_end(&events, &next.id),
        events.iter().rfind(|event| event["type"] == "turn.end")
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(!premature, "queued input matched the previous turn's end");
}

#[test]
fn artifact_viewer_reads_only_valid_own_session_attachments() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let gif: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";
    let stored = session.put_blob(gif).unwrap();
    let reference = stored["ref"].as_str().unwrap();
    let tools = session.toolset();
    let view = |reference: &str| {
        tools.execute(
            &ToolCall {
                id: "view".into(),
                name: "view_artifact".into(),
                arguments: json!({"ref":reference}),
            },
            &AtomicBool::new(false),
        )
    };
    let result = view(reference);
    assert!(!result.failed, "{}", result.text);
    assert_eq!(result.attachments.len(), 1);
    let envelope: Value = serde_json::from_str(&result.text).unwrap();
    assert_eq!(envelope["data"]["ref"], reference);
    assert!(envelope["data"].get("path").is_none());
    assert_eq!(envelope["data"]["width"], 1);
    assert_eq!(envelope["data"]["height"], 1);
    assert!(session.blob(&result.attachments[0].r#ref).is_ok());
    for reference in ["../other", "", &"A".repeat(64), &"0".repeat(63)] {
        let result = view(reference);
        assert!(
            result.failed && result.text.contains("SHA-256"),
            "{}",
            result.text
        );
        assert_eq!(
            result.attachments,
            [] as [ev_protocol::model::Attachment; 0]
        );
    }
    fs::write(session.blob_directory().join(reference), b"corrupt").unwrap();
    let result = view(reference);
    assert!(
        result.failed && result.text.contains("does not match"),
        "{}",
        result.text
    );
    assert_eq!(
        result.attachments,
        [] as [ev_protocol::model::Attachment; 0]
    );

    let foreign = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            settings_for_test(),
            None,
        )
        .unwrap();
    let mut foreign_gif = gif.to_vec();
    foreign_gif[13] = 1;
    let foreign_blob = foreign.put_blob(&foreign_gif).unwrap();
    let foreign_ref = foreign_blob["ref"].as_str().unwrap();
    assert!(foreign.blob(foreign_ref).is_ok());
    let result = view(foreign_ref);
    assert!(
        result.failed && result.text.contains("no such attachment"),
        "{}",
        result.text
    );
    assert_eq!(
        result.attachments,
        [] as [ev_protocol::model::Attachment; 0]
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn artifact_viewer_does_not_keep_its_session_alive() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let tools = session.toolset();
    let weak = Arc::downgrade(&session);
    drop(session);
    assert_eq!(manager.unload_idle(Duration::ZERO).len(), 1);
    assert!(weak.upgrade().is_none());
    let result = tools.execute(
        &ToolCall {
            id: "view".into(),
            name: "view_artifact".into(),
            arguments: json!({"ref":"a".repeat(64)}),
        },
        &AtomicBool::new(false),
    );
    assert!(
        result.failed && result.text.contains("session closed"),
        "{}",
        result.text
    );
    assert_eq!(
        result.attachments,
        [] as [ev_protocol::model::Attachment; 0]
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn deleting_hides_the_durable_tombstone_before_retiring_blob_storage() {
    let (root, manager, session) = fixture(&Script::new(Vec::new()));
    let id = text(&session.info(), "id").to_owned();
    let listed = || {
        manager
            .list_shared()
            .map(|rows| rows.iter().any(|row| text(row, "id") == id))
    };
    session.close("owner").unwrap();
    assert!(listed().unwrap(), "archive alone keeps the session visible");
    thread::scope(|scope| {
        let upload = lock(&session.blob_lock);
        let (finished, receive) = std::sync::mpsc::channel();
        let manager = &manager;
        let id = &id;
        scope.spawn(move || {
            let result = manager.delete(id);
            finished.send(result).unwrap();
        });
        wait(|| lock(&session.inner).state.delete.is_some());
        let has_tombstone = fs::read_to_string(manager.path(id))
            .unwrap()
            .lines()
            .any(|line| {
                serde_json::from_str::<Value>(line)
                    .is_ok_and(|event| text(&event, "type") == "delete")
            });
        let visible_during_retirement = listed();
        drop(upload);
        receive
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert!(has_tombstone, "record deletion before blob retirement");
        assert!(
            !visible_during_retirement.unwrap(),
            "hide the durable tombstone even while the journal is still present"
        );
    });
    assert!(!manager.path(&id).exists());
    assert_eq!(
        session.put_blob(b"unused").unwrap_err().code,
        ErrorCode::Closed
    );
    assert!(!session.blob_directory().exists());
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_corrupt_stored_attachment_is_repaired_by_the_next_upload() {
    let (_root, _manager, session) = fixture(&Script::new(Vec::new()));
    // a 1x1 GIF.
    let gif: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";
    let description = session.put_blob(gif).unwrap();
    let reference = description["ref"].as_str().unwrap();
    let directory = session.blob_directory();
    fs::write(directory.join(reference), b"corrupt").unwrap();
    assert!(session.blob(reference).is_err());
    session.put_blob(gif).unwrap();
    assert_eq!(session.blob(reference).unwrap(), gif);
}

#[test]
fn an_upload_cut_short_is_refused_before_it_joins_the_history() {
    use image::ImageEncoder as _;
    let (_root, _manager, session) = fixture(&Script::new(Vec::new()));
    let incarnation = crate::text(&lock(&session.inner).state.session, "incarnation").to_owned();
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(&[90; 64 * 64 * 3], 64, 64, image::ExtendedColorType::Rgb8)
        .unwrap();
    let mut flipped = png.clone();
    flipped[png.len() / 2] ^= 0xff;
    // both have a header that gives a size.
    for damaged in [&png[..png.len() - 20], &flipped[..]] {
        assert_eq!(crate::blobs::describe(damaged).unwrap()["width"], 64);
        let refused = session.put_blob_guarded(damaged, &incarnation).unwrap_err();
        assert_eq!(refused.code, ErrorCode::Invalid);
        assert!(
            refused.message.contains("damaged or incomplete"),
            "{refused}"
        );
        // an older server may have stored this file without using it.
        session.put_blob(damaged).unwrap();
        let repeated = session.put_blob_guarded(damaged, &incarnation).unwrap_err();
        assert_eq!(repeated.code, ErrorCode::Invalid);
        assert_eq!(repeated.message, refused.message);
    }
    let stored = session.put_blob_guarded(&png, &incarnation).unwrap();
    assert_eq!(stored["width"], 64);
}

#[test]
fn accepted_input_is_idempotent_and_observer_disconnect_does_not_cancel() {
    let script = Script::new(vec![]);
    script.release.store(false, Ordering::Release);
    let (root, manager, session) = fixture(&script);
    session.claim("client").unwrap();
    let input = input("hello");
    session.submit("client", input.clone()).unwrap();
    wait(|| !lock(&script.requests).is_empty());
    let mut subscription = session.subscribe(0).unwrap();
    assert_eq!(
        subscription.take_replay().unwrap().len(),
        session.events().len()
    );
    drop(subscription);
    session.claim("other").unwrap();
    session.submit("client", input.clone()).unwrap();
    assert_eq!(
        session
            .events()
            .iter()
            .filter(|e| text(e, "type") == "input")
            .count(),
        1
    );
    assert_eq!(
        session
            .submit("client", self::input("new"))
            .unwrap_err()
            .code,
        ErrorCode::NotController
    );
    script.release.store(true, Ordering::Release);
    done(&session);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_empty_voice_delegation_is_rejected_not_acknowledged() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    session.claim("client").unwrap();
    let error = session
        .voice_request("client", json!({"id":"r1","text":" \n"}))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Invalid);
    assert!(!session.events().iter().any(|e| text(e, "type") == "input"));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn reconnect_live_frame_restores_typed_activity_and_partial_text() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    {
        let mut owner = lock(&session.inner);
        owner.activity = "waiting for fixture".into();
        owner.partial = "partial answer".into();
    }
    session.claim("client").unwrap();
    let subscription = session.subscribe(0).unwrap();
    let live: ev_protocol::Live =
        serde_json::from_value(subscription.live["live"].clone()).unwrap();
    assert_eq!(live.status.activity, "waiting for fixture");
    assert_eq!(live.text, "partial answer");
    assert_eq!(live.controller, "client");
    drop(subscription);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
/// Retries, then streams text, pausing after each until the test moves on.
#[derive(Clone, Default)]
struct RetriedReply(Arc<std::sync::atomic::AtomicUsize>);
impl RetriedReply {
    fn pause(&self, stage: usize) {
        self.0.store(stage, Ordering::Release);
        while self.0.load(Ordering::Acquire) == stage {
            thread::sleep(Duration::from_millis(1));
        }
    }
    /// The session's activity once the provider paused at `stage`.
    fn activity_at(&self, session: &Session, stage: usize) -> String {
        wait(|| self.0.load(Ordering::Acquire) == stage);
        let activity = text(&session.info(), "activity").to_owned();
        self.0.store(0, Ordering::Release);
        activity
    }
}
impl Provider for RetriedReply {
    fn model(&self) -> &'static str {
        "retried-model"
    }
    fn complete(
        &self,
        _: &Request,
        _: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        progress(Progress::Retry {
            attempt: 2,
            delay: Duration::from_millis(1),
            error: "stream ended".into(),
            limit: Some(5),
            reason: ev_protocol::RetryReason::Transport,
        });
        self.pause(1);
        progress(Progress::Text("the answer".into()));
        self.pause(2);
        Ok(Response {
            message: Message {
                role: "assistant".into(),
                text: "the answer".into(),
                ..Message::default()
            },
            usage: Usage::default(),
            stats: ev_provider::Stats::default(),
        })
    }
}
impl RuntimeFactory for RetriedReply {
    fn provider(&self, _settings: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(self.clone()))
    }
}
#[test]
fn a_retry_shows_until_the_next_attempt_answers() {
    let provider = RetriedReply::default();
    let (root, manager, session) = fixture_with(Arc::new(provider.clone()));
    session.submit("client", input("hello")).unwrap();
    let retrying = provider.activity_at(&session, 1);
    assert!(retrying.starts_with("Retrying"), "{retrying}");
    assert_eq!(
        provider.activity_at(&session, 2),
        "waiting for retried-model"
    );
    done(&session);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
/// A provider that answers only once released, so a test can read the
/// session's timing while the model call is still open.
#[derive(Clone, Default)]
pub(crate) struct Gated(Arc<(Mutex<bool>, std::sync::Condvar)>);
impl Gated {
    pub(crate) fn release(&self) {
        *lock(&self.0.0) = true;
        self.0.1.notify_all();
    }
}
impl Provider for Gated {
    fn model(&self) -> &'static str {
        "gated-model"
    }
    fn complete(
        &self,
        _: &Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        let mut released = lock(&self.0.0);
        while !*released {
            released = self.0.1.wait(released).unwrap();
        }
        Ok(Response {
            message: Message {
                role: "assistant".into(),
                text: "released".into(),
                ..Message::default()
            },
            usage: Usage::default(),
            stats: ev_provider::Stats::default(),
        })
    }
}
impl RuntimeFactory for Gated {
    fn provider(&self, _settings: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(self.clone()))
    }
}
#[test]
fn a_reading_counts_the_regime_still_open() {
    let provider = Gated::default();
    let (root, manager, session) = fixture_with(Arc::new(provider.clone()));
    session.submit("client", input("hello")).unwrap();
    let id = text(&session.info(), "id").to_owned();
    let model = || {
        manager
            .timing()
            .sessions
            .iter()
            .find(|row| row.id == id)
            .map_or(0, |row| row.turn.model_ns)
    };
    // the provider has not returned, so only the open model call can
    // move the session's model time, and it keeps moving.
    wait(|| model() > 0);
    let first = model();
    wait(|| model() > first);
    provider.release();
    done(&session);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn a_turn_charges_its_regimes() {
    let script = Script::new(vec![
        Message {
            role: "assistant".into(),
            tool_calls: vec![ToolCall {
                id: "write-one".into(),
                name: "write_file".into(),
                arguments: json!({"path":"created","content":"x"}),
            }],
            ..Default::default()
        },
        Message {
            role: "assistant".into(),
            text: "written".into(),
            ..Default::default()
        },
    ]);
    let (root, manager, session) = fixture(&script);
    session.claim("client").unwrap();
    let start = Instant::now();
    session.submit("client", input("write")).unwrap();
    done(&session);
    let wall = start.elapsed();
    let id = text(&session.info(), "id").to_owned();
    let timing = manager.timing();
    let row = timing.sessions.iter().find(|row| row.id == id).unwrap();
    // the scripted provider and tool take no set time, so only their
    // presence and the bound by wall time can be asserted.
    let turn = &row.turn;
    assert!(turn.model_ns > 0 && turn.tools_ns > 0 && turn.journal_ns > 0);
    assert_eq!(turn.human_ns, 0);
    let sum = turn.other_ns + turn.model_ns + turn.tools_ns + turn.journal_ns + turn.lock_ns;
    assert!(u128::from(sum) <= wall.as_nanos(), "{sum} ns > {wall:?}");
    // the session synced its records, and its worst sync is one the
    // histogram counted.
    let worst = row.worst_sync_ns.unwrap();
    let sync = &timing.journal_sync;
    let bucket = sync.upper_ns.partition_point(|&upper| upper <= worst);
    assert!(worst > 0 && sync.counts[bucket] > 0, "{worst} ns");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn restart_closes_unknown_tool_outcomes_and_discards_queued_input() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "input",
                "input",
                json!(input("first")),
                AppendClass::Normal,
            )
            .unwrap();
        session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                json!({"id":"turn-one"}),
                AppendClass::Normal,
            )
            .unwrap();
        let queued = owner.state.queue()[0].clone();
        session
            .append(
                &mut owner,
                "message",
                "message",
                json!({"role":"user","text":queued.text,"input":queued.id}),
                AppendClass::Normal,
            )
            .unwrap();
        session.append(&mut owner,"message","message",json!({"role":"assistant","tool_calls":[{"id":"shell-one","name":"shell","arguments":{"action":"run","command":"unknown"}}]}),AppendClass::Normal).unwrap();
        session
            .append(
                &mut owner,
                "input",
                "input",
                json!(input("queued")),
                AppendClass::Normal,
            )
            .unwrap();
    }
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    let manager = Manager::open(private_config(root.join("sessions"))).unwrap();
    let session = manager.get(&id).unwrap();
    let events = session.events();
    assert!(
        events
            .iter()
            .any(|e| text(&e["message"], "tool_call_id") == "shell-one"
                && text(&e["message"], "text").contains("outcome is unknown"))
    );
    assert!(
        events
            .iter()
            .any(|e| text(&e["turn_end"], "status") == "interrupted")
    );
    assert_eq!(text(&session.info(), "status"), "idle");
    assert_eq!(lock(&session.inner).state.queue().len(), 0);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn a_restart_ends_the_turn_of_a_session_that_nobody_opens() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    {
        let mut owner = lock(&session.inner);
        for (kind, field, value) in [
            ("input", "input", json!(input("first"))),
            ("turn.start", "turn_start", json!({"id":"turn-one"})),
        ] {
            session
                .append(&mut owner, kind, field, value, AppendClass::Normal)
                .unwrap();
        }
    }
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(script.clone()));
    let manager = Manager::open(config).unwrap();
    assert_eq!(manager.describe(&id).unwrap()["status"], "running");
    manager.recover_unfinished().unwrap();
    let row = manager.describe(&id).unwrap();
    assert_eq!((&row["status"], &row["turn"]), (&json!("idle"), &json!("")));
    let events = manager.get(&id).unwrap().events();
    assert_eq!(
        events
            .iter()
            .filter(|event| text(&event["turn_end"], "status") == "interrupted")
            .count(),
        1
    );
    // it records the end and starts no work of its own.
    assert!(script.requests().is_empty());
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn restart_with_a_legacy_approval_does_not_run_the_tool() {
    let script = Script::new(vec![Message {
        role: "assistant".into(),
        text: "continued".into(),
        ..Default::default()
    }]);
    let (root, manager, session) = fixture(&script);
    let id = session.id();
    let path = manager.path(&id);
    manager.shutdown().unwrap();
    let mut header = session.events().remove(0);
    header["session"]["settings"]["permissions"] = json!("read-only");
    drop(session);
    drop(manager);
    let mut records = vec![header];
    for (kind, key, payload) in [
        ("turn.start", "turn_start", json!({"id":"legacy"})),
        (
            "message",
            "message",
            json!({"role":"assistant","tool_calls":[{"id":"write","name":"write_file","arguments":{"path":"must-not-exist","content":"old"}}]}),
        ),
        (
            "approval",
            "approval",
            json!({"id":"legacy-approval","tool":"write_file","call_id":"write","effect":"write a file"}),
        ),
    ] {
        let mut event = json!({"type":kind,"seq":records.len()+1,"time":records[0]["time"]});
        event[key] = payload;
        records.push(event);
    }
    let mut lines = Vec::new();
    for event in records {
        serde_json::to_writer(&mut lines, &event).unwrap();
        lines.push(b'\n');
    }
    fs::write(path, lines).unwrap();
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(script));
    let manager = Manager::open(config).unwrap();
    let session = manager.get(&id).unwrap();
    assert_eq!(session.info()["status"], "idle");
    assert!(!root.join("must-not-exist").exists());
    assert!(
        session
            .events()
            .iter()
            .all(|event| event["type"] != "decision")
    );
    session.claim("client").unwrap();
    session.submit("client", input("continue")).unwrap();
    done(&session);
    assert!(
        session
            .events()
            .iter()
            .any(|event| event["message"]["text"] == "continued")
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn invalid_cursor_is_rejected_and_raw_future_payload_replays() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "future.contract",
                "future",
                json!({"nested":[1,{"retained":true}]}),
                AppendClass::Normal,
            )
            .unwrap();
    }
    assert!(session.subscribe(3).is_err());
    let mut subscription = session.subscribe(1).unwrap();
    // replay forwards the journal's own bytes after the cursor.
    let id = text(&session.info(), "id").to_owned();
    let journal = fs::read(root.join("sessions").join(format!("{id}.jsonl"))).unwrap();
    assert!(journal.ends_with(&subscription.replay.concat()));
    assert!(journal.len() > subscription.replay.concat().len());
    let replay = subscription.take_replay().unwrap();
    assert_eq!(replay[0]["future"]["nested"][1]["retained"], true);
    drop(subscription);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn subscribe_replays_retained_lines_without_reading_the_journal() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let title = MetaChange {
        title: Some("retained".into()),
        ..MetaChange::default()
    };
    session.set_meta("client", title).unwrap();
    let path = manager.path(text(&session.info(), "id"));
    let journal = fs::read(&path).unwrap();
    let first = journal.iter().position(|byte| *byte == b'\n').unwrap() + 1;
    // bytes changed under the session show whether replay reads the file.
    let blank: Vec<u8> = journal
        .iter()
        .map(|byte| if *byte == b'\n' { b'\n' } else { b' ' })
        .collect();
    fs::write(&path, &blank).unwrap();
    assert_eq!(session.subscribe(0).unwrap().replay.concat(), journal);
    assert_eq!(
        session.subscribe(1).unwrap().replay.concat(),
        journal[first..]
    );
    let lines = memchr::memchr_iter(b'\n', &journal).count() as u64;
    let end = session.subscribe(lines).unwrap();
    assert_eq!(end.replay.concat(), b"");
    assert_eq!(end.next, lines);
    let error = session.subscribe(lines + 1).err().unwrap();
    assert_eq!(error.code, ErrorCode::Cursor);
    drop(end);
    fs::write(&path, &journal).unwrap();
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn discarding_delivered_input_succeeds_without_a_record() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let delivered = input("hello");
    session.submit("client", delivered.clone()).unwrap();
    done(&session);
    let before = session.events();
    // a retry after delivery, or of a discard, changes nothing.
    session.discard("client", &delivered.id).unwrap();
    session.discard("client", &delivered.id).unwrap();
    assert_eq!(session.events(), before);
    let error = session.discard("client", &new_id()).unwrap_err();
    assert_eq!(error.code, ErrorCode::Invalid);
    assert!(!error.message.contains("event"), "{}", error.message);
    assert_eq!(session.events(), before);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn subscribing_to_a_closed_session_does_not_claim_it() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let id = text(&session.info(), "id").to_owned();
    session.claim("owner").unwrap();
    manager.archive(&id, "owner", true).unwrap();
    let session = manager.get(&id).unwrap();
    assert_eq!(session.claim("other").unwrap_err().code, ErrorCode::Closed);
    let subscription = session.subscribe(0).unwrap();
    // it still replays, and the controller stays as it was.
    assert_eq!(
        subscription.replay.concat(),
        fs::read(manager.path(&id)).unwrap()
    );
    assert_eq!(subscription.live["live"]["controller"], "owner");
    assert_eq!(session.info()["controller"], "owner");
    drop(subscription);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn live_subscribers_share_frames_and_disconnect_without_changing_replay() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let first = session.subscribe(0).unwrap();
    let second = session.subscribe(0).unwrap();
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "future.contract",
                "future",
                json!({"payload":"x".repeat(64<<10)}),
                AppendClass::Normal,
            )
            .unwrap();
    }
    let a = first.receiver.recv_timeout(Duration::from_secs(1)).unwrap();
    let b = second
        .receiver
        .recv_timeout(Duration::from_secs(1))
        .unwrap();
    assert!(Arc::ptr_eq(&a.event, &b.event));
    // one encoding, the journal's, shared by every subscriber.
    assert_eq!(a.line.as_ptr(), b.line.as_ptr());
    let recorded = session.events();
    assert_eq!(&*a.event, &recorded[1]);
    let mut encoded = serde_json::to_vec(&recorded[1]).unwrap();
    encoded.push(b'\n');
    assert_eq!(a.line, encoded);
    let id = text(&session.info(), "id").to_owned();
    let journal = fs::read(root.join("sessions").join(format!("{id}.jsonl"))).unwrap();
    assert!(journal.ends_with(&a.line));
    // a transient frame is encoded once at publication, for both.
    session.claim("observer").unwrap();
    let a = first.receiver.recv_timeout(Duration::from_secs(1)).unwrap();
    let b = second
        .receiver
        .recv_timeout(Duration::from_secs(1))
        .unwrap();
    assert_eq!(a["type"], "control");
    assert_eq!(a.line.as_ptr(), b.line.as_ptr());
    let mut encoded = serde_json::to_vec(&*a.event).unwrap();
    encoded.push(b'\n');
    assert_eq!(a.line, encoded);
    drop(first);
    {
        let mut owner = lock(&session.inner);
        assert_eq!(lock(&session.subscribers).senders.len(), 1);
        session
            .append(
                &mut owner,
                "future.contract",
                "future",
                json!({"continued":true}),
                AppendClass::Normal,
            )
            .unwrap();
    }
    let next = second
        .receiver
        .recv_timeout(Duration::from_secs(1))
        .unwrap();
    assert_eq!(next["seq"], 3);
    assert_eq!(next["future"]["continued"], true);
    let mut resumed = session.subscribe(1).unwrap();
    assert_eq!(resumed.take_replay().unwrap(), session.events()[1..]);
    drop(resumed);
    drop(second);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn reconnect_during_fanout_has_contiguous_replay_and_live_delivery() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let path = manager.path(&session.id());
    let departing = session.subscribe(0).unwrap();
    let start = departing.next;
    let remaining: Vec<_> = (0..256)
        .map(|_| session.subscribe(start).unwrap())
        .collect();
    let append = |owner: &mut Inner, index| {
        session
            .append(
                owner,
                "future.contract",
                "future",
                json!({"index": index}),
                AppendClass::Normal,
            )
            .unwrap();
    };
    append(&mut lock(&session.inner), 1);
    let seen = departing.receiver.try_recv().unwrap();
    let cursor = seen["seq"].as_u64().unwrap();
    assert_eq!(cursor, start + 1);

    let resumed = thread::scope(|scope| {
        let mut owner = lock(&session.inner);
        let (detached, wait) = flume::bounded(1);
        let session = &session;
        let reconnect = scope.spawn(move || {
            drop(departing);
            detached.send(()).unwrap();
            session.subscribe(cursor).unwrap()
        });
        wait.recv_timeout(Duration::from_secs(2)).unwrap();
        // the reconnect must replay this append, then races the next append.
        append(&mut owner, 2);
        drop(owner);
        append(&mut lock(&session.inner), 3);
        reconnect.join().unwrap()
    });
    append(&mut lock(&session.inner), 4);

    let journal = fs::read(path).unwrap();
    let suffix: Vec<_> = journal
        .split_inclusive(|&byte| byte == b'\n')
        .skip(usize::try_from(start).unwrap())
        .collect();
    assert_eq!(suffix.len(), 4);
    assert_eq!(seen.line.as_ref(), suffix[0]);
    assert!((cursor + 1..=cursor + 2).contains(&resumed.next));
    let replay_count = usize::try_from(resumed.next - cursor).unwrap();
    let (replay, live) = suffix[1..].split_at(replay_count);
    assert_eq!(resumed.replay, replay);
    let verify_live = |subscription: &Subscription, after: u64, expected: &[&[u8]]| {
        for (index, &line) in expected.iter().enumerate() {
            let received = subscription.receiver.try_recv().unwrap();
            assert_eq!(received["seq"], after + 1 + index as u64);
            assert_eq!(received.line.as_ref(), line);
        }
        assert!(matches!(
            subscription.receiver.try_recv(),
            Err(flume::TryRecvError::Empty)
        ));
    };
    verify_live(&resumed, resumed.next, live);
    for subscriber in &remaining {
        verify_live(subscriber, start, &suffix);
    }
    assert_eq!(
        lock(&session.subscribers).senders.len(),
        remaining.len() + 1
    );
    drop((resumed, remaining));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn full_live_queue_drops_transients_and_disconnects_before_a_durable_gap() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let slow = session.subscribe(0).unwrap();
    {
        let mut owner = lock(&session.inner);
        for offset in 0..1024 {
            session.broadcast(
                &mut owner,
                frame(
                    "text",
                    "text",
                    json!({"turn":"fixture","offset":offset,"delta":"x"}),
                ),
            );
        }
        session.broadcast(
            &mut owner,
            frame(
                "text",
                "text",
                json!({"turn":"fixture","offset":1024,"delta":"dropped"}),
            ),
        );
        assert!(lock(&session.subscribers).senders.contains_key(&slow.id));
        assert_eq!(slow.receiver.len(), 1024);
        session
            .append(
                &mut owner,
                "future.contract",
                "future",
                json!({"durable":true}),
                AppendClass::Normal,
            )
            .unwrap();
        assert!(!lock(&session.subscribers).senders.contains_key(&slow.id));
    }
    assert!(slow.receiver.is_disconnected());
    let buffered: Vec<_> = slow.receiver.try_iter().collect();
    assert_eq!(buffered.len(), 1024);
    assert!(
        buffered
            .iter()
            .all(|event| event["seq"].as_u64().unwrap_or_default() == 0)
    );
    let mut resumed = session.subscribe(1).unwrap();
    let replay = resumed.take_replay().unwrap();
    assert_eq!(replay.len(), 1);
    assert_eq!(replay[0]["seq"], 2);
    assert_eq!(replay[0]["future"]["durable"], true);
    drop(resumed);
    drop(slow);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn the_total_keeps_a_gone_sessions_counts_while_it_is_held() {
    use std::sync::atomic::AtomicBool;
    let (root, manager, held) = fixture(&Script::new(vec![]));
    let id = text(&held.info(), "id").to_owned();
    let other = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            Vec::new(),
            settings_for_test(),
            None,
        )
        .unwrap();
    let other_id = text(&other.info(), "id").to_owned();
    // nothing reads either subscription: 1024 control frames fill its
    // queue and the next 100 are dropped.
    for session in [&held, &other] {
        let subscription = session.subscribe(0).unwrap();
        for _ in 0..1124 {
            session.claim("owner").unwrap();
        }
        drop(subscription);
    }
    drop(other);
    let floor = manager.timing().fanout.dropped;
    assert!(floor >= 200, "{floor}");
    held.close("owner").unwrap();
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        // the total only grows while one session unloads and another is
        // deleted though still held.
        let watcher = scope.spawn(|| {
            let mut last = floor;
            while !stop.load(Ordering::Acquire) {
                let dropped = manager.timing().fanout.dropped;
                assert!(dropped >= last, "{dropped} after {last}");
                last = dropped;
            }
        });
        scope.spawn(|| {
            // a sweep skips a session in use, and the delete reads the
            // other session's links under its lock while it looks for
            // dependents; a later sweep finds it idle, as the next
            // background pass would.
            let until = Instant::now() + Duration::from_secs(5);
            let mut unloaded = manager.unload_idle(Duration::ZERO);
            while unloaded.is_empty() {
                assert!(Instant::now() < until, "the other session never unloaded");
                unloaded = manager.unload_idle(Duration::ZERO);
            }
            assert_eq!(unloaded, [other_id.as_str()]);
        });
        manager.delete(&id).unwrap();
        let dropped = manager.timing().fanout.dropped;
        assert!(
            dropped >= floor,
            "{dropped} < {floor} while the session is held"
        );
        drop(held);
        stop.store(true, Ordering::Release);
        watcher.join().unwrap();
    });
    assert!(manager.timing().fanout.dropped >= floor);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn a_removed_subscriber_learns_why_after_its_session_is_gone() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let slow = session.subscribe(0).unwrap();
    {
        let mut owner = lock(&session.inner);
        for offset in 0..1027 {
            let delta = frame("text", "text", json!({"turn":"t","offset":offset}));
            session.broadcast(&mut owner, delta);
        }
        session
            .append(
                &mut owner,
                "future.contract",
                "future",
                json!({"durable":true}),
                AppendClass::Normal,
            )
            .unwrap();
        assert!(!lock(&session.subscribers).senders.contains_key(&slow.id));
    }
    // the session unloads and goes before the stream drains its queue
    // and asks why, so nothing of the session can order that answer.
    drop(session);
    assert_eq!(manager.unload_idle(Duration::ZERO).len(), 1);
    assert!(slow.session.upgrade().is_none());
    assert_eq!(slow.receiver.try_iter().count(), 1024);
    assert!(slow.receiver.is_disconnected());
    assert_eq!(slow.behind(), Some(3));
    drop(slow);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn a_slow_subscriber_is_counted_and_told_why_it_was_removed() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let id = text(&session.info(), "id").to_owned();
    let slow = session.subscribe(0).unwrap();
    let quick = session.subscribe(0).unwrap();
    let delta = |offset: u64| frame("text", "text", json!({"turn":"t","offset":offset}));
    {
        let mut owner = lock(&session.inner);
        // the quick subscriber takes each frame; the slow one takes none.
        for offset in 0..1026 {
            session.broadcast(&mut owner, delta(offset));
            quick.receiver.try_recv().unwrap();
        }
        // the slow queue took 1024 and dropped the last two.
        assert!(lock(&session.subscribers).senders.contains_key(&slow.id));
    }
    assert_eq!(slow.behind(), None);
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "future.contract",
                "future",
                json!({"durable":true}),
                AppendClass::Normal,
            )
            .unwrap();
        let registry = lock(&session.subscribers);
        assert!(!registry.senders.contains_key(&slow.id));
        assert!(registry.senders.contains_key(&quick.id));
    }
    assert_eq!(quick.receiver.try_recv().unwrap()["seq"], 2);
    assert_eq!(quick.behind(), None);
    // the queued frames still arrive, then the reason.
    let mut queued = 0;
    while let Ok(event) = slow.receiver.try_recv() {
        queued += 1;
        assert_eq!(event["type"], "text");
    }
    assert_eq!(queued, 1024);
    assert!(slow.receiver.is_disconnected());
    assert_eq!(slow.behind(), Some(2));
    let resumed = session.subscribe_passive(1).unwrap();
    resumed.note_reattach(1);
    let row = manager
        .timing()
        .sessions
        .into_iter()
        .find(|row| row.id == id)
        .unwrap();
    let own = |dropped, removed, reattached| ev_protocol::timing::Fanout {
        dropped,
        removed,
        reattached,
    };
    assert_eq!(row.fanout, own(2, 1, 1));
    // each subscriber's own counts tell which one fell behind.
    let counts = |subscription: &Subscription| {
        let listed = row.subscribers.iter().find(|s| s.id == subscription.id);
        listed.map(|s| (s.passive, s.fanout.clone()))
    };
    assert_eq!(row.subscribers.len(), 3);
    assert_eq!(counts(&quick), Some((false, own(0, 0, 0))));
    assert_eq!(counts(&slow), Some((false, own(2, 1, 0))));
    assert_eq!(counts(&resumed), Some((true, own(0, 0, 1))));
    // the process total keeps a session's counts after it goes, though
    // a subscription still holds them.
    let slow_id = slow.id;
    let quick_id = quick.id;
    let previous_activity = std::time::Instant::now()
        .checked_sub(std::time::Duration::from_secs(1))
        .unwrap();
    lock(&session.subscribers).active = previous_activity;
    drop(slow);
    {
        let registry = lock(&session.subscribers);
        assert!(registry.active > previous_activity);
        assert!(!registry.diagnostics.contains_key(&slow_id));
        assert!(registry.diagnostics.contains_key(&quick_id));
        assert_eq!(registry.senders.len(), 2);
    }
    drop(quick);
    let loaded = manager.timing().fanout;
    assert!(loaded.dropped >= 2 && loaded.removed >= 1, "{loaded:?}");
    drop(session);
    assert_eq!(manager.unload_idle(Duration::ZERO).len(), 1);
    // an unload ends a subscription without a reason.
    assert!(resumed.receiver.is_disconnected());
    assert_eq!(resumed.behind(), None);
    let gone = manager.timing();
    assert!(gone.sessions.iter().all(|row| row.id != id));
    let gone = gone.fanout;
    assert!(gone.dropped >= 2 && gone.reattached >= 1, "{gone:?}");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn human_save_during_inference_preserves_active_turn() {
    let _saves = lock(&HUMAN_SAVES);
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    fs::write(root.join("editable"), "before\n").unwrap();
    let mut save = read_file(root.to_str().unwrap(), "editable").unwrap();
    save["content"] = json!("human\n");
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                json!({"id":"active-save"}),
                AppendClass::Normal,
            )
            .unwrap();
    }
    let result = session.save_file("editor", save);
    let turn = lock(&session.inner).state.turn.clone();
    manager.shutdown().unwrap();
    let content = fs::read_to_string(root.join("editable")).unwrap();
    fs::remove_dir_all(root).unwrap();
    assert_eq!(result.unwrap()["content"], "human\n");
    assert_eq!(content, "human\n");
    assert_eq!(turn.as_deref(), Some("active-save"));
}

#[test]
fn human_save_blocks_an_inflight_models_stale_write_and_keeps_tool_context_adjacent() {
    let _saves = lock(&HUMAN_SAVES);
    let script = Script::new(vec![Message {
        role: "assistant".into(),
        tool_calls: vec![ToolCall {
            id: "stale-write".into(),
            name: "write_file".into(),
            arguments: json!({"path":"editable","content":"stale model text"}),
        }],
        ..Message::default()
    }]);
    script.release.store(false, Ordering::Release);
    let (root, manager, session) = fixture(&script);
    fs::write(root.join("editable"), "before").unwrap();
    session.submit("editor", input("edit this file")).unwrap();
    wait(|| !lock(&script.requests).is_empty());
    let mut save = read_file(root.to_str().unwrap(), "editable").unwrap();
    save["content"] = json!("human text");
    let saved = session.save_file("editor", save).unwrap();
    assert_eq!(saved["content"], "human text");
    assert_eq!(
        saved["version"],
        read_file(root.to_str().unwrap(), "editable").unwrap()["version"]
    );
    script.release.store(true, Ordering::Release);
    done(&session);
    assert_eq!(
        fs::read_to_string(root.join("editable")).unwrap(),
        "human text"
    );
    let requests = lock(&script.requests);
    assert_eq!(requests.len(), 2);
    assert!(
        !requests[0]
            .messages
            .iter()
            .any(|message| message.text.contains("native file editor"))
    );
    let messages = &requests[1].messages;
    let call = messages
        .iter()
        .position(|message| !message.tool_calls.is_empty())
        .unwrap();
    assert_eq!(messages[call + 1].role, "tool");
    assert!(messages[call + 1].text.contains("native human editor"));
    assert!(
        messages
            .iter()
            .any(|message| message.text.contains("native file editor"))
    );
    drop(requests);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn human_save_uncertain_record_still_invalidates_tools_and_releases_reservation() {
    let _saves = lock(&HUMAN_SAVES);
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let tools = session.toolset();
    fs::write(root.join("editable"), "before").unwrap();
    let mut save = read_file(root.to_str().unwrap(), "editable").unwrap();
    // a body without the text must not empty the file
    save.as_object_mut().unwrap().remove("content");
    assert!(session.save_file("editor", save.clone()).is_err());
    assert_eq!(fs::read_to_string(root.join("editable")).unwrap(), "before");
    save["content"] = json!("human");
    lock(&session.inner).journal.fail_next_sync();
    assert_eq!(
        session.save_file("editor", save).unwrap_err().code,
        ErrorCode::SavedUncertain
    );
    assert!(!lock(&session.inner).saving);
    assert_eq!(fs::read_to_string(root.join("editable")).unwrap(), "human");
    let result = tools.execute(
        &ToolCall {
            id: "stale".into(),
            name: "write_file".into(),
            arguments: json!({"path":"editable","content":"stale"}),
        },
        &AtomicBool::new(false),
    );
    assert!(result.failed, "{}", result.text);
    assert!(result.text.contains("native human editor"));
    // no leaked publication/target guard may block another versioned save.
    let mut next = read_file(root.to_str().unwrap(), "editable").unwrap();
    next["content"] = json!("second human save");
    assert_eq!(
        session.save_file("editor", next).unwrap_err().code,
        ErrorCode::SavedUncertain
    );
    assert_eq!(
        fs::read_to_string(root.join("editable")).unwrap(),
        "second human save"
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn human_save_rejects_stale_version_and_records_context() {
    let _saves = lock(&HUMAN_SAVES);
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    fs::write(root.join("editable"), "before\n").unwrap();
    let original = read_file(root.to_str().unwrap(), "editable").unwrap();
    let mut save = original.clone();
    save["content"] = json!("after\n");
    let saved = session.save_file("editor", save.clone()).unwrap();
    assert_ne!(saved["version"], original["version"]);
    assert_eq!(
        session.save_file("editor", save).unwrap_err().code,
        ErrorCode::Conflict
    );
    assert!(
        session
            .events()
            .iter()
            .any(|e| text(e, "type") == "file.edit")
    );
    assert!(
        lock(&session.inner)
            .state
            .messages()
            .iter()
            .any(|m| m.text.contains("native file editor"))
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unloaded_listing_does_not_recover_or_acquire_writer_lock() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                json!({"id":"unfinished"}),
                AppendClass::Normal,
            )
            .unwrap();
    }
    let before = fs::read(manager.path(&id)).unwrap();
    let observer = Manager::open(private_config(root.join("sessions"))).unwrap();
    let summary = observer.describe(&id).unwrap();
    assert_eq!(summary["turn"], "unfinished");
    assert!(!summary.as_object().unwrap().contains_key("instructions"));
    assert_eq!(lock(&observer.sessions).len(), 0);
    assert_eq!(before, fs::read(manager.path(&id)).unwrap());
    assert_eq!(observer.list().unwrap().len(), 1);
    observer.shutdown().unwrap();
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn listing_summaries_survive_a_restart_until_the_journal_changes() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    let directory = root.join("sessions");
    let observer = Manager::open(private_config(directory.clone())).unwrap();
    let listed = observer.list().unwrap();
    observer.shutdown().unwrap();
    let restarted = Manager::open(private_config(directory.clone())).unwrap();
    assert!(directory.join(catalog::CACHE_FILE_NAME).is_file());
    assert_eq!(restarted.list().unwrap(), listed);
    assert_eq!(restarted.catalog.stats().folds, 0);
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                json!({"id":"later"}),
                AppendClass::Normal,
            )
            .unwrap();
    }
    assert_eq!(restarted.describe(&id).unwrap()["turn"], "later");
    assert_eq!(restarted.catalog.stats().folds, 1);
    restarted.shutdown().unwrap();
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn shutdown_cancels_all_sessions_before_waiting_for_any() {
    let (root, manager, first) = fixture(&Script::new(vec![]));
    let second = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec!["PATH=/usr/bin:/bin".into()],
            settings_for_test(),
            None,
        )
        .unwrap();
    let sessions = [first, second];
    let flags = sessions.each_ref().map(|session| {
        let cancel = Arc::new(AtomicBool::new(false));
        lock(&session.inner).cancel = Some(cancel.clone());
        cancel
    });
    let shutdown = thread::spawn(move || manager.shutdown());
    let deadline = Instant::now() + Duration::from_secs(5);
    let all_cancelled = || flags.iter().all(|flag| flag.load(Ordering::Acquire));
    while !all_cancelled() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    // Keep both turns unsettled until observation; release them even on failure.
    let cancelled_before_settling = all_cancelled();
    for session in &sessions {
        lock(&session.inner).cancel = None;
        session.changed.notify_all();
    }
    shutdown.join().unwrap().unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(
        cancelled_before_settling,
        "not all sessions were cancelled before settling"
    );
}

#[test]
fn shutdown_caches_loaded_summaries_for_the_next_start() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    session.submit("client", input("hello")).unwrap();
    done(&session);
    manager.shutdown().unwrap();
    let restarted = Manager::open(private_config(root.join("sessions"))).unwrap();
    // listed from the cache, without folding the journal, as a fold would.
    let cached = restarted.describe(&id).unwrap();
    assert_eq!(restarted.catalog.stats().folds, 0);
    assert_eq!(
        restarted.list_fresh().unwrap(),
        std::slice::from_ref(&cached)
    );
    assert_eq!(text(&cached, "status"), "idle");
    restarted.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn shutdown_does_not_cache_a_row_for_an_uncertain_append() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let id = session.id();
    {
        let mut owner = lock(&session.inner);
        owner.journal.fail_next_sync();
        assert!(
            session
                .append(
                    &mut owner,
                    "turn.start",
                    "turn_start",
                    json!({"id":"uncertain"}),
                    AppendClass::Normal,
                )
                .is_err()
        );
        assert!(owner.journal.pending());
        assert!(owner.state.turn.is_none());
    }
    manager.shutdown().unwrap();
    let restarted = Manager::open(private_config(root.join("sessions"))).unwrap();
    let described = restarted.describe(&id).unwrap();
    assert_eq!(described["turn"], "uncertain");
    assert_eq!(restarted.catalog.stats().folds, 1);
    restarted.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

struct BranchFactory {
    parent: Script,
    child: Script,
}
impl RuntimeFactory for BranchFactory {
    fn provider(&self, settings: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(if settings.model == "child" {
            self.child.clone()
        } else {
            self.parent.clone()
        }))
    }
}
#[test]
fn child_intent_is_durable_results_are_delivered_and_children_can_delegate() {
    let parent = Script::new(vec![
        Message {
            role: "assistant".into(),
            tool_calls: vec![ToolCall {
                id: "child-call".into(),
                name: "subagent".into(),
                arguments: json!({"task":"Check the fixture","provider":"test","model":"child"}),
            }],
            ..Default::default()
        },
        Message {
            role: "assistant".into(),
            text: "independent work finished".into(),
            ..Default::default()
        },
    ]);
    let child = Script::new(vec![Message {
        role: "assistant".into(),
        text: "child verified the fixture".into(),
        ..Default::default()
    }]);
    let root = std::env::temp_dir().join(format!("ev-delegation-test-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(BranchFactory {
        parent: parent.clone(),
        child: child.clone(),
    }));
    config.config_directory = root.join("home");
    config.user_home = root.clone();
    let manager = Manager::open(config).unwrap();
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            Settings {
                provider: "test".into(),
                model: "parent".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    session
        .submit("client", input("delegate this check"))
        .unwrap();
    wait(|| {
        let owner = lock(&session.inner);
        owner
            .state
            .view
            .delegations()
            .first()
            .is_some_and(|d| d.delivered)
    });
    assert!(
        session
            .events()
            .iter()
            .any(|e| !text(&e["message"], "delegation").is_empty()
                && text(&e["message"], "text").contains("child verified the fixture"))
    );
    let child_requests = lock(&child.requests);
    assert!(!child_requests.is_empty());
    assert!(child_requests.iter().all(|r| {
        r.tools.iter().any(|tool| tool.name == "subagent")
            && r.tools.iter().all(|tool| tool.name != "ask")
    }));
    drop(child_requests);
    let events = session.events();
    let intent = events
        .iter()
        .position(|e| text(&e["delegation"], "action") == "start")
        .unwrap();
    let result = events
        .iter()
        .position(|e| text(&e["message"], "tool_call_id") == "child-call")
        .unwrap();
    assert!(intent < result);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn restart_pauses_goal_even_when_crash_precedes_first_input() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "goal",
                "goal",
                json!({"id":new_id(),"action":"set","objective":"unfinished"}),
                AppendClass::Normal,
            )
            .unwrap();
    }
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    let manager = Manager::open(private_config(root.join("sessions"))).unwrap();
    assert_eq!(manager.get(&id).unwrap().info()["goal"]["status"], "paused");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn restart_keeps_a_historical_turn_limited_goal_stopped_until_resume() {
    let script = Script::new(vec![]);
    script.release.store(false, Ordering::Release);
    let (root, manager, session) = fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    let goal = new_id();
    {
        let mut owner = lock(&session.inner);
        for change in [
            json!({"id":goal,"action":"set","objective":"Finish","budget":8}),
            json!({"id":goal,"action":"limit","limit":"turns","reason":"Used its 8 turns"}),
        ] {
            session
                .append(&mut owner, "goal", "goal", change, AppendClass::Normal)
                .unwrap();
        }
    }
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(script.clone()));
    let manager = Manager::open(config).unwrap();
    let session = manager.get(&id).unwrap();
    let info = session.info();
    assert_eq!(info["goal"]["status"], "budget_limited");
    assert_eq!(info["goal"]["reason"], "Used its 8 turns");
    assert_eq!(info["queued"], 0);
    assert!(lock(&script.requests).is_empty());
    session.goal("client", json!({"action":"resume"})).unwrap();
    wait(|| lock(&script.requests).len() == 1);
    assert_eq!(session.info()["goal"]["id"], goal);
    assert_eq!(session.info()["goal"]["status"], "working");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_question_schema_accepts_model_output_and_records_answer() {
    let script = Script::new(vec![
        Message {
            role: "assistant".into(),
            tool_calls: vec![ToolCall {
                id: "question-call".into(),
                name: "ask".into(),
                arguments: json!({"questions":[{"question":"Which scope?","options":[{"title":"small","description":"bounded change","recommended":true},{"title":"large"}]}]}),
            }],
            ..Default::default()
        },
        Message {
            role: "assistant".into(),
            text: "answered".into(),
            ..Default::default()
        },
    ]);
    let (root, manager, session) = fixture(&script);
    session.submit("client", input("ask a question")).unwrap();
    wait(|| session.info()["status"] == "question");
    let question = session.info()["question"].clone();
    session
        .answer_raw(
            "client",
            json!({"question":question["id"],"answers":[{"text":"small","options":[]}]}),
            false,
        )
        .unwrap();
    done(&session);
    let requests = lock(&script.requests);
    let advertised = &requests[0]
        .tools
        .iter()
        .find(|t| t.name == "ask")
        .unwrap()
        .parameters;
    assert_eq!(
        advertised["properties"]["questions"]["items"]["required"][0],
        "question"
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// The model that asked a question and then ends without words has
/// finished: "ask me ... and stop" ends there. Other empty responses are
/// still retried, and fail after three.
#[test]
fn an_empty_response_after_an_answered_question_ends_the_turn() {
    let empty = || Message {
        role: "assistant".into(),
        ..Default::default()
    };
    let script = Script::new(vec![
        Message {
            role: "assistant".into(),
            tool_calls: vec![ToolCall {
                id: "question-call".into(),
                name: "ask".into(),
                arguments: json!({"questions":[{"question":"Which pet?","options":[{"title":"cat"},{"title":"dog"}]}]}),
            }],
            ..Default::default()
        },
        empty(),
        empty(),
        empty(),
    ]);
    let (root, manager, session) = fixture(&script);
    session.submit("client", input("ask me and stop")).unwrap();
    wait(|| session.info()["status"] == "question");
    let question = session.info()["question"].clone();
    session
        .answer_raw(
            "client",
            json!({"question":question["id"],"answers":[{"options":[1]}]}),
            false,
        )
        .unwrap();
    done(&session);
    let ends: Vec<_> = session
        .events()
        .into_iter()
        .filter(|event| text(event, "type") == "turn.end")
        .collect();
    assert_eq!(ends[0]["turn_end"]["status"], "done", "{ends:?}");
    assert_eq!(
        lock(&script.requests).len(),
        2,
        "no retry of the ended turn"
    );

    // the same silence with no question before it is retried, then fails.
    for _ in 0..3 {
        script.reply(empty());
    }
    session.submit("client", input("say something")).unwrap();
    wait(|| {
        session
            .events()
            .iter()
            .filter(|event| text(event, "type") == "turn.end")
            .count()
            == 2
    });
    let end = session
        .events()
        .into_iter()
        .rfind(|event| text(event, "type") == "turn.end")
        .unwrap();
    assert_eq!(
        end["turn_end"]["error"],
        "the model returned empty responses"
    );
    assert_eq!(lock(&script.requests).len(), 5);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// A fork copies what happened, not what is still allowed: at a message
/// recorded while a question waits, a call is open and an input is queued,
/// only the source can answer, finish and run them.
#[test]
fn a_fork_of_waiting_work_can_only_read_it() {
    use save_attachment::{attached_input, call};
    let script = Script::new(vec![
        Message {
            role: "assistant".into(),
            tool_calls: vec![ToolCall {
                id: "question-call".into(),
                name: "ask".into(),
                arguments: json!({"questions":[{"question":"Delete it?","options":[{"title":"yes"},{"title":"no"}]}]}),
            }],
            ..Default::default()
        },
        Message {
            role: "assistant".into(),
            text: "kept".into(),
            ..Default::default()
        },
        Message {
            role: "assistant".into(),
            text: "queued work ran".into(),
            ..Default::default()
        },
    ]);
    let (root, manager, session) = fixture(&script);
    let id = session.id();
    session.claim("owner").unwrap();
    session.submit("owner", input("ask me")).unwrap();
    wait(|| session.info()["status"] == "question");
    let question = session.info()["question"].clone();
    let answer = json!({"question":question["id"],"answers":[{"options":[1]}]});
    // one image waits in the queue, the other was only uploaded.
    let gif = |byte| {
        let mut gif = save_attachment::GIF.to_vec();
        gif[16] = byte;
        gif
    };
    let (mut queued, waiting) = attached_input(&session, &gif(0x80));
    let (_, uploaded) = attached_input(&session, &gif(0x81));
    queued.mode = "queue".into();
    session.submit("owner", queued.clone()).unwrap();
    session
        .record(json!({"role":"user","text":"fork here"}))
        .unwrap();
    let source = session.events();
    let boundary = session.last_seq();

    // another incarnation of the source is refused, and leaves nothing.
    let target = new_id();
    let stale = manager.fork_with_labels(&id, &target, boundary, Some(&new_id()), None);
    assert_eq!(stale.err().unwrap().code, ErrorCode::Conflict);
    assert!(!manager.path(&target).exists());
    assert_eq!(session.events(), source);

    let fork = manager.fork(&id, &target, boundary).unwrap();
    {
        let owner = lock(&fork.inner);
        assert_eq!(owner.controller, "");
        assert!(owner.state.turn.is_none());
        assert!(owner.state.question.is_none());
        assert_eq!(owner.state.open_calls().len(), 0);
        assert_eq!(owner.state.queue(), []);
    }
    assert_eq!(fork.info()["status"], "idle");
    let copied = fork.events();
    let result = copied
        .iter()
        .find(|event| event["message"]["tool_call_id"] == "question-call")
        .unwrap();
    assert_eq!(result["message"]["failed"], true);
    let refused = fork.answer_raw("owner", answer.clone(), false).unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    let cancel = AtomicBool::new(false);
    let saved = fork.toolset().execute(&call(&waiting, "waiting"), &cancel);
    assert!(
        saved.failed && saved.text.contains("delivered human input"),
        "{}",
        saved.text
    );
    assert_eq!(fork.blob(&uploaded).unwrap_err().code, ErrorCode::NotFound);
    assert_eq!(fork.events(), copied, "nothing ran in the fork");
    assert_eq!(lock(&script.requests).len(), 1);

    // the source has only the fork's receipt more, and goes on as before.
    let after = session.events();
    assert_eq!(after[..source.len()], source);
    assert_eq!(after.len(), source.len() + 1);
    assert_eq!(after[source.len()]["type"], ev_protocol::TYPE_FORK_CREATED);
    assert_eq!(session.info()["question"], question);
    session.answer_raw("owner", answer, false).unwrap();
    wait(|| {
        let events = session.events();
        let end = input_turn_end(&events, &queued.id);
        end.is_some_and(|end| end["turn_end"]["status"] == "done")
    });
    assert_eq!(lock(&script.requests).len(), 3);
    assert_eq!(fork.events(), copied);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_empty_response_after_an_ask_with_no_reply_is_retried() {
    let empty = || Message {
        role: "assistant".into(),
        ..Default::default()
    };
    // an ask the tool refuses asks no one, so no reply came
    let script = Script::new(vec![
        Message {
            role: "assistant".into(),
            tool_calls: vec![ToolCall {
                id: "question-call".into(),
                name: "ask".into(),
                arguments: json!({"questions":[]}),
            }],
            ..Default::default()
        },
        empty(),
        empty(),
        empty(),
    ]);
    let (root, manager, session) = fixture(&script);
    session.submit("client", input("ask me and stop")).unwrap();
    done(&session);
    let end = session
        .events()
        .into_iter()
        .rfind(|event| text(event, "type") == "turn.end")
        .unwrap();
    assert_eq!(
        end["turn_end"]["error"], "the model returned empty responses",
        "{end}"
    );
    assert_eq!(lock(&script.requests).len(), 4, "the silence was retried");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn final_steering_delivery_error_is_recorded_on_the_turn() {
    let script = Script::new(vec![]);
    script.release.store(false, Ordering::Release);
    let (root, manager, session) = fixture(&script);
    session.submit("client", input("answer this")).unwrap();
    wait(|| !lock(&script.requests).is_empty());
    let first = input("one more thing");
    let first_id = first.id.clone();
    let second = input(&"x".repeat(8192));
    let second_id = second.id.clone();
    session.submit("client", first).unwrap();
    session.submit("client", second).unwrap();
    {
        let mut owner = lock(&session.inner);
        // leave room for the answer, first delivery, and turn end, but not
        // the second delivery. this is a capacity refusal, not a torn write.
        owner.journal.limit = Some(owner.journal.size + 4096);
    }
    script.release.store(true, Ordering::Release);
    done(&session);
    let events = session.events();
    let delivered = |id: &str| events.iter().any(|e| e["message"]["input"] == id);
    assert!(delivered(&first_id));
    assert!(!delivered(&second_id));
    assert_eq!(lock(&script.requests).len(), 1);
    let end = events.iter().find(|e| e["type"] == "turn.end").unwrap();
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
    assert_eq!(
        end["turn_end"]["error"], "the session log reached its size limit; start a new session",
        "{end}"
    );
}

#[derive(Clone)]
struct FailingRecordProvider {
    session: Arc<Mutex<std::sync::Weak<Session>>>,
    calls: Arc<std::sync::atomic::AtomicUsize>,
}
impl RuntimeFactory for FailingRecordProvider {
    fn provider(&self, _: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(self.clone()))
    }
}
impl Provider for FailingRecordProvider {
    fn model(&self) -> &'static str {
        "test"
    }
    fn complete(
        &self,
        _: &Request,
        _: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        let first = self.calls.fetch_add(1, Ordering::AcqRel) == 0;
        let text = if first {
            "previous answer"
        } else {
            "next answer"
        };
        progress(Progress::Text(text.into()));
        if first {
            lock(&self.session)
                .upgrade()
                .unwrap()
                .inner
                .lock()
                .unwrap()
                .journal
                .fail_next_sync();
        }
        Ok(Response {
            message: Message {
                role: "assistant".into(),
                text: text.into(),
                ..Default::default()
            },
            usage: Usage {
                input_tokens: 7,
                output_tokens: 3,
                ..Default::default()
            },
            ..Default::default()
        })
    }
}
#[test]
fn failed_assistant_record_recovery_is_exact_and_retains_provider_usage() {
    let root = std::env::temp_dir().join(format!("ev-record-recovery-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let provider = FailingRecordProvider {
        session: Arc::default(),
        calls: Arc::default(),
    };
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(provider.clone()));
    config.config_directory = root.join("home");
    let manager = Manager::open(config).unwrap();
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            Settings {
                provider: "test".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    *lock(&provider.session) = Arc::downgrade(&session);
    session.submit("client", input("first")).unwrap();
    wait(|| {
        let owner = lock(&session.inner);
        owner.broken.is_some() && owner.cancel.is_none()
    });
    session.submit("client", input("continue")).unwrap();
    done(&session);
    let events = session.events();
    assert_eq!(
        events
            .iter()
            .filter(|event| event["message"]["text"] == "previous answer")
            .count(),
        1
    );
    let ended: Vec<_> = events
        .iter()
        .filter_map(|event| event.get("turn_end"))
        .collect();
    assert_eq!(ended.len(), 2);
    assert_eq!(ended[0]["usage"]["input_tokens"], 7);
    assert_eq!(ended[0]["usage"]["output_tokens"], 3);
    assert_eq!(ended[0]["status"], "error");
    assert_eq!(lock(&session.inner).state.last_seq, events.len() as u64);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn close_retry_finishes_the_same_durable_close_after_sync_failure() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    lock(&session.inner).journal.fail_next_sync();
    assert!(session.close("client").is_err());
    assert_ne!(session.info()["status"], "closed");
    session.close("client").unwrap();
    assert_eq!(session.info()["status"], "closed");
    assert_eq!(
        session
            .events()
            .iter()
            .filter(|event| event["type"] == "close")
            .count(),
        1
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn retrying_uncertain_input_runs_it_once_without_discarding_it() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let request = input("run this once");
    lock(&session.inner).journal.fail_next_sync();
    assert!(session.submit("client", request.clone()).is_err());
    assert!(lock(&script.requests).is_empty());
    session.submit("client", request.clone()).unwrap();
    done(&session);
    let events = session.events();
    assert_eq!(
        events
            .iter()
            .filter(|event| event["input"]["id"] == request.id)
            .count(),
        1
    );
    assert!(
        !events
            .iter()
            .any(|event| event["discard"]["input"] == request.id)
    );
    assert_eq!(lock(&script.requests).len(), 1);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_turn_repairs_invalid_visual_and_accounts_for_both_model_calls() {
    let invalid = "```svg\n<svg><unclosed>\n```";
    let valid = "```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\"><rect width=\"10\" height=\"10\"/></svg>\n```";
    let script = Script::new(
        vec![invalid, valid]
            .into_iter()
            .map(|text| Message {
                role: "assistant".into(),
                text: text.into(),
                ..Default::default()
            })
            .collect(),
    );
    let (root, manager, session) = fixture(&script);
    session.submit("client", input("draw a diagram")).unwrap();
    done(&session);
    let events = session.events();
    assert!(
        events
            .iter()
            .any(|event| event["diagram_repair"]["status"] == "requested")
    );
    assert!(
        events
            .iter()
            .any(|event| event["diagram_repair"]["status"] == "corrected")
    );
    let end = events
        .iter()
        .find_map(|event| event.get("turn_end"))
        .unwrap();
    assert_eq!(end["usage"]["input_tokens"], 6);
    assert_eq!(end["usage"]["output_tokens"], 4);
    assert_eq!(lock(&script.requests).len(), 2);
    // the reply and its repair each link to the records their request
    // was built from: every message before their own, and for the repair
    // also the instruction its requested event adds.
    let calls: Vec<_> = events
        .iter()
        .filter(|event| !event["message"]["call"].is_null())
        .collect();
    let ends: Vec<_> = calls
        .iter()
        .map(|recorded| {
            let before = events.iter().filter(|event| {
                event["seq"].as_u64() < recorded["seq"].as_u64()
                    && (text(event, "type") == "message"
                        || event["diagram_repair"]["status"] == "requested")
            });
            let end = recorded["message"]["call"]["record_end"].as_u64();
            (end, before.count() as u64)
        })
        .collect();
    assert_eq!(ends, [(Some(1), 1), (Some(3), 3)]);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// Answers with the cache facts an adapter gives, or with none.
#[derive(Clone)]
struct Reporting(Option<ev_provider::Cache>);
impl Provider for Reporting {
    fn model(&self) -> &'static str {
        "test-model"
    }
    fn complete(
        &self,
        _: &Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        Ok(Response {
            message: Message {
                role: "assistant".into(),
                text: "done".into(),
                ..Message::default()
            },
            stats: ev_provider::Stats {
                cache: self.0,
                ..ev_provider::Stats::default()
            },
            ..Response::default()
        })
    }
}
impl RuntimeFactory for Reporting {
    fn provider(&self, _: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(self.clone()))
    }
}

#[test]
fn a_call_records_the_cache_facts_its_adapter_gives_and_no_others() {
    let facts = ev_provider::Cache {
        reported: ev_provider::CacheReported {
            read: true,
            write: false,
        },
        images_left_out: 4,
        breakpoints: ev_provider::Breakpoints::Refused,
    };
    for cache in [None, Some(facts)] {
        let (root, manager, session) = fixture_with(Arc::new(Reporting(cache)));
        session.submit("client", input("hello")).unwrap();
        done(&session);
        let events = session.events();
        let recorded = events
            .iter()
            .rfind(|event| !event["message"]["call"].is_null())
            .unwrap();
        let call = &recorded["message"]["call"];
        if cache.is_some() {
            // a count of zero that was reported: the usage holds no count.
            assert!(call["usage"].get("cached_input_tokens").is_none(), "{call}");
            assert_eq!(call["cache_reported"], json!({"read":true,"write":false}));
            assert_eq!(call["images_left_out"], 4);
            assert_eq!(call["cache_breakpoints"], "refused");
        } else {
            // unknown, which no zero or false stands in for.
            for key in ["cache_reported", "images_left_out", "cache_breakpoints"] {
                assert!(call.get(key).is_none(), "{call}");
            }
        }
        // the request held every message before the answer.
        let before = events
            .iter()
            .filter(|event| {
                text(event, "type") == "message" && event["seq"].as_u64() < recorded["seq"].as_u64()
            })
            .count();
        assert!(before > 0);
        assert_eq!(call["record_end"], before);
        // a client reads the record as the protocol's call.
        let event: ev_protocol::Event = serde_json::from_value(recorded.clone()).unwrap();
        let read = event.message.unwrap().call.unwrap();
        assert_eq!(read.cache_reported, cache.map(|cache| cache.reported));
        assert_eq!(read.images_left_out, cache.map(|_| 4));
        assert_eq!(read.cache_breakpoints, cache.map(|cache| cache.breakpoints));
        assert_eq!(read.record_end, Some(before));
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn a_dropped_mcp_tool_says_how_to_get_it_back() {
    let script = Script::new(vec![Message {
        role: "assistant".into(),
        tool_calls: vec![ToolCall {
            id: "dropped".into(),
            name: "mcp__local__big".into(),
            arguments: json!({}),
        }],
        ..Default::default()
    }]);
    let (root, manager, session) = fixture(&script);
    session.submit("client", input("hello")).unwrap();
    done(&session);
    assert!(session.events().iter().any(|event| {
        event["message"]["tool_call_id"] == "dropped"
            && text(&event["message"], "text").contains("mcp_select_tool")
    }));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn model_cannot_execute_host_tool_that_was_not_offered() {
    let script = Script::new(vec![Message {
        role: "assistant".into(),
        tool_calls: vec![ToolCall {
            id: "hidden-decide".into(),
            name: "decide".into(),
            arguments: json!({}),
        }],
        ..Default::default()
    }]);
    let (root, manager, session) = fixture(&script);
    session.submit("client", input("hello")).unwrap();
    done(&session);
    let events = session.events();
    assert!(
        events
            .iter()
            .any(|event| event["message"]["tool_call_id"] == "hidden-decide"
                && event["message"]["failed"] == true
                && text(&event["message"], "text").contains("not offered"))
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_call_to_a_tool_named_differently_is_answered_with_the_one_that_means_it() {
    let script = Script::new(vec![Message {
        role: "assistant".into(),
        tool_calls: vec![
            ToolCall {
                id: "wrong-name".into(),
                name: "bash".into(),
                arguments: json!({"command":"printf hi"}),
            },
            ToolCall {
                id: "no-such-tool".into(),
                name: "frobnicate".into(),
                arguments: json!({}),
            },
        ],
        ..Default::default()
    }]);
    let (root, manager, session) = fixture(&script);
    session.submit("client", input("hello")).unwrap();
    done(&session);
    let events = session.events();
    let answer = |id: &str| {
        events
            .iter()
            .find(|event| event["message"]["tool_call_id"] == id)
            .map(|event| text(&event["message"], "text"))
            .unwrap_or_default()
    };
    // a near miss names the tool that would have run it.
    let bash = answer("wrong-name");
    assert!(bash.contains("not offered"), "{bash}");
    assert!(bash.contains("shell"), "{bash}");
    // an invented name says the name is the problem, not the permission.
    let invented = answer("no-such-tool");
    assert!(invented.contains("not offered"), "{invented}");
    assert!(
        invented.contains("is not one of the tools this request offers"),
        "{invented}"
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn prompt_sync_failure_prevents_provider_dispatch_and_an_unchanged_prompt_is_recorded_once() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    append_event(&session, "turn.start", "turn_start", json!({"id":"manual"}));
    lock(&session.inner).journal.fail_next_sync();
    let (_, error) = session.run_loop(
        &Settings {
            provider: "test".into(),
            ..Default::default()
        },
        &AtomicBool::new(false),
    );
    assert!(error.unwrap().contains("injected sync failure"));
    assert_eq!(lock(&script.requests).len(), 0);
    session.submit("client", input("retry")).unwrap();
    done(&session);
    let prompts: Vec<_> = session
        .events()
        .into_iter()
        .filter(|event| event["type"] == "prompt")
        .collect();
    assert_eq!(prompts.len(), 1);
    assert_eq!(
        prompts[0]["prompt"]["tools"],
        json!(lock(&script.requests)[0].tools)
    );
    // a later turn records only a prompt that changed.
    let mut changed = lock(&script.requests)[0].clone();
    changed.instructions.push_str(" changed");
    append_event(
        &session,
        "turn.start",
        "turn_start",
        json!({"id":"changed"}),
    );
    session.capture_prompt(&changed, "system").unwrap();
    let last = session.events().pop().unwrap();
    assert_eq!(last["prompt"]["turn"], "changed");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[cfg(unix)]
#[test]
fn hosted_claude_consumes_steering_in_one_turn_with_captured_native_policy() {
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!("ev-hosted-steering-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let executable = root.join("claude-fixture");
    fs::write(&executable,r#"#!/bin/sh
printf '%s\n' "$@" >> "$EV_FIXTURE_LOG.args"
IFS= read -r initialize
printf '%s\n' '{"type":"control_response","response":{"request_id":"ev-initialize","subtype":"success"}}'
IFS= read -r request
printf '%s\n' "$request" >> "$EV_FIXTURE_LOG"
if test ! -f "$EV_FIXTURE_STARTED"; then
  : > "$EV_FIXTURE_STARTED"
  printf '%s\n' '{"type":"assistant","uuid":"first-envelope","message":{"id":"first-message","role":"assistant","content":[{"type":"text","text":"first round"}]}}'
  while test ! -f "$EV_FIXTURE_RELEASE"; do sleep 0.01; done
else
  printf '%s\n' '{"type":"assistant","uuid":"second-envelope","message":{"id":"second-message","role":"assistant","content":[{"type":"text","text":"second round"}]}}'
fi
printf '%s\n' '{"type":"result","subtype":"success","usage":{"input_tokens":3,"output_tokens":2}}'
"#).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let mut config = private_config(root.join("sessions"));
    config.claude_executable = Some(executable);
    let manager = Manager::open(config).unwrap();
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![
                "PATH=/usr/bin:/bin".into(),
                format!("EV_FIXTURE_LOG={}", root.join("requests").display()),
                format!("EV_FIXTURE_STARTED={}", root.join("started").display()),
                format!("EV_FIXTURE_RELEASE={}", root.join("release").display()),
            ],
            Settings {
                provider: "claude".into(),
                model: "claude-sonnet-5-5".into(),
                effort: "medium".into(),
            },
            None,
        )
        .unwrap();
    session.planning("client", true).unwrap();
    session.submit("client", input("first task")).unwrap();
    wait(|| root.join("started").exists());
    session.submit("client", input("steering task")).unwrap();
    fs::write(root.join("release"), "").unwrap();
    done(&session);
    let events = session.events();
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "turn.start")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "turn.end")
            .count(),
        1
    );
    assert!(
        events
            .iter()
            .any(|event| event["message"]["text"] == "second round")
    );
    let end = events
        .iter()
        .find_map(|event| event.get("turn_end"))
        .unwrap();
    assert_eq!(end["usage"]["input_tokens"], 6);
    assert_eq!(end["usage"]["output_tokens"], 4);
    let prompt = events.iter().find_map(|event| event.get("prompt")).unwrap();
    assert_eq!(prompt["scope"], "claude-system");
    assert!(
        prompt["instructions"]
            .as_str()
            .unwrap()
            .contains("native Read")
    );
    assert!(
        !prompt["instructions"]
            .as_str()
            .unwrap()
            .contains("the skill tool")
    );
    let args = fs::read_to_string(root.join("requests.args")).unwrap();
    assert_eq!(args.matches("--model\nclaude-sonnet-5-5\n").count(), 2);
    assert_eq!(args.matches("--effort\nmedium\n").count(), 2);
    let requests = fs::read_to_string(root.join("requests")).unwrap();
    assert_eq!(requests.lines().count(), 2);
    let second: Value = serde_json::from_str(requests.lines().nth(1).unwrap()).unwrap();
    assert!(second.to_string().contains("steering task"));
    assert!(second.to_string().contains(".ev.local/plans/"));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn creating_after_a_torn_empty_header_reuses_the_requested_identity() {
    let script = Script::new(vec![]);
    let (root, manager, _) = fixture(&script);
    let id = new_id();
    fs::write(manager.path(&id), b"{\"seq\":1,").unwrap();
    let session = manager
        .create(
            &id,
            root.to_str().unwrap(),
            vec![],
            Settings {
                provider: "test".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    assert_eq!(session.info()["id"], id);
    assert_eq!(session.events().len(), 1);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn append_capacity_precedes_authority_validation_without_writing() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let path = manager.path(text(&session.info(), "id"));
    let before_bytes = fs::read(&path).unwrap();
    let mut owner = lock(&session.inner);
    let before_seq = owner.state.last_seq;
    let original_size = owner.journal.size;
    let invalid = json!({"role":"invalid"});
    let error = session
        .append(
            &mut owner,
            "message",
            "message",
            invalid.clone(),
            AppendClass::Normal,
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Invalid);
    owner.journal.size = journal::MAX_LOG_BYTES;
    let error = session
        .append(
            &mut owner,
            "message",
            "message",
            invalid,
            AppendClass::Normal,
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(owner.state.last_seq, before_seq);
    assert!(owner.broken.is_none());
    assert!(!owner.journal.pending());
    assert_eq!(fs::read(&path).unwrap(), before_bytes);
    owner.journal.size = original_size;
    drop(owner);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn prompt_capture_keeps_idle_rejection_and_same_turn_publication() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let subscription = session.subscribe(0).unwrap();
    let mut request = Request {
        instructions: "first policy".into(),
        tools: vec![ev_protocol::model::ToolSpec {
            name: "read_fixture".into(),
            description: "read fixture".into(),
            parameters: json!({"type":"object","properties":{}}).into(),
        }],
        ..Request::default()
    };
    let initial = session.events();
    let error = session.capture_prompt(&request, "system").unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.message, "prompt requires an active turn");
    assert_eq!(session.events(), initial);
    assert!(matches!(
        subscription.receiver.try_recv(),
        Err(flume::TryRecvError::Empty)
    ));
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                json!({"id":"capture"}),
                AppendClass::Normal,
            )
            .unwrap();
    }
    assert_eq!(
        subscription.receiver.try_recv().unwrap()["type"],
        "turn.start"
    );
    session.capture_prompt(&request, "system").unwrap();
    let first = subscription.receiver.try_recv().unwrap();
    assert_eq!(first["prompt"]["instructions"], request.instructions);
    let recorded = session.events();
    let (seq, retained) = {
        let owner = lock(&session.inner);
        (owner.state.last_seq, owner.state.view.prompt.clone())
    };
    session.capture_prompt(&request, "system").unwrap();
    assert_eq!(session.events(), recorded);
    {
        let owner = lock(&session.inner);
        assert_eq!(owner.state.last_seq, seq);
        assert_eq!(owner.state.view.prompt, retained);
        assert!(!owner.journal.pending());
    }
    assert!(matches!(
        subscription.receiver.try_recv(),
        Err(flume::TryRecvError::Empty)
    ));
    for (instructions, scope) in [("changed policy", "system"), ("changed policy", "diagram")] {
        instructions.clone_into(&mut request.instructions);
        let count = session.events().len();
        session.capture_prompt(&request, scope).unwrap();
        let event = subscription.receiver.try_recv().unwrap();
        assert_eq!(event["type"], "prompt");
        assert_eq!(
            event["prompt"],
            json!({"turn":"capture","instructions":instructions,"scope":scope,"tools":request.tools})
        );
        assert_eq!(session.events().len(), count + 1);
    }
    drop(subscription);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn prompt_capture_preserves_numeric_schemas_and_opaque_historical_tools() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let schema: Value = serde_json::from_str(r#"{"type":"object","big":123456789012345678901234567890123456789,"negative_zero":-0.0,"nested":[1.0,1e100,{"tiny":1e-1000}]}"#).unwrap();
    let request = Request {
        instructions: "numeric schema policy".into(),
        tools: vec![ev_protocol::model::ToolSpec {
            name: "numeric_fixture".into(),
            description: "correctness-only schema".into(),
            parameters: schema.into(),
        }],
        ..Request::default()
    };
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                json!({"id":"raw-tools"}),
                AppendClass::Normal,
            )
            .unwrap();
    }
    session.capture_prompt(&request, "system").unwrap();
    let expected = json!(request.tools);
    assert_eq!(
        session.events().last().unwrap()["prompt"]["tools"],
        expected
    );
    let recorded = session.events();
    session.capture_prompt(&request, "system").unwrap();
    assert_eq!(session.events(), recorded);
    // admission retains integer -0 as written, so the same request is
    // captured once.
    let mut integer_zero = request.clone();
    Arc::make_mut(&mut integer_zero.tools[0].parameters)["integer_negative_zero"] =
        serde_json::from_str("-0").unwrap();
    session.capture_prompt(&integer_zero, "system").unwrap();
    {
        let owner = lock(&session.inner);
        let previous = owner.state.view.prompt.as_ref().unwrap();
        assert_eq!(
            previous.tools[0].value()["parameters"]["integer_negative_zero"].to_string(),
            "-0"
        );
    }
    let events = session.events();
    assert_eq!(
        events.last().unwrap()["prompt"]["tools"],
        json!(integer_zero.tools)
    );
    session.capture_prompt(&integer_zero, "system").unwrap();
    assert_eq!(session.events(), events);
    let mut unknown = expected[0].clone();
    unknown["future"] = json!({"must_preserve":true});
    for historic in [
        unknown,
        Value::Null,
        json!("opaque scalar"),
        json!({"name":"numeric_fixture"}),
    ] {
        {
            let mut owner = lock(&session.inner);
            session.append(&mut owner, "prompt", "prompt", json!({"turn":"raw-tools","instructions":request.instructions,"scope":"system","tools":[historic]}), AppendClass::Normal).unwrap();
        }
        let count = session.events().len();
        session.capture_prompt(&request, "system").unwrap();
        let events = session.events();
        assert_eq!(events.len(), count + 1);
        assert_eq!(events.last().unwrap()["prompt"]["tools"], expected);
        assert_eq!(
            serde_json::to_vec(&events.last().unwrap()["prompt"]["tools"]).unwrap(),
            serde_json::to_vec(&expected).unwrap()
        );
    }
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn stale_interrupt_takeover_leaves_the_replacement_turn_alone() {
    let (root, manager, session) = fixture(&Script::default());
    session.claim("desk").unwrap();
    append_event(&session, "turn.start", "turn_start", json!({"id":"B"}));
    let cancel = Arc::new(AtomicBool::new(false));
    lock(&session.inner).cancel = Some(cancel.clone());
    let subscription = session.subscribe(0).unwrap();

    let guarded = ev_protocol::command::Interrupt {
        expected_incarnation: Some("stale".into()),
        expect: Some(ev_protocol::command::ExpectTurn {
            turn: "B".into(),
            last_input: None,
        }),
        take_control: true,
        ..Default::default()
    };
    let error = session.interrupt_command("phone", &guarded).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.reason, Some("session_incarnation_mismatch"));
    assert_eq!(session.info()["controller"], "desk");
    assert_eq!(session.info()["turn"], "B");
    assert!(!cancel.load(Ordering::Acquire));
    assert!(subscription.receiver.is_empty());

    let error = session
        .interrupt_with_control("phone", "A", true)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(session.info()["controller"], "desk");
    assert_eq!(session.info()["turn"], "B");
    assert!(!cancel.load(Ordering::Acquire));
    assert!(subscription.receiver.is_empty());

    session.interrupt_with_control("phone", "B", true).unwrap();
    assert!(cancel.load(Ordering::Acquire));
    assert_eq!(session.info()["controller"], "phone");
    let frame = subscription.receiver.try_recv().unwrap();
    assert_eq!(frame["control"]["client"], "phone");
    assert!(subscription.receiver.is_empty());

    // desk reclaims control before the canceled turn can finish.
    session.claim("desk").unwrap();
    let frame = subscription.receiver.try_recv().unwrap();
    assert_eq!(frame["control"]["client"], "desk");
    session.interrupt_with_control("phone", "B", true).unwrap();
    assert_eq!(session.info()["controller"], "desk");
    assert!(subscription.receiver.is_empty());

    lock(&session.inner).cancel = None;
    let error = session
        .interrupt_with_control("phone", "B", true)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(session.info()["controller"], "desk");
    assert!(subscription.receiver.is_empty());

    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn interrupt_guard_refuses_a_newer_delivered_input_in_the_same_turn() {
    let (root, manager, session) = fixture(&Script::default());
    session.claim("desk").unwrap();
    append_event(
        &session,
        "input",
        "input",
        json!({"id":"first","text":"first","mode":"queue"}),
    );
    append_event(&session, "turn.start", "turn_start", json!({"id":"turn"}));
    append_event(
        &session,
        "message",
        "message",
        json!({"role":"user","text":"first","input":"first"}),
    );
    append_event(
        &session,
        "input",
        "input",
        json!({"id":"next","text":"next","mode":"queue"}),
    );
    let cancel = Arc::new(AtomicBool::new(false));
    lock(&session.inner).cancel = Some(cancel.clone());
    let mut command = ev_protocol::command::Interrupt {
        expected_incarnation: session.info()["incarnation"].as_str().map(str::to_owned),
        expect: Some(ev_protocol::command::ExpectTurn {
            turn: "turn".into(),
            last_input: Some("first".into()),
        }),
        ..Default::default()
    };
    // queued input does not change the last delivery.
    session.interrupt_command("desk", &command).unwrap();
    assert!(cancel.swap(false, Ordering::AcqRel));
    append_event(
        &session,
        "message",
        "message",
        json!({"role":"user","text":"next","input":"next"}),
    );
    let error = session.interrupt_command("desk", &command).unwrap_err();
    assert_eq!(error.reason, Some("interrupt_input_changed"));
    assert!(!cancel.load(Ordering::Acquire));
    assert_eq!(session.info()["controller"], "desk");
    command.expect.as_mut().unwrap().last_input = Some("next".into());
    session.interrupt_command("desk", &command).unwrap();
    assert!(cancel.load(Ordering::Acquire));
    lock(&session.inner).cancel = None;
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// Append an event as the owner would, outside any turn's work.
fn append_event(session: &Session, kind: &str, field: &str, value: Value) {
    session
        .append(
            &mut lock(&session.inner),
            kind,
            field,
            value,
            AppendClass::Normal,
        )
        .unwrap();
}

fn settings_for_test() -> Settings {
    Settings {
        provider: "test".into(),
        model: "test-model".into(),
        ..Settings::default()
    }
}

/// Run `each` on `threads` threads released at once.
fn at_once<T: Send>(threads: usize, each: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let barrier = std::sync::Barrier::new(threads);
    thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|n| {
                let (barrier, each) = (&barrier, &each);
                scope.spawn(move || {
                    barrier.wait();
                    each(n)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    })
}

#[test]
fn concurrent_creates_of_one_id_make_one_session() {
    let (root, manager, _) = fixture(&Script::new(Vec::new()));
    let id = new_id();
    let cwd = root.to_str().unwrap();
    let sessions = at_once(8, |_| {
        manager
            .create(&id, cwd, Vec::new(), settings_for_test(), None)
            .unwrap()
    });
    assert!(sessions.iter().all(|s| Arc::ptr_eq(s, &sessions[0])));
    let journal = fs::read_to_string(root.join("sessions").join(format!("{id}.jsonl"))).unwrap();
    assert_eq!(journal.lines().count(), 1, "one session record");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn concurrent_loads_and_creates_of_one_id_make_one_session() {
    let (root, manager, session) = fixture(&Script::new(Vec::new()));
    let id = text(&session.info(), "id").to_owned();
    manager.shutdown().unwrap();
    drop((manager, session));
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(Script::new(Vec::new())));
    let manager = Manager::open(config).unwrap();
    let cwd = root.to_str().unwrap();
    let sessions = at_once(8, |n| {
        if n % 2 == 0 {
            manager.get(&id).unwrap()
        } else {
            manager
                .create(&id, cwd, Vec::new(), settings_for_test(), None)
                .unwrap()
        }
    });
    assert!(sessions.iter().all(|s| Arc::ptr_eq(s, &sessions[0])));
    assert_eq!(lock(&manager.sessions).len(), 1);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn concurrent_creates_and_loads_of_different_ids_all_succeed() {
    let (root, manager, session) = fixture(&Script::new(Vec::new()));
    let existing = text(&session.info(), "id").to_owned();
    let cwd = root.to_str().unwrap();
    let ids: Vec<_> = (0..8).map(|_| new_id()).collect();
    let created = at_once(8, |n| {
        manager
            .create(&ids[n], cwd, Vec::new(), settings_for_test(), None)
            .unwrap()
    });
    for (session, id) in created.iter().zip(&ids) {
        assert_eq!(text(&session.info(), "id"), id);
    }
    manager.shutdown().unwrap();
    drop((manager, session, created));
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(Script::new(Vec::new())));
    let manager = Manager::open(config).unwrap();
    let mut all = ids.clone();
    all.push(existing);
    let loaded = at_once(all.len(), |n| manager.get(&all[n]).unwrap());
    for (session, id) in loaded.iter().zip(&all) {
        assert_eq!(text(&session.info(), "id"), id);
    }
    assert_eq!(lock(&manager.sessions).len(), all.len());
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_reserved_id_holds_back_its_own_create_and_running_holds_back_fences() {
    let (root, manager, _) = fixture(&Script::new(Vec::new()));
    let (held, other) = (new_id(), new_id());
    let cwd = root.to_str().unwrap();
    let reservation = manager.operations.reserve(manager.admit(&held), &held);
    // another id creates while `held` is reserved.
    manager
        .create(&other, cwd, Vec::new(), settings_for_test(), None)
        .unwrap();
    // a reservation waiting for a slot does not hold a fence back.
    drop(manager.operation());
    let running = reservation.run();
    let released = Arc::new(AtomicBool::new(false));
    let (create, fence) = thread::scope(|scope| {
        let create = scope.spawn(|| {
            let session = manager
                .create(&held, cwd, Vec::new(), settings_for_test(), None)
                .unwrap();
            assert!(released.load(Ordering::Acquire));
            session
        });
        let fence = scope.spawn(|| {
            let _fence = manager.operation();
            released.load(Ordering::Acquire)
        });
        thread::sleep(Duration::from_millis(50));
        released.store(true, Ordering::Release);
        drop(running);
        drop(reservation);
        (create.join().unwrap(), fence.join().unwrap())
    });
    assert!(fence, "the fence waited for the run");
    assert_eq!(text(&create.info(), "id"), held);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_failed_load_releases_its_id_for_a_retry() {
    let (root, manager, session) = fixture(&Script::new(Vec::new()));
    let source = text(&session.info(), "id").to_owned();
    manager.shutdown().unwrap();
    drop((manager, session));
    let sessions = root.join("sessions");
    let records = fs::read_to_string(sessions.join(format!("{source}.jsonl"))).unwrap();
    // a journal whose session id does not match its name fails to load.
    let id = new_id();
    let path = sessions.join(format!("{id}.jsonl"));
    fs::write(&path, &records).unwrap();
    let mut config = private_config(sessions);
    config.runtime = Some(Arc::new(Script::new(Vec::new())));
    let manager = Manager::open(config).unwrap();
    let failures = at_once(8, |_| manager.get(&id).err().unwrap());
    assert!(failures.iter().all(|e| e.code == ErrorCode::Invalid));
    assert!(!lock(&manager.sessions).contains_key(&id));
    fs::write(&path, records.replace(&source, &id)).unwrap();
    let loaded = at_once(8, |_| manager.get(&id).unwrap());
    assert!(loaded.iter().all(|s| Arc::ptr_eq(s, &loaded[0])));
    assert_eq!(text(&loaded[0].info(), "id"), id);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn stored_blob_cannot_read_replacement_after_classifying_legacy() {
    stored_blob_before_delete(true);
}

#[test]
fn stored_blob_returns_complete_bytes_before_delete() {
    stored_blob_before_delete(false);
}

fn stored_blob_before_delete(recreate: bool) {
    const GIF: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff\x21\xf9\x04\x01\x00\x00\x00\x00\x2c\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x01\x44\x00\x3b";
    use sha2::{Digest, Sha256};
    let (root, manager, session) = fixture(&Script::new(Vec::new()));
    let id = text(&session.info(), "id").to_owned();
    let reference = format!("{:x}", Sha256::digest(GIF));
    let blobs = session.blob_directory();
    if !recreate {
        fs::create_dir(&blobs).unwrap();
        fs::write(blobs.join(&reference), GIF).unwrap();
    }
    session.close("owner").unwrap();
    let mut config = (*manager.config).clone();
    config.bugs = None;
    drop(session);
    manager.shutdown().unwrap();
    drop(manager);
    let manager = Manager::open(config).unwrap();
    let classified = Arc::new(std::sync::Barrier::new(2));
    let resume = Arc::new(std::sync::Barrier::new(2));
    *lock(&manager.dormancy.hook) = Some(Arc::new({
        let (classified, resume) = (classified.clone(), resume.clone());
        move |_, step| {
            if step == "legacy blob classified" {
                classified.wait();
                resume.wait();
            }
        }
    }));
    std::thread::scope(|scope| {
        let read = scope.spawn(|| manager.stored_blob(&id, &reference));
        classified.wait();
        drop(manager.admit(&new_id()));
        let queued = Arc::new(std::sync::Barrier::new(2));
        let replace = scope.spawn({
            let queued = queued.clone();
            let (manager, id, root, reference) = (&manager, &id, &root, &reference);
            move || {
                queued.wait();
                manager.delete(id).unwrap();
                if !recreate {
                    return;
                }
                let replacement = manager
                    .create(
                        id,
                        root.to_str().unwrap(),
                        Vec::new(),
                        settings_for_test(),
                        None,
                    )
                    .unwrap();
                let blobs = replacement.blob_directory();
                fs::create_dir(&blobs).unwrap();
                fs::write(blobs.join(reference), GIF).unwrap();
            }
        });
        queued.wait();
        let waiting = manager.operations.wait_for_admission_waiter(&id);
        resume.wait();
        assert!(
            waiting,
            "Delete did not wait on the classified read's reservation"
        );
        let result = read.join().unwrap();
        if recreate {
            let error = result.unwrap_err();
            assert_eq!(error.code, ErrorCode::NotFound, "{error}");
            assert!(error.to_string().contains("no such attachment"));
        } else {
            assert_eq!(result.unwrap(), GIF);
        }
        replace.join().unwrap();
    });
    *lock(&manager.dormancy.hook) = None;
    if recreate {
        assert_eq!(manager.stored_blob(&id, &reference).unwrap(), GIF);
    } else {
        assert_eq!(
            manager.stored_blob(&id, &reference).unwrap_err().code,
            ErrorCode::NotFound
        );
        assert!(!blobs.exists());
        assert!(!manager.path(&id).exists());
        assert!(manager.loaded(&id).is_none());
    }
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn stored_blob_sees_unload_and_recreate_before_reservation() {
    use sha2::{Digest, Sha256};
    let (root, manager, session) = fixture(&Script::new(Vec::new()));
    let id = text(&session.info(), "id").to_owned();
    let bytes = b"stored attachment";
    let reference = format!("{:x}", Sha256::digest(bytes));
    let seed = |session: &Session| {
        let directory = session.blob_directory();
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join(&reference), bytes).unwrap();
    };
    seed(&session);
    drop(session);
    for recreate in [false, true] {
        let entered = Arc::new(std::sync::Barrier::new(2));
        let resume = Arc::new(std::sync::Barrier::new(2));
        *lock(&manager.dormancy.hook) = Some(Arc::new({
            let (entered, resume) = (entered.clone(), resume.clone());
            move |_, step| {
                if step == "before blob reservation" {
                    entered.wait();
                    resume.wait();
                }
            }
        }));
        std::thread::scope(|scope| {
            let read = scope.spawn(|| manager.stored_blob(&id, &reference));
            entered.wait();
            let result = if recreate {
                manager
                    .get(&id)
                    .and_then(|session| session.close("owner"))
                    .and_then(|()| manager.delete(&id))
                    .and_then(|()| {
                        manager
                            .create(
                                &id,
                                root.to_str().unwrap(),
                                Vec::new(),
                                settings_for_test(),
                                None,
                            )
                            .map(|session| seed(&session))
                    })
                    .map(|()| true)
            } else {
                Ok(manager.unload_idle(Duration::ZERO).contains(&id))
            };
            resume.wait();
            assert!(result.unwrap());
            assert_eq!(read.join().unwrap().unwrap(), bytes);
        });
        *lock(&manager.dormancy.hook) = None;
    }
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn stored_blob_rechecks_after_delete_while_reserved() {
    let (root, manager, session) = fixture(&Script::new(Vec::new()));
    let id = text(&session.info(), "id").to_owned();
    session.close("owner").unwrap();
    let queued = Arc::new(std::sync::Barrier::new(2));
    let resume = Arc::new(std::sync::Barrier::new(2));
    *lock(&manager.dormancy.hook) = Some(Arc::new({
        let (queued, resume) = (queued.clone(), resume.clone());
        move |_, step| {
            if step == "blob reserved" {
                queued.wait();
                resume.wait();
            }
        }
    }));
    let reference = "0".repeat(64);
    std::thread::scope(|scope| {
        let read = scope.spawn(|| manager.stored_blob(&id, &reference));
        queued.wait();
        let deleted = manager.delete(&id);
        resume.wait();
        deleted.unwrap();
        let error = read.join().unwrap().unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound);
        assert_eq!(error.message, SessionError::not_found().message);
    });
    *lock(&manager.dormancy.hook) = None;
    assert!(manager.loaded(&id).is_none());
    assert!(!manager.path(&id).exists());
    assert_eq!(
        manager.stored_blob(&id, &reference).unwrap_err().code,
        ErrorCode::NotFound
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn loads_racing_a_delete_never_resurrect_the_session() {
    let (root, manager, session) = fixture(&Script::new(Vec::new()));
    let id = text(&session.info(), "id").to_owned();
    session.close("owner").unwrap();
    manager.shutdown().unwrap();
    drop((manager, session));
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(Script::new(Vec::new())));
    let manager = Manager::open(config).unwrap();
    let results = at_once(9, |n| {
        if n == 0 {
            manager.delete(&id).map(|()| None)
        } else {
            manager.get(&id).map(Some)
        }
    });
    assert!(results[0].is_ok(), "{:?}", results[0].as_ref().err());
    for result in &results[1..] {
        if let Err(error) = result {
            assert!(
                [ErrorCode::NotFound, ErrorCode::Closed].contains(&error.code),
                "{error}"
            );
        }
    }
    assert!(!root.join("sessions").join(format!("{id}.jsonl")).exists());
    assert!(!lock(&manager.sessions).contains_key(&id));
    assert_eq!(
        manager.get(&id).err().map(|e| e.code),
        Some(ErrorCode::NotFound)
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_child_launch_refused_by_shutdown_stays_resumable() {
    let (root, manager, session) = fixture(&Script::new(Vec::new()));
    let parent_id = text(&session.info(), "id").to_owned();
    let child = ev_protocol::child_id(&parent_id, "call-1");
    let intent = json!({"action":"start","machine":"","child":child,"call":"call-1",
        "task":"check the fixture","cwd":"","status":"starting"});
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "delegation",
                "delegation",
                intent,
                AppendClass::Normal,
            )
            .unwrap();
    }
    // shutdown sets the manager's flag before it stops each session, so
    // the follower's launch fails while the parent still accepts records.
    manager.stopped.store(true, Ordering::Release);
    let status = |session: &Session| {
        lock(&session.inner)
            .state
            .view
            .delegations()
            .iter()
            .find(|d| d.child == child)
            .map(|d| d.status.clone())
    };
    let followers = Arc::weak_count(&session);
    session.resume_delegations();
    // the follower is done once it drops its weak parent, unless it
    // recorded an outcome first.
    wait(|| {
        Arc::weak_count(&session) == followers || status(&session).as_deref() != Some("starting")
    });
    assert_eq!(status(&session).as_deref(), Some("starting"));
    // the next load resumes the delegation, and the child runs.
    manager.stopped.store(false, Ordering::Release);
    session.resume_delegations();
    wait(|| status(&session).as_deref() == Some("done"));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_signal_wakes_its_waits_when_set() {
    let signal = Arc::new(Signal::default());
    assert!(!signal.wait(Duration::from_millis(20)));
    let waiter = {
        let signal = signal.clone();
        thread::spawn(move || {
            let started = Instant::now();
            (signal.wait(Duration::from_secs(30)), started.elapsed())
        })
    };
    thread::sleep(Duration::from_millis(20));
    signal.set();
    let (woken, elapsed) = waiter.join().unwrap();
    assert!(woken);
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
    // a set flag ends a wait at once.
    assert!(signal.wait(Duration::from_secs(30)));
}

#[test]
fn computer_sized_png_roundtrips_through_session_storage() {
    use image::ImageEncoder as _;
    let (width, height) = (2048, 1152);
    let mut seed = 0x9e37_79b9_u32;
    let pixels: Vec<u8> = (0..width * height * 4)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed.to_le_bytes()[0]
        })
        .collect();
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new_with_quality(
        &mut png,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::NoFilter,
    )
    .write_image(&pixels, width, height, image::ExtendedColorType::Rgba8)
    .unwrap();
    assert!(png.len() > 8 << 20);
    assert!(png.len() <= 16 << 20);
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let stored = session.put_blob(&png).unwrap();
    assert_eq!(stored["width"], width);
    assert_eq!(stored["height"], height);
    assert_eq!(session.blob(stored["ref"].as_str().unwrap()).unwrap(), png);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_accessible_save_preserves_symlink_and_invalidates_alias_tools() {
    let _saves = lock(&HUMAN_SAVES);
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    fs::write(root.join("editable"), "before").unwrap();
    std::os::unix::fs::symlink(root.join("editable"), root.join("alias")).unwrap();
    let tools = session.toolset();
    let mut save = read_file(root.to_str().unwrap(), "editable").unwrap();
    let original = save.clone();
    save["path"] = json!(root.join("alias"));
    save["content"] = json!("human");
    let saved = session.save_file("editor", save).unwrap();
    assert_eq!(saved["path"], json!(root.join("alias")));
    assert!(
        fs::symlink_metadata(root.join("alias"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        saved["version"],
        read_file(root.to_str().unwrap(), "editable").unwrap()["version"]
    );
    assert_eq!(
        session.save_file("editor", original).unwrap_err().code,
        ErrorCode::Conflict
    );
    let event = session
        .events()
        .into_iter()
        .find(|e| text(e, "type") == "file.edit")
        .unwrap();
    // the edit names the link's target as the session's cwd spells it.
    assert_eq!(
        event["file_edit"]["edit"]["path"],
        json!(root.join("editable"))
    );
    let result = tools.execute(
        &ToolCall {
            id: "stale".into(),
            name: "write_file".into(),
            arguments: json!({"path":"editable","content":"stale"}),
        },
        &AtomicBool::new(false),
    );
    assert!(result.failed, "{}", result.text);
    assert!(result.text.contains("native human editor"));
    let result = tools.execute(
        &ToolCall {
            id: "stale-alias".into(),
            name: "edit_file".into(),
            arguments: json!({"path":"alias","old_string":"human","new_string":"stale"}),
        },
        &AtomicBool::new(false),
    );
    assert!(result.failed, "{}", result.text);
    assert!(result.text.contains("native human editor"));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn skill_save_stays_catalog_scoped_and_rejects_aliases_and_escapes() {
    let _saves = lock(&HUMAN_SAVES);
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    // discovery lists skills by canonical path, and macOS links the temp dir.
    let root = root.canonicalize().unwrap();
    fs::create_dir(root.join("skill")).unwrap();
    fs::write(root.join("skill/SKILL.md"), "skill").unwrap();
    fs::write(root.join("outside"), "outside").unwrap();
    std::os::unix::fs::symlink(root.join("outside"), root.join("skill/link")).unwrap();
    let location = root.join("skill/SKILL.md").to_string_lossy().into_owned();
    lock(&session.inner).state.session["skills"] = json!([{"path":location}]);
    for path in [
        "../outside".to_owned(),
        "link".into(),
        root.join("outside").to_string_lossy().into_owned(),
    ] {
        assert!(
            session
                .clone()
                .skill_root(&location)
                .unwrap()
                .save_file(
                    "editor",
                    json!({"path":path,"content":"changed","version":"v"})
                )
                .is_err()
        );
    }
    assert!(
        session
            .clone()
            .skill_root("/not-in-catalog/SKILL.md")
            .is_err()
    );
    let skill = session.skill_root(&location).unwrap();
    let mut save = read_file(skill.path(), "SKILL.md").unwrap();
    save["content"] = json!("updated skill");
    assert_eq!(
        skill.save_file("editor", save).unwrap()["content"],
        "updated skill"
    );
    assert_eq!(fs::read_to_string(root.join("outside")).unwrap(), "outside");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

fn goal_call(name: &str, arguments: Value) -> Message {
    Message {
        role: "assistant".into(),
        tool_calls: vec![ToolCall {
            id: new_id(),
            name: name.into(),
            arguments,
        }],
        ..Default::default()
    }
}

#[test]
fn a_milestone_keeps_the_goal_working_without_resetting_usage() {
    let script = Script::new(vec![]);
    let script = Script {
        disable: Some(script.release.clone()),
        ..script
    };
    let (root, manager, session) = fixture(&script);
    let id = new_id();
    let update = |revision: u64, status: &str, reason: &str| {
        goal_call(
            "update_goal",
            json!({"id":id,"revision":revision,"status":status,"reason":reason}),
        )
    };
    session
        .goal(
            "client",
            json!({"id":id,"action":"set","objective":"Triage every batch","token_budget":2000}),
        )
        .unwrap();
    let since = session.info()["goal"]["since"].as_u64().unwrap();
    // the first turn ends without recording a milestone.
    wait(|| script.requests().len() == 2);
    script.reply(goal_call("get_goal", json!({})));
    script.release.store(true, Ordering::Release);
    wait(|| script.requests().len() == 3);
    script.reply(update(since, "milestone", "Triaged the first batch"));
    script.release.store(true, Ordering::Release);
    wait(|| script.requests().len() == 4);
    let goal = session.info()["goal"].clone();
    assert_eq!(goal["status"], "working");
    assert_eq!(goal["milestones"], 1);
    assert_eq!(goal["milestone"], "Triaged the first batch");
    assert_eq!(goal["tokens_used"], 5);
    assert_eq!(goal["token_budget"], 2000);
    let answer = script.requests()[3]
        .messages
        .iter()
        .rev()
        .find(|m| m.role == "tool")
        .map(|m| serde_json::from_str::<Value>(&m.text).unwrap())
        .unwrap();
    assert_eq!(answer["goal"]["milestones"], 1);
    let revision = answer["revision"].as_u64().unwrap();
    assert!(revision > since);
    // the same words again are not another milestone.
    script.reply(update(revision, "milestone", "Triaged the first batch"));
    script.release.store(true, Ordering::Release);
    wait(|| script.requests().len() == 5);
    assert!(
        script.requests()[4]
            .messages
            .iter()
            .any(|m| m.role == "tool" && m.text.contains("already recorded"))
    );
    // the work goes on under the new revision without another get_goal.
    script.reply(update(revision, "complete", "Nothing is left to triage"));
    script.release.store(true, Ordering::Release);
    wait(|| script.requests().len() == 6);
    script.release.store(true, Ordering::Release);
    done(&session);
    wait(|| session.info()["goal"]["status"] == "complete");
    let goal = session.info()["goal"].clone();
    assert_eq!(goal["milestones"], 1);
    let events = session.events();
    assert_eq!(
        events
            .iter()
            .filter(|e| e["goal"]["action"] == "milestone" && e["goal"]["origin"] == "model")
            .count(),
        1
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn working_model_completes_only_the_goal_revision_it_observed() {
    let script = Script::new(vec![]);
    let script = Script {
        disable: Some(script.release.clone()),
        ..script
    };
    let (root, manager, session) = fixture(&script);
    let id = new_id();
    let update = |revision| {
        goal_call(
            "update_goal",
            json!({"id":id,"revision":revision,"status":"complete","reason":"The requested check passed"}),
        )
    };
    session
        .goal(
            "client",
            json!({"id":id,"action":"set","objective":"Original check"}),
        )
        .unwrap();
    let original = session.info()["goal"]["since"].as_u64().unwrap();
    // The default first response stops without updating the goal.
    wait(|| script.requests().len() == 2);
    assert!(
        script.requests()[1]
            .messages
            .iter()
            .any(|m| m.text.contains("Completion audit:"))
    );
    script.reply(goal_call("get_goal", json!({})));
    script.release.store(true, Ordering::Release);
    wait(|| script.requests().len() == 3);
    assert!(
        script.requests()[2]
            .messages
            .iter()
            .any(|m| m.role == "tool" && m.text.contains("Original check"))
    );
    session
        .goal(
            "client",
            json!({"action":"edit","objective":"Revised check"}),
        )
        .unwrap();
    let revised = session.info()["last_seq"].as_u64().unwrap();
    script.reply(update(original));
    script.release.store(true, Ordering::Release);
    wait(|| script.requests().len() == 4);
    assert_eq!(session.info()["goal"]["status"], "working");
    assert!(
        script.requests()[3]
            .messages
            .iter()
            .any(|m| m.role == "tool" && m.text.contains("goal changed"))
    );
    script.reply(goal_call("get_goal", json!({})));
    script.release.store(true, Ordering::Release);
    wait(|| script.requests().len() == 5);
    script.reply(update(revised));
    script.release.store(true, Ordering::Release);
    wait(|| script.requests().len() == 6);
    script.release.store(true, Ordering::Release);
    done(&session);
    let goal = session.info()["goal"].clone();
    assert_eq!(goal["status"], "complete");
    let events = session.events();
    assert_eq!(
        events
            .iter()
            .filter(|e| e["goal"]["action"] == "complete" && e["goal"]["origin"] == "model")
            .count(),
        1
    );
    assert!(!events.iter().any(|e| e["goal"]["action"] == "audit"));
    let mut replay = ev_protocol::State::default();
    for record in events {
        replay
            .apply(&serde_json::from_value(record).unwrap())
            .unwrap();
    }
    assert_eq!(json!(replay.goal), goal);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn goal_blocks_after_three_empty_continuations() {
    let script = Script::new(vec![Message::default(); 4]);
    let (root, manager, session) = fixture(&script);
    // A nonempty first turn starts the continuation loop.
    lock(&script.replies)[0] = Message {
        role: "assistant".into(),
        text: "started".into(),
        ..Default::default()
    };
    session
        .goal(
            "client",
            json!({"id":new_id(),"action":"set","objective":"Finish"}),
        )
        .unwrap();
    wait(|| session.info()["goal"]["status"] == "blocked");
    assert_eq!(session.info()["goal"]["tokens_used"], 20);
    assert_eq!(script.requests().len(), 4);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tool_preambles_require_commentary_support() {
    for commentary_phase in [true, false] {
        let script = Arc::new(Script {
            commentary_phase,
            ..Script::default()
        });
        let (root, manager, session) = fixture(&script);
        session.submit("client", input("Test the prompt.")).unwrap();
        done(&session);
        let requests = script.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0]
                .instructions
                .contains("write a short commentary preamble"),
            commentary_phase
        );
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn goal_token_budget_skips_effects_and_requests_a_wrap_up() {
    let script = Script::new(vec![goal_call(
        "shell",
        json!({"command":"touch over-budget"}),
    )]);
    let script = Script {
        disable: Some(script.release.clone()),
        commentary_phase: true,
        ..script
    };
    let settings = Settings {
        provider: "codex".into(),
        ..settings_for_test()
    };
    let (root, manager, session) = fixture_as(Arc::new(script.clone()), settings);
    let id = new_id();
    session
        .goal(
            "client",
            json!({"id":id,"action":"set","objective":"Finish","token_budget":5}),
        )
        .unwrap();
    wait(|| script.requests().len() == 2);
    assert_eq!(session.info()["goal"]["status"], "budget_limited");
    assert_eq!(session.info()["status"], "running");
    script.release.store(true, Ordering::Release);
    done(&session);
    assert_eq!(session.info()["goal"]["tokens_used"], 10);
    let requests = script.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].tools.len(), 0);
    assert!(
        requests[0]
            .instructions
            .contains("write a short commentary preamble")
    );
    assert!(
        !requests[1]
            .instructions
            .contains("write a short commentary preamble")
    );
    assert!(
        requests[1]
            .instructions
            .contains("goal token budget has been reached")
    );
    assert!(!root.join("over-budget").exists());
    let resume = || session.goal("client", json!({"action":"resume"}));
    let before = session.last_seq();
    assert_eq!(resume().unwrap_err().code, ErrorCode::Conflict);
    assert_eq!(session.last_seq(), before);
    session
        .goal("client", json!({"action":"edit","token_budget":10}))
        .unwrap();
    assert_eq!(resume().unwrap_err().code, ErrorCode::Conflict);
    session
        .goal("client", json!({"action":"edit","token_budget":0}))
        .unwrap();
    let edited = session.info()["goal"].clone();
    assert_eq!(edited["id"], id);
    assert_eq!(edited["status"], "budget_limited");
    assert_eq!(edited["tokens_used"], 10);
    assert!(edited.get("token_budget").is_none());
    assert_eq!(
        lock(&script.requests).len(),
        2,
        "editing does not start work"
    );
    resume().unwrap();
    wait(|| lock(&script.requests).len() == 3);
    assert_eq!(session.info()["goal"]["status"], "working");
    session.goal("client", json!({"action":"pause"})).unwrap();
    script.release.store(true, Ordering::Release);
    done(&session);
    assert_eq!(session.info()["goal"]["tokens_used"], 15);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn stopped_and_failed_goal_turns_pause_even_with_queued_input() {
    for stopped in [false, true] {
        let script = Script::new(vec![]);
        script.release.store(false, Ordering::Release);
        let (root, manager, session) = fixture(&script);
        session
            .goal(
                "client",
                json!({"id":new_id(),"action":"set","objective":"Finish"}),
            )
            .unwrap();
        wait(|| script.requests().len() == 1);
        session.submit("client", input("Other work")).unwrap();
        if stopped {
            session
                .interrupt("client", text(&session.info(), "turn"))
                .unwrap();
        } else {
            *lock(&script.failure) = Some(Error::Protocol("fixture failure".into()));
        }
        script.release.store(true, Ordering::Release);
        wait(|| session.info()["goal"]["status"] == "paused");
        assert!(
            text(&session.info()["goal"], "reason").starts_with(if stopped {
                "The turn was stopped"
            } else {
                "The turn failed:"
            })
        );
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn a_parent_named_through_this_machine_still_binds_its_child() {
    let root = std::env::temp_dir().join(format!("ev-parent-named-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(Script::new(vec![])));
    config.machine = Some(Arc::new(|| "here".into()));
    let manager = Manager::open(config).unwrap();
    let directory = root.to_str().unwrap();
    let parent = manager
        .create(&new_id(), directory, vec![], settings_for_test(), None)
        .unwrap();
    let child = |call: &str, machine: &str, settings: Settings| {
        manager.create(
            &ev_protocol::child_id(&parent.id(), call),
            directory,
            vec![],
            settings,
            Some(Parent {
                session: parent.id(),
                call: call.into(),
                machine: machine.into(),
            }),
        )
    };
    for (call, machine) in [("exact", "here"), ("other-case", "HERE")] {
        let admitted = child(call, machine, settings_for_test()).unwrap();
        assert_eq!(
            admitted.events()[0]["session"]["parent"]["session"],
            parent.id()
        );
    }
    // a parent of another machine with the same name is not here to bind.
    let absent = |machine: &str| {
        let parent = Parent {
            session: new_id(),
            call: "call".into(),
            machine: machine.into(),
        };
        let id = new_id();
        let refused = manager.create(&id, directory, vec![], settings_for_test(), Some(parent));
        assert!(!manager.path(&id).exists());
        refused.err().unwrap()
    };
    let error = absent("Here");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.message.contains("also named \"Here\""));
    assert_eq!(absent("").code, ErrorCode::NotFound);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
