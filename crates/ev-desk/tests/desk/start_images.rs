//! Home images stay local until creation, then use composer acceptance.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::common::{self, Rig, calm, png};
use ev_desk::app::Setup;
use ev_desk::chrome::attach::State;
use ev_desk::wiring::{Asked, Mail};
use ev_host::{
    Button, Event, Host, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, code,
};
use ev_live::{
    Command, Create, DirectoryUpdate, Firehose, Image, Params, RequestError, SessionKey, Source,
    UploadError,
};

#[derive(Default)]
struct Ledger {
    creates: Mutex<Vec<Create>>,
    uploads: Mutex<Vec<(SessionKey, Image)>>,
    sent: Mutex<Vec<(SessionKey, Command)>>,
    create_hold: AtomicBool,
    follow_hold: AtomicBool,
    upload_hold: AtomicBool,
    send_hold: AtomicBool,
    refuse: AtomicBool,
    unknown: AtomicBool,
    reply_without_incarnation: AtomicBool,
    lose_create_reply: AtomicBool,
    follow_replacement: AtomicBool,
    reply_from_replacement: AtomicBool,
}
impl Ledger {
    fn created_session(&self, key: SessionKey) -> ev_live::CreatedSession {
        let incarnation = (!self.reply_without_incarnation.load(Ordering::SeqCst)).then(|| {
            if self.reply_from_replacement.load(Ordering::SeqCst) {
                "replacement"
            } else {
                "fixture-incarnation"
            }
            .into()
        });
        ev_live::CreatedSession { key, incarnation }
    }
}

struct Starter(Arc<Ledger>);
async fn wait(flag: &AtomicBool) {
    while flag.load(Ordering::SeqCst) {
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
}
impl Source for Starter {
    fn follow(
        &self,
        session: SessionKey,
        _: u64,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<ev_live::Batch>,
    ) -> ev_live::BoxFuture<'static, ()> {
        let ledger = Arc::clone(&self.0);
        Box::pin(async move {
            wait(&ledger.follow_hold).await;
            let replacement = ledger.follow_replacement.load(Ordering::SeqCst);
            let incarnation = if replacement {
                "replacement"
            } else {
                "fixture-incarnation"
            };
            let _ = out
                .send(common::started_session(&session.id, incarnation))
                .await;
            cancel.cancelled().await;
        })
    }
    fn watch(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<DirectoryUpdate>,
    ) -> ev_live::BoxFuture<'static, ()> {
        Box::pin(async move {
            let _ = out
                .send(DirectoryUpdate::Listing {
                    machine: "alpha".into(),
                    sessions: Vec::new(),
                })
                .await;
            cancel.cancelled().await;
        })
    }
    fn create_session(
        &self,
        machine: Arc<str>,
        create: Create,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::CreatedSession, RequestError>> {
        self.0.creates.lock().unwrap().push(create);
        let ledger = Arc::clone(&self.0);
        Box::pin(async move {
            wait(&ledger.create_hold).await;
            if ledger.lose_create_reply.swap(false, Ordering::SeqCst) {
                return Err(RequestError::Uncertain("lost create reply".into()));
            }
            Ok(ledger.created_session(SessionKey {
                machine,
                id: "created".into(),
            }))
        })
    }
    fn create_volume_session(
        &self,
        machine: Arc<str>,
        create: ev_client::VolumeSessionCreate,
        progress: Box<dyn Fn(&str) + Send>,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::CreatedSession, RequestError>> {
        let ledger = Arc::clone(&self.0);
        Box::pin(async move {
            // Older servers send only this generic progress frame.
            progress("Pulling inputs and composing the session volume");
            wait(&ledger.create_hold).await;
            if ledger.lose_create_reply.swap(false, Ordering::SeqCst) {
                return Err(RequestError::Uncertain("lost create reply".into()));
            }
            Ok(ledger.created_session(SessionKey {
                machine,
                id: create.id.into(),
            }))
        })
    }
    fn upload(
        &self,
        key: SessionKey,
        image: Image,
        _: Arc<dyn Fn(usize) + Send + Sync>,
        _: ev_live::SubmitBinding,
    ) -> ev_live::BoxFuture<'static, Result<ev_protocol::Attachment, UploadError>> {
        self.0.uploads.lock().unwrap().push((key, image.clone()));
        let ledger = Arc::clone(&self.0);
        Box::pin(async move {
            wait(&ledger.upload_hold).await;
            Ok(ev_protocol::Attachment {
                reference: "owned-reference".into(),
                name: image.name,
                mime: image.mime,
                size: image.bytes.len() as u64,
                width: 320,
                height: 160,
            })
        })
    }
    common::record_bound_commands!();

    fn request(
        &self,
        key: SessionKey,
        command: Command,
    ) -> ev_live::BoxFuture<'static, Result<(), RequestError>> {
        self.0.sent.lock().unwrap().push((key, command));
        let ledger = Arc::clone(&self.0);
        Box::pin(async move {
            wait(&ledger.send_hold).await;
            if ledger.unknown.swap(false, Ordering::SeqCst) {
                Err(RequestError::Uncertain("lost".into()))
            } else if ledger.refuse.swap(false, Ordering::SeqCst) {
                Err(RequestError::new("try again"))
            } else {
                Ok(())
            }
        })
    }
}
fn rig() -> (Rig, Arc<Ledger>) {
    let ledger = Arc::new(Ledger::default());
    let setup = Setup::new(Arc::new(Starter(Arc::clone(&ledger))));
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("machine known", |d| {
        !d.sidebar().snapshot().machines.is_empty()
    });
    (rig, ledger)
}
fn paste(rig: &mut Rig) {
    rig.script.host_mut().clipboard_image = Some(png(320, 160));
    rig.cmd('v', code::V);
    rig.settle("prepared local image", |d| {
        d.home_chips()
            .first()
            .is_some_and(|c| c.state == State::Local)
    });
}
fn local_only(ledger: &Ledger) {
    assert_eq!(ledger.creates.lock().unwrap().as_slice(), []);
    assert_eq!(ledger.uploads.lock().unwrap().as_slice(), []);
    assert_eq!(ledger.sent.lock().unwrap().as_slice(), []);
}
type Submission = (SessionKey, String, String, Vec<ev_protocol::Attachment>);

fn submissions(ledger: &Ledger) -> Vec<Submission> {
    ledger
        .sent
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(key, command)| match command {
            Command::PlanQueue {
                text,
                id,
                attachments,
                expected_planning: false,
                ..
            } => Some((key.clone(), text.clone(), id.clone(), attachments.clone())),
            _ => None,
        })
        .collect()
}

fn take_answer(rig: &mut Rig, wanted: impl Fn(&Mail) -> bool) -> Mail {
    let waker = rig.script.host().waker();
    let inbox = rig.desk().inbox().clone();
    let mut rest = Vec::new();
    let started = Instant::now();
    loop {
        match inbox.pop() {
            Some(answer) if wanted(&answer) => {
                for other in rest {
                    inbox.push(other, &waker);
                }
                return answer;
            }
            Some(other) => rest.push(other),
            None => {
                assert!(started.elapsed() < Duration::from_secs(20), "worker answer");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

fn draw_on_home_image(rig: &mut Rig) {
    let name = rig.desk().home_chips()[0].name.clone();
    rig.click_label(&format!("Edit image {name}"));
    let started = Instant::now();
    while rig.center_of("Loading image…").is_some() {
        assert!(started.elapsed() < Duration::from_secs(20), "image loaded");
        rig.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
    super::canvas::draw_arrow(rig);
}

fn assert_review_draft(rig: &mut Rig, ledger: &Ledger, text: &str) {
    rig.settle("the session needs review", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.composer
                .notice()
                .is_some_and(|notice| notice.contains("Review the draft"))
        })
    });
    let feed = rig.desk().feed().unwrap();
    assert_eq!(feed.composer.field.text(), text);
    assert_eq!(feed.composer.attach.chips().len(), 1);
    assert_eq!(feed.composer.attach.chips()[0].state, State::Local);
    assert_eq!(ledger.uploads.lock().unwrap().as_slice(), []);
    assert_eq!(ledger.sent.lock().unwrap().as_slice(), []);
}

#[test]
fn unproven_or_replaced_start_keeps_plan_draft_and_photo_local() {
    for replacement in [false, true] {
        let (mut rig, ledger) = rig();
        ledger
            .reply_without_incarnation
            .store(!replacement, Ordering::SeqCst);
        ledger
            .lose_create_reply
            .store(!replacement, Ordering::SeqCst);
        ledger
            .follow_replacement
            .store(replacement, Ordering::SeqCst);
        paste(&mut rig);
        rig.type_text("/plan review this");
        rig.enter(false);
        if !replacement {
            rig.settle("the create reply was lost", |desk| {
                desk.start_failure().is_some()
            });
            rig.enter(false);
        }
        assert_review_draft(&mut rig, &ledger, "review this");
    }
}

#[test]
fn retry_after_unknown_create_does_not_trust_a_matching_replacement() {
    let (mut rig, ledger) = rig();
    ledger.lose_create_reply.store(true, Ordering::SeqCst);
    ledger.follow_replacement.store(true, Ordering::SeqCst);
    ledger.reply_from_replacement.store(true, Ordering::SeqCst);
    paste(&mut rig);
    rig.type_text("/plan review this");
    rig.enter(false);
    rig.settle("the create reply was lost", |desk| {
        desk.start_failure().is_some()
    });
    rig.enter(false);
    assert_review_draft(&mut rig, &ledger, "review this");
}

#[test]
fn retry_after_unknown_volume_does_not_trust_a_matching_replacement() {
    let (mut rig, ledger) = rig();
    ledger.lose_create_reply.store(true, Ordering::SeqCst);
    ledger.follow_replacement.store(true, Ordering::SeqCst);
    ledger.reply_from_replacement.store(true, Ordering::SeqCst);
    ledger.create_hold.store(true, Ordering::SeqCst);
    paste(&mut rig);
    rig.type_text("@code=git:https://github.com/acme/app.git#main ");
    rig.click_label("Start");
    rig.settle("workspace in progress", |desk| {
        desk.pending_setup_shown("Preparing workspace")
    });
    rig.click_label("First message");
    rig.type_text("review volume");
    ledger.create_hold.store(false, Ordering::SeqCst);
    rig.settle("the create reply was lost", |desk| {
        desk.start_failure().is_some()
    });
    rig.click_label("Retry");
    assert_review_draft(&mut rig, &ledger, "app review volume");
}

#[test]
fn replaced_volume_start_keeps_draft_and_photo_local() {
    let (mut rig, ledger) = rig();
    ledger.follow_replacement.store(true, Ordering::SeqCst);
    ledger.create_hold.store(true, Ordering::SeqCst);
    paste(&mut rig);
    rig.type_text("@code=git:https://github.com/acme/app.git#main ");
    rig.click_label("Start");
    rig.settle("workspace in progress", |desk| {
        desk.pending_setup_shown("Preparing workspace")
    });
    rig.click_label("First message");
    rig.type_text("review volume");
    ledger.create_hold.store(false, Ordering::SeqCst);
    assert_review_draft(&mut rig, &ledger, "app review volume");
}

#[test]
fn removing_a_photo_in_the_first_live_frame_does_not_upload_it() {
    for remove in [false, true] {
        let (mut rig, ledger) = rig();
        ledger.follow_hold.store(true, Ordering::SeqCst);
        ledger.upload_hold.store(true, Ordering::SeqCst);
        paste(&mut rig);
        rig.queue_paste(None, Some(png(160, 80)));
        rig.pump();
        rig.settle("both photos are local", |desk| {
            let chips = desk.home_chips();
            chips.len() == 2 && chips.iter().all(|chip| chip.state == State::Local)
        });
        rig.type_text("look here");
        rig.enter(false);
        rig.settle("the new session and photo are shown", |desk| {
            desk.feed()
                .is_some_and(|feed| feed.composer.attach.chips().len() == 2)
        });
        let slot = rig.desk().feed().unwrap().slot().clone();
        let before = slot.generation();
        if remove {
            let at = rig.center_of("Remove").expect("remove photo");
            rig.send(Event::Pointer(Pointer::new(
                PointerKind::Moved,
                (at.x, at.y),
            )));
            rig.pump();
            rig.send(Event::Pointer(
                Pointer::new(PointerKind::Down, (at.x, at.y)).with_button(Button::Left),
            ));
            rig.pump();
            rig.send(Event::Pointer(
                Pointer::new(PointerKind::Up, (at.x, at.y)).with_button(Button::Left),
            ));
        }
        ledger.follow_hold.store(false, Ordering::SeqCst);
        common::connection_display::Harness::published(&slot, before, |snap| {
            snap.status == ev_live::Status::Live
        });
        rig.pump();
        if remove {
            // Uploads run outside the command queue. The second chip records
            // admission synchronously, even before the upload task can run.
            let chips = rig.desk().feed().unwrap().composer.attach.chips();
            assert_eq!(chips.len(), 1);
            assert_eq!(chips[0].state, State::Local);
            assert_eq!(
                rig.desk().feed().unwrap().composer.field.text(),
                "look here"
            );
            assert!(ledger.uploads.lock().unwrap().is_empty());
            assert!(ledger.sent.lock().unwrap().is_empty());
        } else {
            rig.settle("the unchanged photo starts uploading", |_| {
                ledger.uploads.lock().unwrap().len() == 2
            });
        }
        ledger.upload_hold.store(false, Ordering::SeqCst);
    }
}

#[test]
fn home_goal_with_a_photo_refuses_creation_until_the_photo_is_removed() {
    let (mut rig, ledger) = rig();
    rig.type_text("/goal review this");
    // Paste and Enter together, so validation sees the new chip in this frame.
    rig.queue_paste(None, Some(png(32, 32)));
    rig.enter(false);
    assert_eq!(rig.desk().start_message(), Some("review this"));
    assert_eq!(
        rig.desk().start_aim(),
        Some(ev_desk::chrome::composer::Aim::Goal)
    );
    assert_eq!(rig.desk().home_chips().len(), 1);
    assert!(rig.center_of("Goals cannot include photos. Remove the photos to set a goal, or send them in a message.").is_some());
    local_only(&ledger);
    rig.click_label("Remove");
    rig.click_label("New session message");
    rig.enter(false);
    rig.settle("the goal is set after removing the photo", |_| {
        ledger
            .sent
            .lock()
            .unwrap()
            .iter()
            .any(|(_, command)| matches!(command, Command::Goal(_)))
    });
    assert_eq!(ledger.creates.lock().unwrap().len(), 1);
    assert!(ledger.uploads.lock().unwrap().is_empty());
}

#[test]
fn photo_added_during_goal_workspace_preparation_stays_local() {
    let (mut rig, ledger) = rig();
    ledger.create_hold.store(true, Ordering::SeqCst);
    rig.desk().stage_home(
        &[],
        vec![ev_desk::mention::Mention::Repository("acme/app".into())],
        "",
    );
    rig.nudge();
    rig.type_text("/goal review this");
    rig.enter(false);
    rig.settle("workspace is preparing", |desk| {
        desk.pending_setup_shown("Preparing workspace")
    });
    rig.click_label("First message");
    let before = rig.desk().attachments_consumed();
    rig.queue_paste(None, Some(png(32, 32)));
    rig.pump();
    rig.settle("the pending photo is prepared", |desk| {
        desk.attachments_consumed() > before
    });
    ledger.create_hold.store(false, Ordering::SeqCst);
    rig.settle("the goal and photo need review", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.composer
                .notice()
                .is_some_and(|why| why.contains("Goals cannot include photos"))
        })
    });
    let feed = rig.desk().feed().unwrap();
    assert_eq!(feed.composer.field.text(), "review this");
    assert_eq!(
        feed.composer.aim(),
        Some(ev_desk::chrome::composer::Aim::Goal)
    );
    assert_eq!(feed.composer.attach.chips().len(), 1);
    assert_eq!(feed.composer.attach.chips()[0].state, State::Local);
    let key = rig.desk().active_key().unwrap().clone();
    rig.desk().hub().request(
        &key,
        Command::Submit {
            text: "marker".into(),
            id: "goal-photo-barrier".into(),
            mode: ev_live::SubmitMode::Queue,
            attachments: Vec::new(),
            take_control: false,
        },
    );
    rig.settle("the command barrier arrives", |_| {
        ledger.sent.lock().unwrap().iter().any(|(_, command)| {
            matches!(command, Command::Submit { id, .. } if id == "goal-photo-barrier")
        })
    });
    assert!(ledger.uploads.lock().unwrap().is_empty());
    assert!(
        matches!(ledger.sent.lock().unwrap().as_slice(), [(_, Command::Submit { id, .. })] if id == "goal-photo-barrier")
    );
}

#[test]
fn paste_and_annotation_stay_local_and_cancel_preserves_the_original() {
    let (mut rig, ledger) = rig();
    paste(&mut rig);
    local_only(&ledger);
    let id = rig.desk().home_chips()[0].id;
    let ticket = rig.desk().home_chips()[0].ticket();
    rig.click_label("Screenshot 1");
    assert!(rig.center_of("Drawing surface").is_some());
    rig.click_label("Cancel");
    assert_eq!(rig.desk().home_chips()[0].ticket(), ticket);
    draw_on_home_image(&mut rig);
    rig.click_label("Apply");
    rig.settle("annotation replaced locally", |d| {
        d.home_chips()[0].ticket() != ticket
    });
    assert_eq!(rig.desk().home_chips()[0].id, id);
    assert_eq!(rig.desk().home_chips()[0].state, State::Local);
    assert!(rig.desk().home_chips()[0].icon);
    local_only(&ledger);
    rig.enter(false);
    rig.settle("annotated image uploaded", |_| {
        ledger.uploads.lock().unwrap().len() == 1
    });
    let uploads = ledger.uploads.lock().unwrap();
    assert_eq!(uploads[0].1.name, "Screenshot 1.png");
    let pixels = |bytes: &[u8]| {
        ev_raster::decode::decode_still(
            bytes,
            &ev_raster::decode::Limits::default(),
            ev_raster::decode::Target::default(),
            |_, _| {},
        )
        .unwrap()
    };
    let original = pixels(&png(320, 160));
    let annotated = pixels(&uploads[0].1.bytes);
    assert_eq!((annotated.width, annotated.height), (320, 160));
    assert_ne!(annotated.rgba, original.rgba);
}

#[test]
fn cancel_wins_over_a_queued_home_annotation_export() {
    let (mut rig, ledger) = rig();
    paste(&mut rig);
    let ticket = rig.desk().home_chips()[0].ticket();
    draw_on_home_image(&mut rig);
    let at = rig.center_of("Apply").expect("Apply");
    for kind in [PointerKind::Down, PointerKind::Up] {
        rig.send(Event::Pointer(
            Pointer::new(kind, (at.x, at.y)).with_button(Button::Left),
        ));
    }
    // keep the real export queued until Escape reaches the modal
    let answer = take_answer(&mut rig, |mail| matches!(mail, Mail::Canvas(..)));
    let waker = rig.script.host().waker();
    rig.desk().inbox().push(answer, &waker);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.center_of("Drawing surface").is_none());
    assert_eq!(rig.desk().home_chips()[0].ticket(), ticket);
    local_only(&ledger);
}

#[test]
fn a_home_prepare_reply_after_creation_reaches_the_created_session() {
    let (mut rig, ledger) = rig();
    rig.script.host_mut().clipboard_image = Some(png(320, 160));
    let key = KeyEvent::new(KeyState::Down, Key::char('v'))
        .with_modifiers(Modifiers::META)
        .with_code(code::V);
    rig.send(Event::Key(key));
    // paste starts preparation after this frame's inbox drain
    assert!(rig.script.frame(rig.window));
    let answer = take_answer(&mut rig, |mail| {
        matches!(mail, Mail::HomeAttach(.., ev_desk::Step::Prepared(_)))
    });
    let chip = &rig.desk().home_chips()[0];
    assert_eq!(chip.state, State::Preparing);
    let id = chip.id;
    rig.enter(false);
    rig.settle("session opened while image prepares", |d| {
        d.feed().is_some()
    });
    let chip = &rig.desk().feed().unwrap().composer.attach.chips()[0];
    assert_eq!(chip.id, id);
    assert_eq!(chip.state, State::Preparing);
    assert_eq!(ledger.uploads.lock().unwrap().as_slice(), []);
    assert_eq!(submissions(&ledger), [] as [Submission; 0]);
    let waker = rig.script.host().waker();
    rig.desk().inbox().push(answer, &waker);
    rig.settle("late prepare uploaded and submitted", |_| {
        submissions(&ledger).len() == 1
    });
    let sent = submissions(&ledger);
    let uploads = ledger.uploads.lock().unwrap();
    assert_eq!(uploads.len(), 1);
    assert_eq!(sent[0].0, uploads[0].0);
    assert_eq!(sent[0].0.id.as_ref(), "created");
    assert_eq!(sent[0].3[0].reference, "owned-reference");
}

#[test]
fn home_image_paste_burst_stays_local_and_keeps_the_following_text() {
    let (mut rig, ledger) = rig();
    rig.queue_paste(None, Some(png(8, 8)));
    rig.queue_paste(None, Some(png(20, 12)));
    rig.queue_paste(Some("caption"), None);
    assert!(rig.script.frame(rig.window));
    assert_eq!(rig.desk().start_message(), Some("caption"));
    assert_eq!(rig.desk().home_chips().len(), 2);
    rig.settle("both images prepared locally", |desk| {
        desk.home_chips().iter().all(|c| c.state == State::Local)
    });
    rig.nudge();
    let chips = rig.desk().home_chips();
    assert_eq!(chips.len(), 2);
    assert_eq!(chips[0].name, "Screenshot 1");
    assert_eq!(chips[1].name, "Screenshot 2");
    local_only(&ledger);
}

#[test]
fn same_frame_pastes_and_enter_on_home_send_one_complete_first_message() {
    let (mut rig, ledger) = rig();
    ledger.upload_hold.store(true, Ordering::SeqCst);
    rig.type_text("look");
    rig.queue_paste(None, Some(png(8, 8)));
    rig.queue_paste(Some(" here"), None);
    rig.queue_paste(None, Some(png(20, 12)));
    rig.enter(false);
    rig.settle("both images upload to the new session", |_| {
        ledger.uploads.lock().unwrap().len() == 2
    });
    assert_eq!(submissions(&ledger), []);
    ledger.upload_hold.store(false, Ordering::SeqCst);
    rig.settle("the first message went", |_| {
        !submissions(&ledger).is_empty()
    });
    let sent = submissions(&ledger);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1, "look here");
    assert_eq!(sent[0].3.len(), 2);
    assert_eq!(sent[0].3[0].name, "Screenshot 1");
    assert_eq!(sent[0].3[1].name, "Screenshot 2");
}

#[test]
fn pending_image_paste_burst_belongs_to_the_created_session() {
    let (mut rig, ledger) = rig();
    ledger.create_hold.store(true, Ordering::SeqCst);
    rig.type_text("@code=git:https://github.com/acme/app.git#main ");
    rig.click_label("Start");
    rig.settle("workspace in progress", |desk| {
        desk.pending_setup_shown("Preparing workspace")
    });
    rig.click_label("First message");
    let reads = rig.script.host().clipboard_image_reads;
    rig.queue_paste(None, Some(png(8, 8)));
    rig.queue_paste(None, Some(png(20, 12)));
    rig.queue_paste(Some("caption"), None);
    assert_eq!(rig.script.host().clipboard_image_reads, reads + 2);
    rig.enter(false);
    assert!(rig.center_of("Screenshot 1").is_some());
    assert!(rig.center_of("Screenshot 2").is_some());
    assert!(rig.desk().home_chips().is_empty());
    local_only(&ledger);
    ledger.create_hold.store(false, Ordering::SeqCst);
    rig.settle("first message submitted", |_| {
        !submissions(&ledger).is_empty()
    });
    let sent = submissions(&ledger);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].1.contains("caption"));
    assert_eq!(sent[0].3.len(), 2);
    assert_eq!(sent[0].3[0].name, "Screenshot 1");
    assert_eq!(sent[0].3[1].name, "Screenshot 2");
    let uploads = ledger.uploads.lock().unwrap();
    assert_eq!(uploads.len(), 2);
    assert!(uploads.iter().all(|(owner, _)| *owner == sent[0].0));
}

#[test]
fn sourced_start_keeps_an_image_local_until_workspace_ready() {
    let (mut rig, ledger) = rig();
    ledger.create_hold.store(true, Ordering::SeqCst);
    ledger.upload_hold.store(true, Ordering::SeqCst);
    rig.type_text("@code=git:https://github.com/acme/app.git#main review the screenshot");
    paste(&mut rig);
    rig.enter(false);
    rig.settle(
        "generic progress renders without per-source milestones",
        |desk| desk.pending_setup_shown("Pulling inputs and composing the session volume"),
    );
    assert!(rig.center_of("Not sent yet").is_some());
    assert!(rig.center_of("Remove attachment").is_some());
    assert_eq!(ledger.uploads.lock().unwrap().as_slice(), []);
    assert_eq!(submissions(&ledger), []);
    ledger.create_hold.store(false, Ordering::SeqCst);
    rig.settle("workspace ready, attachment uploading", |_| {
        ledger.uploads.lock().unwrap().len() == 1
    });
    assert_eq!(submissions(&ledger), []);
    ledger.upload_hold.store(false, Ordering::SeqCst);
    rig.settle("first message includes the upload", |_| {
        submissions(&ledger).len() == 1
    });
    let sent = submissions(&ledger);
    assert_eq!(sent[0].3[0].reference, "owned-reference");
}

#[test]
fn a_drop_on_pending_setup_does_not_go_to_home_in_the_other_pane() {
    let (mut rig, ledger) = rig();
    ledger.create_hold.store(true, Ordering::SeqCst);
    rig.type_text("@code=git:https://github.com/acme/app.git#main draft");
    rig.enter(false);
    rig.settle("pending setup owns the left pane", |desk| {
        desk.pending_setup_shown("Preparing workspace")
    });
    let pending = rig.desk().panes().selected().next().unwrap();
    rig.desk()
        .open_session(&SessionKey::new("alpha", "neighbor"));
    rig.pump();
    rig.key(
        Key::Right,
        Modifiers::META | Modifiers::ALT,
        code::ARROW_RIGHT,
    );
    assert_eq!(rig.desk().panes().panes().len(), 2);
    rig.desk().open_home();
    rig.pump();
    assert!(rig.desk().home_shown());
    let composer = rig
        .center_of("Not sent yet")
        .expect("pending tab remains visible");
    let position = ev_draw::geom::Point::new(composer.x, composer.y - 200.0);
    // Resolve blank feed space from the presented bounds alone, even
    // though the scripted feed reserves this surface for pointer input.
    let driver = rig.script.handler();
    assert_eq!(
        driver
            .app()
            .probe_presented_resource_at(driver.geometry(), position),
        Some(pending)
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing.png");
    let failure = format!(
        "Could not read it: {}",
        std::fs::metadata(&path).unwrap_err()
    );
    let before = rig.desk().attachments_consumed();
    rig.send(Event::FilesDropped {
        position: (position.x, position.y),
        paths: vec![path],
    });
    rig.settle("pending prepare failure arrived", |desk| {
        desk.attachments_consumed() > before
    });
    assert!(rig.center_of("missing.png").is_some());
    assert!(rig.center_of(&failure).is_some());
    assert!(rig.desk().home_chips().is_empty());
    local_only(&ledger);
}

#[test]
fn image_only_start_waits_for_upload_and_acceptance_in_the_created_session() {
    let (mut rig, ledger) = rig();
    paste(&mut rig);
    ledger.create_hold.store(true, Ordering::SeqCst);
    ledger.upload_hold.store(true, Ordering::SeqCst);
    ledger.send_hold.store(true, Ordering::SeqCst);
    rig.enter(false);
    rig.settle("creation entered", |_| {
        ledger.creates.lock().unwrap().len() == 1
    });
    assert!(rig.center_of("Edit image Screenshot 1").is_none());
    assert!(rig.center_of("Remove").is_none());
    let reads = rig.script.host().clipboard_image_reads;
    rig.queue_paste(None, Some(png(160, 80)));
    rig.queue_paste(None, Some(png(80, 40)));
    rig.pump();
    assert_eq!(rig.script.host().clipboard_image_reads, reads);
    assert_eq!(rig.desk().home_chips().len(), 1);
    assert_eq!(ledger.uploads.lock().unwrap().as_slice(), []);
    ledger.create_hold.store(false, Ordering::SeqCst);
    rig.settle("upload entered", |_| {
        ledger.uploads.lock().unwrap().len() == 1
    });
    assert_eq!(submissions(&ledger), []);
    let owner = ledger.uploads.lock().unwrap()[0].0.clone();
    assert_eq!(owner.id.as_ref(), "created");
    ledger.upload_hold.store(false, Ordering::SeqCst);
    rig.settle("initial submit entered", |_| {
        submissions(&ledger).len() == 1
    });
    let sent = submissions(&ledger);
    assert_eq!(sent[0].0, owner);
    assert_eq!(sent[0].1, "");
    assert_ne!(sent[0].2, "");
    assert_eq!(sent[0].3[0].reference, "owned-reference");
    assert_eq!(rig.desk().feed().unwrap().composer.attach.chips().len(), 1);
    ledger.send_hold.store(false, Ordering::SeqCst);
    rig.settle("accepted input clears chips", |d| {
        d.feed().unwrap().composer.attach.is_empty()
    });
    assert_eq!(submissions(&ledger), sent);
    rig.cmd('n', code::N);
    assert!(rig.desk().home_chips().is_empty());
}

fn starting_with_held_upload() -> (Rig, Arc<Ledger>) {
    let (mut rig, ledger) = rig();
    paste(&mut rig);
    rig.type_text("look here");
    ledger.upload_hold.store(true, Ordering::SeqCst);
    ledger.send_hold.store(true, Ordering::SeqCst);
    rig.enter(false);
    rig.settle("upload entered in the live composer", |d| {
        d.feed().is_some() && ledger.uploads.lock().unwrap().len() == 1
    });
    assert_eq!(submissions(&ledger), []);
    (rig, ledger)
}

#[test]
fn text_edited_during_initial_upload_waits_for_send() {
    let (mut rig, ledger) = starting_with_held_upload();
    rig.cmd('l', code::L);
    rig.type_text(" again");
    ledger.upload_hold.store(false, Ordering::SeqCst);
    rig.settle("image uploaded", |d| {
        d.feed().unwrap().composer.attach.ready().is_ok()
    });
    assert!(!rig.desk().feed().unwrap().composer.sending());
    assert_eq!(submissions(&ledger), []);
    rig.enter(false);
    rig.settle("manual send entered", |_| submissions(&ledger).len() == 1);
    let sent = submissions(&ledger);
    assert_eq!(sent[0].1, "look here again");
    assert_eq!(sent[0].3.len(), 1);
    assert_eq!(sent[0].0, ledger.uploads.lock().unwrap()[0].0);
    ledger.send_hold.store(false, Ordering::SeqCst);
}

#[test]
fn removing_initial_image_keeps_text_until_send() {
    let (mut rig, ledger) = starting_with_held_upload();
    let before = rig.desk().attachments_consumed();
    rig.click_label("Remove");
    assert!(rig.desk().feed().unwrap().composer.attach.is_empty());
    ledger.upload_hold.store(false, Ordering::SeqCst);
    rig.settle("removed image's late reply consumed", |d| {
        d.attachments_consumed() > before
    });
    assert!(!rig.desk().feed().unwrap().composer.sending());
    assert_eq!(submissions(&ledger), []);
    rig.cmd('l', code::L);
    rig.enter(false);
    rig.settle("manual send entered", |_| submissions(&ledger).len() == 1);
    let sent = submissions(&ledger);
    assert_eq!(sent[0].1, "look here");
    assert_eq!(sent[0].3, [] as [ev_live::Attachment; 0]);
    assert_eq!(sent[0].0, ledger.uploads.lock().unwrap()[0].0);
    ledger.send_hold.store(false, Ordering::SeqCst);
}

#[test]
fn a_paste_in_the_upload_completion_frame_waits_for_send() {
    let (mut rig, ledger) = starting_with_held_upload();
    rig.cmd('l', code::L);
    let chip = &rig.desk().feed().unwrap().composer.attach.chips()[0];
    let asked = Asked {
        key: ledger.uploads.lock().unwrap()[0].0.clone(),
        ticket: chip.ticket(),
    };
    let reply = ev_protocol::Attachment {
        reference: "owned-reference".into(),
        name: chip.name.clone(),
        mime: "image/png".into(),
        size: 1024,
        width: 320,
        height: 160,
    };
    let waker = rig.script.host().waker();
    // queue both inputs before drawing: mail drains before the composer sees paste
    rig.desk().inbox().push(
        Mail::Attach(asked, ev_desk::Step::Uploaded(Ok(reply))),
        &waker,
    );
    rig.script.host_mut().clipboard_image = Some(png(160, 80));
    rig.cmd('v', code::V);
    assert_eq!(rig.desk().feed().unwrap().composer.attach.chips().len(), 2);
    assert!(!rig.desk().feed().unwrap().composer.sending());
    ledger.upload_hold.store(false, Ordering::SeqCst);
    rig.settle("both chips ready", |d| {
        d.feed().unwrap().composer.attach.ready().is_ok()
    });
    assert_eq!(submissions(&ledger), []);
    rig.enter(false);
    rig.settle("manual send entered", |_| submissions(&ledger).len() == 1);
    let sent = submissions(&ledger);
    assert_eq!(sent[0].1, "look here");
    assert_eq!(sent[0].3.len(), 2);
    assert_eq!(sent[0].3[0].name, "Screenshot 1");
    assert_eq!(sent[0].3[1].name, "Screenshot 2");
    ledger.send_hold.store(false, Ordering::SeqCst);
}
#[test]
fn initial_refusal_keeps_text_images_and_input_identity_for_manual_retry() {
    retry_input(false);
}
#[test]
fn initial_unknown_keeps_text_images_and_input_identity_for_manual_retry() {
    retry_input(true);
}
fn retry_input(unknown: bool) {
    let (mut rig, ledger) = rig();
    paste(&mut rig);
    rig.type_text("look here");
    if unknown {
        ledger.unknown.store(true, Ordering::SeqCst);
    } else {
        ledger.refuse.store(true, Ordering::SeqCst);
    }
    rig.enter(false);
    rig.settle("initial refusal", |d| {
        d.feed().is_some_and(|f| f.composer.retry_id().is_some())
    });
    let first = submissions(&ledger);
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "look here"
    );
    assert_eq!(rig.desk().feed().unwrap().composer.attach.chips().len(), 1);
    rig.cmd('l', code::L);
    rig.enter(false);
    rig.settle("retry accepted", |d| {
        d.feed().unwrap().composer.attach.is_empty()
    });
    let sent = submissions(&ledger);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], sent[1]);
    assert_eq!(first[0].2, sent[1].2);
    assert_eq!(ledger.creates.lock().unwrap().len(), 1);
    assert_eq!(ledger.uploads.lock().unwrap().len(), 1);
}
#[test]
fn home_images_and_text_survive_close_reopen_without_network_work() {
    let (mut rig, ledger) = rig();
    paste(&mut rig);
    rig.type_text("draft");
    let id = rig.desk().home_chips()[0].id;
    rig.key(ev_host::Key::Escape, ev_host::Modifiers::NONE, code::ESCAPE);
    rig.cmd('n', code::N);
    assert_eq!(rig.desk().start_message(), Some("draft"));
    assert_eq!(rig.desk().home_chips()[0].id, id);
    assert_eq!(rig.desk().home_chips()[0].state, State::Local);
    local_only(&ledger);
}

#[test]
fn a_drop_on_settings_leaves_the_hidden_home_draft_alone() {
    let (mut rig, ledger) = rig();
    paste(&mut rig);
    let id = rig.desk().home_chips()[0].id;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shot.png");
    std::fs::write(&path, png(160, 80)).unwrap();
    rig.cmd(',', code::COMMA);
    assert!(rig.desk().settings_open());
    rig.send(Event::FilesDropped {
        position: (600.0, 500.0),
        paths: vec![path],
    });
    rig.pump();
    rig.key(ev_host::Key::Escape, ev_host::Modifiers::NONE, code::ESCAPE);
    assert!(!rig.desk().settings_open());
    assert_eq!(rig.desk().home_chips().len(), 1);
    assert_eq!(rig.desk().home_chips()[0].id, id);
    local_only(&ledger);
}

#[test]
fn editing_home_dismisses_an_earlier_drop_notice() {
    let (mut rig, ledger) = rig();
    rig.send(Event::FilesDropped {
        position: (600.0, 500.0),
        paths: vec!["notes.txt".into()],
    });
    rig.pump();
    assert!(rig.center_of("Only images can be attached").is_some());
    rig.type_text("draft");
    assert!(rig.center_of("Only images can be attached").is_none());
    local_only(&ledger);
}

#[test]
fn directory_creation_does_not_consume_or_send_the_retained_home_draft() {
    let (mut rig, ledger) = rig();
    paste(&mut rig);
    let id = rig.desk().home_chips()[0].id;
    rig.desk().open_directory_page();
    rig.nudge();
    rig.click_label("Start without a project");
    rig.settle("directory session opened", |d| d.start_page().is_none());
    assert_eq!(ledger.creates.lock().unwrap().len(), 1);
    assert_eq!(ledger.uploads.lock().unwrap().as_slice(), []);
    assert_eq!(submissions(&ledger), []);
    rig.cmd('n', code::N);
    assert_eq!(rig.desk().home_chips()[0].id, id);
}

#[test]
fn a_creation_callback_for_a_closed_home_tab_preserves_local_images_without_upload() {
    use ev_desk::keys::{Action, PaneAction};
    let (mut rig, ledger) = rig();
    let first = SessionKey::new("alpha", "first");
    let second = SessionKey::new("alpha", "second");
    rig.desk().open_session(&first);
    rig.desk().open_session(&second);
    rig.desk().run(Action::Pane(PaneAction::Beside));
    rig.nudge();
    rig.cmd('n', code::N);
    paste(&mut rig);
    let id = rig.desk().home_chips()[0].id;
    ledger.create_hold.store(true, Ordering::SeqCst);
    rig.enter(false);
    rig.settle("create entered", |_| {
        ledger.creates.lock().unwrap().len() == 1
    });
    // Home is a tab: closing it while its session is made drops the answer
    rig.desk().run(Action::CloseTab);
    rig.pump();
    assert!(rig.desk().start_page().is_none());
    ledger.create_hold.store(false, Ordering::SeqCst);
    // the late answer itself, then the frame that takes it
    let answer = take_answer(&mut rig, |mail| matches!(mail, Mail::Created(..)));
    let waker = rig.script.host().waker();
    rig.desk().inbox().push(answer, &waker);
    rig.nudge();
    assert!(rig.desk().inbox().pop().is_none(), "the answer was taken");
    let made = SessionKey::new("alpha", "created");
    assert!(rig.desk().tabs().find(&made).is_none(), "no tab opened");
    assert!(rig.desk().start_page().is_none());
    assert_eq!(ledger.uploads.lock().unwrap().as_slice(), []);
    assert_eq!(submissions(&ledger), []);
    rig.cmd('n', code::N);
    assert_eq!(rig.desk().home_chips()[0].id, id);
}

#[test]
fn a_late_creation_answer_does_not_take_a_reopened_homes_draft() {
    use ev_desk::keys::Action;
    let (mut rig, ledger) = rig();
    rig.desk().open_session(&SessionKey::new("alpha", "first"));
    rig.nudge();
    rig.cmd('n', code::N);
    paste(&mut rig);
    ledger.create_hold.store(true, Ordering::SeqCst);
    rig.enter(false);
    rig.settle("create entered", |_| {
        ledger.creates.lock().unwrap().len() == 1
    });
    rig.desk().run(Action::CloseTab);
    rig.pump();
    ledger.create_hold.store(false, Ordering::SeqCst);
    let answer = take_answer(&mut rig, |mail| matches!(mail, Mail::Created(..)));
    // a fresh Home with a new draft, before the old answer lands
    rig.cmd('n', code::N);
    rig.type_text("a new thought");
    let waker = rig.script.host().waker();
    rig.desk().inbox().push(answer, &waker);
    rig.nudge();
    assert!(rig.desk().inbox().pop().is_none(), "the answer was taken");
    assert_eq!(rig.desk().start_page(), Some("home"));
    assert!(
        rig.desk()
            .start_message()
            .is_some_and(|m| m.ends_with("a new thought")),
        "{:?}",
        rig.desk().start_message()
    );
    let made = SessionKey::new("alpha", "created");
    assert!(rig.desk().tabs().find(&made).is_none(), "no tab opened");
    assert_eq!(ledger.uploads.lock().unwrap().as_slice(), []);
    assert_eq!(submissions(&ledger), []);
}
