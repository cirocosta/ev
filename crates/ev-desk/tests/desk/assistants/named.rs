//! Named catalog RPCs and chapter placement through the native controls.

use std::sync::{Arc, Mutex};

use ev_client::SessionInfo;
use ev_desk::app::Setup;
use ev_live::{
    AssistantCatalog, AssistantCatalogEntry, BoxFuture, DirectoryUpdate, Firehose, MachineStatus,
    Params, RequestError, SessionKey, Source,
};
use ev_protocol::assistants::{
    AssistantConfig, CreateAssistant, NamedAssistantId, RenameAssistant, SaveAssistantInstructions,
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::common::{self, Rig, calm};

#[derive(Clone, Default)]
struct Named(Arc<Mutex<Server>>);

#[derive(Default)]
struct Server {
    rows: Vec<AssistantCatalogEntry>,
    directory_updates: Arc<Mutex<Vec<DirectoryUpdate>>>,
    creates: Vec<Arc<str>>,
    hold: Option<(NamedAssistantId, oneshot::Receiver<()>)>,
    roll: Option<NamedAssistantId>,
    answered: Option<String>,
    refuse_instructions: bool,
    opens: Vec<NamedAssistantId>,
    next_revision: u64,
}

impl Server {
    fn row(&mut self, id: &NamedAssistantId) -> Result<&mut AssistantCatalogEntry, RequestError> {
        self.rows
            .iter_mut()
            .find(|row| row.config.id == *id)
            .ok_or_else(|| RequestError::new("no such named assistant"))
    }

    fn seed(&mut self, name: &str) -> NamedAssistantId {
        let id = ev_client::new_assistant_id();
        self.rows.push(AssistantCatalogEntry {
            config: AssistantConfig {
                id: id.clone(),
                name: name.to_owned(),
                project: None,
                instructions: String::new(),
                labels: Vec::new(),
                revision: "initial".into(),
            },
            current: None,
        });
        id
    }
}

fn receipt(id: &NamedAssistantId, chapter: u64, previous: Option<&str>) -> SessionInfo {
    let key = format!("{}-{chapter}", id.as_str());
    serde_json::from_value(serde_json::json!({
        "id": key, "incarnation": format!("life-{key}"), "cwd": "/project",
        "status": "idle", "updated": "2026-10-18T12:00:01Z", "title": "Journal title",
        "assistant": { "owner": id, "chapter": chapter, "previous": previous }
    }))
    .expect("named chapter fixture")
}

impl Source for Named {
    fn watch(
        &self,
        cancel: CancellationToken,
        out: tokio::sync::mpsc::Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        common::listed::watch_updates(
            vec![DirectoryUpdate::Listing {
                machine: "alpha".into(),
                sessions: Vec::new(),
            }],
            Arc::clone(&self.0.lock().unwrap().directory_updates),
            cancel,
            out,
        )
    }

    fn follow(
        &self,
        session: SessionKey,
        _after: u64,
        cancel: CancellationToken,
        out: tokio::sync::mpsc::Sender<ev_live::Batch>,
    ) -> BoxFuture<'static, ()> {
        let answered = self.0.lock().unwrap().answered.as_deref() == Some(&*session.id);
        Box::pin(async move {
            let life = format!("life-{}", session.id);
            let _ = out.send(common::started_session(&session.id, &life)).await;
            if answered {
                for line in common::more_turns(0, &[("hello", "the answer")]).lines() {
                    let event = serde_json::from_str(line).unwrap();
                    let _ = out
                        .send(ev_live::Batch::now(vec![ev_live::Signal::Event(Box::new(
                            event,
                        ))]))
                        .await;
                }
            }
            cancel.cancelled().await;
        })
    }

    fn assistant_catalog(
        &self,
        _machine: Arc<str>,
    ) -> BoxFuture<'static, Result<AssistantCatalog, RequestError>> {
        let rows = self.0.lock().unwrap().rows.clone();
        Box::pin(async move { Ok(rows) })
    }

    fn create_assistant(
        &self,
        machine: Arc<str>,
        request: CreateAssistant,
    ) -> BoxFuture<'static, Result<AssistantConfig, RequestError>> {
        let config = AssistantConfig {
            id: request.id,
            name: request.name,
            project: request.project,
            instructions: request.instructions,
            labels: request.labels,
            revision: "created".into(),
        };
        let mut server = self.0.lock().unwrap();
        server.creates.push(machine);
        server.rows.push(AssistantCatalogEntry {
            config: config.clone(),
            current: None,
        });
        Box::pin(async move { Ok(config) })
    }

    fn open_assistant(
        &self,
        _machine: Arc<str>,
        id: NamedAssistantId,
    ) -> BoxFuture<'static, Result<SessionInfo, RequestError>> {
        let mut server = self.0.lock().unwrap();
        server.opens.push(id.clone());
        let hold = server
            .hold
            .take_if(|(owner, _)| *owner == id)
            .map(|(_, reply)| reply);
        let roll = server.roll.take_if(|owner| *owner == id).is_some();
        let result = server.row(&id).map(|row| {
            if roll && let Some(old) = &row.current {
                row.current = Some(receipt(
                    &id,
                    old.assistant.as_ref().unwrap().chapter + 1,
                    Some(&old.id),
                ));
            }
            row.current
                .get_or_insert_with(|| receipt(&id, 1, None))
                .clone()
        });
        Box::pin(async move {
            if let Some(hold) = hold {
                let _ = hold.await;
            }
            result
        })
    }

    fn rename_assistant(
        &self,
        _machine: Arc<str>,
        id: NamedAssistantId,
        request: RenameAssistant,
    ) -> BoxFuture<'static, Result<AssistantConfig, RequestError>> {
        let mut server = self.0.lock().unwrap();
        server.next_revision += 1;
        let revision = server.next_revision.to_string();
        let result = server.row(&id).and_then(|row| {
            if row.config.revision != request.revision {
                return Err(RequestError::new("wrong revision for rename"));
            }
            row.config.name = request.name;
            row.config.revision = revision;
            Ok(row.config.clone())
        });
        Box::pin(async move { result })
    }

    fn save_assistant_instructions(
        &self,
        _machine: Arc<str>,
        id: NamedAssistantId,
        request: SaveAssistantInstructions,
    ) -> BoxFuture<'static, Result<AssistantConfig, RequestError>> {
        let mut server = self.0.lock().unwrap();
        let refuse = std::mem::take(&mut server.refuse_instructions);
        server.next_revision += 1;
        let revision = server.next_revision.to_string();
        let result = server.row(&id).and_then(|row| {
            if row.config.revision != request.revision {
                return Err(RequestError::new("wrong revision for save"));
            }
            if refuse {
                return Err(RequestError::new("Instructions were rejected"));
            }
            row.config.instructions = request.instructions;
            row.config.revision = revision;
            Ok(row.config.clone())
        });
        Box::pin(async move { result })
    }
}

fn rig(server: &Named) -> Rig {
    let mut setup = Setup::new(Arc::new(server.clone()));
    setup.restored.sidebar_open = true;
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle_frame("named creation is available", |rig| {
        rig.rect_of("New assistant").is_some()
    });
    rig
}

fn replace_field(rig: &mut Rig, label: &str, text: &str) {
    let rect = rig
        .script
        .handler()
        .geometry()
        .iter()
        .find(|node| node.role() == ev_ui::Role::TextField && node.label() == label)
        .expect("assistant field")
        .rect();
    rig.click(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
    rig.cmd('a', ev_host::code::A);
    rig.type_text(text);
}

fn live(rig: &mut Rig, id: &NamedAssistantId, chapter: u64) {
    let key = SessionKey::new("alpha", &receipt(id, chapter, None).id);
    rig.settle("the named chapter is on screen and live", |desk| {
        desk.active_key() == Some(&key)
            && desk
                .feed()
                .is_some_and(|tab| tab.snapshot().status == ev_live::Status::Live)
    });
    rig.nudge();
}

fn open_details(rig: &mut Rig, label: &str) {
    assert!(rig.rect_of("Assistant details").is_none());
    let tab = rig
        .script
        .handler()
        .geometry()
        .iter()
        .find(|node| node.role() == ev_ui::Role::Tab && node.label() == label)
        .expect("assistant tab")
        .rect();
    rig.right_click(tab.x + tab.w / 2.0, tab.y + tab.h / 2.0);
    rig.click_label("Assistant details");
}

#[test]
#[cfg(target_os = "macos")]
fn the_named_assistant_has_the_same_inline_voice_controls() {
    use ev_desk::{VoicePhase, VoiceState};
    let server = Named::default();
    let id = server.0.lock().unwrap().seed("Scout");
    let mut rig = rig(&server);
    rig.until_shown("Scout, alpha");
    rig.click_label("Scout, alpha");
    live(&mut rig, &id, 1);
    assert!(rig.rect_of("Assistant details").is_none());
    assert!(rig.rect_of("Start Live Voice").is_none());
    let field = rig.composer_rect();
    let key = rig.desk().active_key().unwrap().clone();
    rig.desk().stage_voice(VoiceState {
        key: Some(key),
        attempt: 1,
        phase: VoicePhase::Listening,
        ..VoiceState::default()
    });
    rig.until_shown("End Live Voice");
    let (x, y, w, h) = rig.rect_of("End Live Voice").unwrap();
    assert!(x >= field.x && x + w <= field.x + field.w);
    assert!(y >= field.y && y + h <= field.y + field.h);
    assert_eq!(rig.composer_rect(), field);
}

#[test]
fn supported_empty_create_rename_and_retry_rejected_instructions() {
    let server = Named::default();
    let mut rig = rig(&server);
    assert!(rig.rect_of("Assistants").is_some());
    assert!(
        server.0.lock().unwrap().opens.is_empty(),
        "catalog is passive"
    );
    rig.click_label("New assistant");
    rig.nudge();
    rig.type_text("Scout");
    replace_field(&mut rig, "Project folder (optional)", "/project");
    replace_field(&mut rig, "Instructions", "Initial instructions");
    rig.click_label("Create assistant");
    rig.settle_frame("Scout is named in the sidebar", |rig| {
        rig.rect_of("Scout, alpha").is_some()
    });
    let id = server.0.lock().unwrap().rows[0].config.id.clone();
    live(&mut rig, &id, 1);
    open_details(&mut rig, "Scout");
    assert!(rig.rect_of("/project").is_some());
    replace_field(&mut rig, "Name", "Bug Scout");
    replace_field(&mut rig, "Instructions", "Draft across rename and failure");
    rig.click_label("Rename");
    rig.settle_frame("rename receipt is reflected on the row", |rig| {
        rig.rect_of("Bug Scout, alpha").is_some()
    });
    server.0.lock().unwrap().refuse_instructions = true;
    rig.click_label("Save instructions");
    rig.settle_frame("the rejection is inline", |rig| {
        rig.rect_of("Instructions were rejected").is_some()
    });
    assert_eq!(
        server.0.lock().unwrap().rows[0].config.instructions,
        "Initial instructions"
    );
    rig.click_label("Save instructions");
    rig.settle(
        "retry sends the retained draft with the rename receipt's revision",
        |_| {
            server.0.lock().unwrap().rows[0].config.instructions
                == "Draft across rename and failure"
        },
    );
    live(&mut rig, &id, 1);
}

fn press(rig: &mut Rig, key: ev_host::Key) {
    rig.key(key, ev_host::Modifiers::NONE, 0);
}

// the details sheet has no pointer-only entry: the palette opens it and
// the keyboard edits and saves
#[test]
fn assistant_details_can_be_opened_and_edited_without_the_mouse() {
    use ev_desk::palette::{Scope, Target};
    use ev_host::Key;
    let server = Named::default();
    let id = server.0.lock().unwrap().seed("Scout");
    let mut rig = rig(&server);
    rig.settle_frame("Scout is in the sidebar", |rig| {
        rig.rect_of("Scout, alpha").is_some()
    });
    // the pointer only selects the conversation; everything after is keys
    rig.click_label("Scout, alpha");
    live(&mut rig, &id, 1);
    rig.cmd('k', ev_host::code::K);
    rig.type_text("assistant details");
    rig.settle_step("the palette lists the action", |rig| {
        rig.pump();
        rig.desk().palette().is_some_and(|p| {
            p.scope() == Scope::All
                && (0..p.len()).any(|at| {
                    p.row(at)
                        .is_some_and(|item| item.label == "Assistant details")
                })
        })
    });
    let palette = rig.desk().palette().unwrap();
    let rows = (0..palette.len())
        .filter_map(|at| palette.row(at))
        .filter(|item| item.label == "Assistant details")
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 1);
    assert!(matches!(rows[0].target, Target::Action(_)));
    press(&mut rig, Key::Enter);
    rig.settle_step("the details sheet opened", |rig| {
        rig.pump();
        rig.desk().palette().is_none() && rig.rect_of("Save instructions").is_some()
    });
    // the name field has the keyboard
    rig.cmd('a', ev_host::code::A);
    rig.type_text("Bug Scout");
    let reach = |rig: &mut Rig, label: &str| {
        for _ in 0..8 {
            let handler = rig.script.handler();
            let focused = handler.focused_node_id().and_then(|id| {
                handler
                    .geometry()
                    .get(id)
                    .map(|node| node.label().to_owned())
            });
            if focused.as_deref() == Some(label) {
                return;
            }
            press(rig, Key::Tab);
        }
        panic!("Tab never reached {label:?}");
    };
    reach(&mut rig, "Rename");
    press(&mut rig, Key::Enter);
    rig.settle("the rename was sent", |_| {
        server.0.lock().unwrap().rows[0].config.name == "Bug Scout"
    });
    reach(&mut rig, "Instructions");
    rig.cmd('a', ev_host::code::A);
    rig.type_text("From the keyboard");
    reach(&mut rig, "Save instructions");
    press(&mut rig, Key::Enter);
    rig.settle("the instructions were saved", |_| {
        server.0.lock().unwrap().rows[0].config.instructions == "From the keyboard"
    });
    // Escape closes the sheet and the keyboard goes back to the box
    press(&mut rig, Key::Escape);
    rig.until_gone("Save instructions");
    rig.type_text("hello");
    assert_eq!(rig.composer_text(), "hello");
    rig.settle_frame("the new name is shown", |rig| {
        rig.rect_of("Bug Scout, alpha").is_some()
    });
}

#[test]
fn using_the_latest_revision_keeps_edited_instructions() {
    let server = Named::default();
    let id = server.0.lock().unwrap().seed("Scout");
    let mut rig = rig(&server);
    rig.settle_frame("Scout is in the sidebar", |rig| {
        rig.rect_of("Scout, alpha").is_some()
    });
    rig.click_label("Scout, alpha");
    live(&mut rig, &id, 1);
    open_details(&mut rig, "Scout");
    replace_field(&mut rig, "Instructions", "My unsaved instructions");
    {
        let mut server = server.0.lock().unwrap();
        let row = server.row(&id).unwrap();
        row.config.name = "Updated Scout".into();
        row.config.instructions = "Other instructions".into();
        row.config.revision = "another revision".into();
    }
    rig.click_label("Save instructions");
    rig.settle_frame("the conflict offers the newer baseline", |rig| {
        rig.rect_of("wrong revision for save").is_some()
            && rig.rect_of("Use latest revision").is_some()
    });
    rig.click_label("Use latest revision");
    assert!(rig.rect_of("Use latest revision").is_none());
    assert!(rig.rect_of("wrong revision for save").is_none());
    rig.click_label("Save instructions");
    rig.settle("the next save keeps my instructions", |_| {
        server.0.lock().unwrap().rows[0].config.instructions == "My unsaved instructions"
    });
    assert_eq!(
        server.0.lock().unwrap().rows[0].config.name,
        "Updated Scout"
    );
}

#[test]
fn an_offline_machine_can_be_changed_without_retyping_the_draft() {
    let server = Named::default();
    let mut rig = rig(&server);
    let updates = Arc::clone(&server.0.lock().unwrap().directory_updates);
    updates.lock().unwrap().push(DirectoryUpdate::Listing {
        machine: "beta".into(),
        sessions: Vec::new(),
    });
    rig.click_label("New assistant");
    rig.settle_frame("both machines can be picked", |rig| {
        rig.rect_of("Machine: alpha").is_some()
    });
    replace_field(&mut rig, "Name", "Scout");
    replace_field(&mut rig, "Project folder (optional)", "/project");
    replace_field(&mut rig, "Instructions", "Find regressions");

    updates.lock().unwrap().push(DirectoryUpdate::Machine {
        machine: "alpha".into(),
        status: MachineStatus::Lost("unreachable".into()),
    });
    rig.settle_frame("the selected machine is offline", |rig| {
        rig.rect_of("This assistant’s machine is offline.")
            .is_some()
    });
    assert!(
        rig.rect_of("Machine: alpha").is_some(),
        "beta is still available"
    );
    rig.click_label("Machine: alpha");
    rig.click_control("beta");
    rig.click_label("Create assistant");
    rig.settle("the new machine receives the draft", |_| {
        !server.0.lock().unwrap().rows.is_empty()
    });
    let submitted = server.0.lock().unwrap();
    assert_eq!(submitted.creates.as_slice(), [Arc::<str>::from("beta")]);
    let config = &submitted.rows[0].config;
    assert_eq!(config.name, "Scout");
    assert_eq!(config.project.as_deref(), Some("/project"));
    assert_eq!(config.instructions, "Find regressions");
}

#[test]
fn a_visible_named_chapter_checks_once_after_replay() {
    let server = Named::default();
    let id = {
        let mut state = server.0.lock().unwrap();
        let id = state.seed("Scout");
        let first = receipt(&id, 1, None);
        state.answered = Some(first.id.clone());
        state.row(&id).unwrap().current = Some(first);
        id
    };
    let mut rig = rig(&server);
    rig.click_label("Scout, alpha");
    live(&mut rig, &id, 1);
    rig.settle("the window checked the visible chapter", |_| {
        !server.0.lock().unwrap().opens.is_empty()
    });
    super::rest(&mut rig);
    assert_eq!(server.0.lock().unwrap().opens, [id]);
}

#[test]
fn late_open_and_rollover_do_not_steal_the_other_assistants_draft() {
    let server = Named::default();
    let (a, b, release) = {
        let mut state = server.0.lock().unwrap();
        let a = state.seed("Scout");
        let b = state.seed("Reviewer");
        let (release, held) = oneshot::channel();
        state.hold = Some((a.clone(), held));
        (a, b, release)
    };
    let mut rig = rig(&server);
    rig.click_label("Scout, alpha");
    rig.settle_frame("Scout's open is pending", |rig| {
        rig.rect_of("Scout, alpha, Opening").is_some()
    });
    rig.click_label("Reviewer, alpha");
    live(&mut rig, &b, 1);
    rig.type_text("Reviewer's draft");
    release.send(()).unwrap();
    rig.settle_frame("the late open settled", |rig| {
        rig.rect_of("Scout, alpha").is_some()
    });
    assert_eq!(
        rig.desk().active_key().unwrap().id.as_ref(),
        receipt(&b, 1, None).id
    );
    assert_eq!(rig.composer_text(), "Reviewer's draft");
    assert!(
        rig.desk()
            .tabs()
            .find(&SessionKey::new("alpha", &receipt(&a, 1, None).id))
            .is_none()
    );

    rig.click_label("Scout, alpha");
    live(&mut rig, &a, 1);
    rig.type_text("Scout's draft");
    let (release, held) = oneshot::channel();
    {
        let mut state = server.0.lock().unwrap();
        state.hold = Some((a.clone(), held));
        state.roll = Some(a.clone());
    }
    // Leaving Scout after reading initiates the rollover, on Scout's identity.
    rig.click_label("Reviewer, alpha");
    live(&mut rig, &b, 1);
    rig.settle("Scout's rollover has been requested", |_| {
        server.0.lock().unwrap().roll.is_none()
    });
    release.send(()).unwrap();
    let next = SessionKey::new("alpha", &receipt(&a, 2, None).id);
    rig.settle("Scout's tab advanced in the background", |desk| {
        desk.tabs().find(&next).is_some()
    });
    assert_eq!(
        rig.desk().active_key().unwrap().id.as_ref(),
        receipt(&b, 1, None).id
    );
    assert_eq!(rig.composer_text(), "Reviewer's draft");
    rig.click_label("Scout, alpha");
    live(&mut rig, &a, 2);
    assert_eq!(rig.composer_text(), "Scout's draft");
}

/// A window over the records of `dir`, `ahead` minutes from now.
fn relaunched(server: &Named, dir: &std::path::Path, ahead: i64) -> Rig {
    let mut setup = Setup::new(Arc::new(server.clone()));
    let (persist, restored) =
        ev_desk::persist::Persist::open(ev_desk::record::Records::new(dir)).expect("open");
    setup.persist = Some(persist);
    setup.restored = restored;
    setup.restored.sidebar_open = true;
    let now = (chrono::Utc::now() + chrono::Duration::minutes(ahead)).timestamp_millis();
    setup.clock = Arc::new(move || now);
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle_frame("the assistants are listed", |rig| {
        rig.rect_of("Reviewer, alpha").is_some()
    });
    rig
}

fn ended(server: &Named, id: &NamedAssistantId, ahead: i64) {
    let time = (chrono::Utc::now() + chrono::Duration::minutes(ahead)).to_rfc3339();
    let mut state = server.0.lock().unwrap();
    let current = &mut state.row(id).unwrap().current;
    current.get_or_insert_with(|| receipt(id, 1, None)).ended = Some(
        serde_json::from_value(serde_json::json!({
            "turn": "t1", "time": time, "status": "done"
        }))
        .expect("an ended turn"),
    );
}

#[test]
fn a_relaunch_keeps_what_was_read_of_a_named_assistant() {
    let server = Named::default();
    let (a, b) = {
        let mut state = server.0.lock().unwrap();
        (state.seed("Scout"), state.seed("Reviewer"))
    };
    let dir = tempfile::tempdir().expect("dir");
    {
        let mut rig = relaunched(&server, dir.path(), 0);
        rig.desk().shutdown();
    }
    // a result that came while no window was open
    ended(&server, &a, 10);
    {
        let mut rig = relaunched(&server, dir.path(), 20);
        assert!(rig.rect_of("Scout, alpha, New result").is_some());
        rig.click_label("Scout, alpha, New result");
        live(&mut rig, &a, 1);
        rig.click_label("Reviewer, alpha");
        live(&mut rig, &b, 1);
        rig.desk().shutdown();
    }
    {
        let mut rig = relaunched(&server, dir.path(), 30);
        assert!(
            rig.rect_of("Scout, alpha").is_some(),
            "the result was read before the relaunch"
        );
        rig.desk().shutdown();
    }
    ended(&server, &a, 40);
    let rig = relaunched(&server, dir.path(), 50);
    assert!(rig.rect_of("Scout, alpha, New result").is_some());
}

#[test]
fn a_visible_named_assistant_follows_the_same_owner_without_a_click() {
    let server = Named::default();
    let id = {
        let mut state = server.0.lock().unwrap();
        let id = state.seed("Scout");
        let first = receipt(&id, 1, None);
        state.answered = Some(first.id.clone());
        state.row(&id).unwrap().current = Some(first);
        state.roll = Some(id.clone());
        id
    };
    let mut rig = rig(&server);
    rig.click_label("Scout, alpha");
    live(&mut rig, &id, 2);
    assert_eq!(rig.desk().panes().panes()[0].tabs().len(), 1);
    rig.type_text("keep going");
    assert_eq!(rig.composer_text(), "keep going");
}
