//! The assistants of the sidebar's header, through the window over a
//! source whose server moves its assistant on to another session.

use crate::common;

mod named;

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use common::{Rig, calm, png};
use ev_desk::app::Setup;
use ev_live::{Command, DirectoryUpdate, Firehose, Params, RequestError, SessionKey, Source};

/// What the source was asked, and how it answers.
#[derive(Default)]
pub struct Server {
    /// How many sessions the assistant went on in after its first.
    moved: AtomicU8,
    /// The list still shows the session before the last one as open.
    lags: AtomicBool,
    /// The conversation is long: the next request moves it on.
    long: AtomicBool,
    /// The status of the listed assistant.
    status: Mutex<Option<ev_live::SessionStatus>>,
    /// Its title, when a person gave it one.
    title: Mutex<Option<String>>,
    /// When the listed sessions last changed, instead of long ago.
    updated: std::sync::atomic::AtomicI64,
    /// The commands are refused: the session closed under them.
    refuses: AtomicBool,
    /// The sessions hold a message, and those before the last a close.
    said: AtomicBool,
    /// The next request is answered as of now, but arrives late: once
    /// `release` is set.
    late: AtomicBool,
    release: AtomicBool,
    /// How many requests for the assistant fail first.
    away: std::sync::atomic::AtomicUsize,
    /// How many requests for the capabilities fail first.
    failing: std::sync::atomic::AtomicUsize,
    /// The listed session is an ordinary one.
    plain: AtomicBool,
    /// The server has no assistant.
    without: AtomicBool,
    /// Another machine, "beta", has one too.
    two: AtomicBool,
    /// How many requests for the capabilities were answered.
    answered: std::sync::atomic::AtomicUsize,
    uploaded: Mutex<Vec<SessionKey>>,
    sent: Mutex<Vec<(SessionKey, Command)>>,
}

impl Server {
    /// Every session so far: the last is the live one, those before closed.
    fn listing(&self) -> Vec<ev_live::Summary> {
        let lag = u8::from(self.lags.load(Ordering::SeqCst));
        let last = 1 + self.moved.load(Ordering::SeqCst).saturating_sub(lag);
        let title = self.title.lock().unwrap().clone();
        let status = self.status.lock().unwrap();
        (1..=last)
            .map(|at| ev_live::Summary {
                incarnation: None,
                key: SessionKey::new("alpha", &chapter(at)),
                title: title.clone().map_or_else(|| "Assistant".into(), Into::into),
                status: if at < last {
                    ev_live::SessionStatus::Closed
                } else {
                    status.unwrap_or(ev_live::SessionStatus::Idle)
                },
                updated_ms: self.updated.load(Ordering::SeqCst).max(1),
                parent: None,
                depth: 0,
                cwd: "".into(),
                activity: "".into(),
                last_turn: Some(ev_live::LastTurn {
                    time_ms: self.updated.load(Ordering::SeqCst).max(1),
                    end: ev_live::TurnEnd::Done,
                    error: None,
                }),
                extra: Some(Arc::new(ev_live::Extra {
                    assistant: !self.plain.load(Ordering::SeqCst),
                    earlier: (at > 1).then(|| chapter(at - 1).into()),
                    ..ev_live::Extra::default()
                })),
            })
            .collect()
    }
}

struct Assisted(Arc<Server>);

fn chapter(at: u8) -> String {
    format!("a000000{at}")
}

impl Source for Assisted {
    fn follow(
        &self,
        session: SessionKey,
        _after: u64,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<ev_live::Batch>,
    ) -> ev_live::BoxFuture<'static, ()> {
        let server = Arc::clone(&self.0);
        Box::pin(async move {
            let life = format!("life-{}", session.id);
            let mut start = common::started_session(&session.id, &life);
            if let Some(n) = (1..=11).find(|&n| *session.id == *chapter(n))
                && !server.plain.load(Ordering::SeqCst)
                && let ev_live::Signal::Event(header) = &mut start.signals[3]
            {
                header.session.as_mut().unwrap().assistant = Some(ev_protocol::Assistant {
                    chapter: u64::from(n),
                    previous: (n > 1).then(|| chapter(n - 1)),
                    ..Default::default()
                });
            }
            let ready = start.signals.pop().unwrap();
            let said = server.said.load(Ordering::SeqCst) && *session.id == *chapter(1);
            if said {
                for line in common::more_turns(0, &[("hello", "the answer")]).lines() {
                    start.signals.push(ev_live::Signal::Event(Box::new(
                        serde_json::from_str(line).unwrap(),
                    )));
                }
            }
            let closed = || {
                let record = serde_json::json!({
                    "seq": if said {7} else {2}, "time": "2026-10-18T12:00:02Z", "type": "close"
                });
                ev_live::Signal::Event(Box::new(serde_json::from_value(record).unwrap()))
            };
            let ended =
                || (1..=server.moved.load(Ordering::SeqCst)).any(|n| *session.id == *chapter(n));
            let already = ended();
            if already {
                start.signals.push(closed());
            }
            start.signals.push(ready);
            let _ = out.send(start).await;
            if said && !already {
                while !ended() {
                    tokio::select! {
                        () = cancel.cancelled() => return,
                        () = tokio::time::sleep(std::time::Duration::from_millis(1)) => {}
                    }
                }
                let _ = out.send(ev_live::Batch::now(vec![closed()])).await;
            }
            if server.said.load(Ordering::SeqCst) && *session.id == *chapter(2) && !already {
                while !server
                    .sent
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(key, _)| *key == session)
                {
                    tokio::select! {
                        () = cancel.cancelled() => return,
                        () = tokio::time::sleep(std::time::Duration::from_millis(1)) => {}
                    }
                }
                for line in common::more_turns(0, &[("keep going", "next answer")]).lines() {
                    let event =
                        ev_live::Signal::Event(Box::new(serde_json::from_str(line).unwrap()));
                    let _ = out.send(ev_live::Batch::now(vec![event])).await;
                }
            }
            cancel.cancelled().await;
        })
    }

    fn watch(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<DirectoryUpdate>,
    ) -> ev_live::BoxFuture<'static, ()> {
        let server = Arc::clone(&self.0);
        Box::pin(async move {
            let mut sent = None;
            while !cancel.is_cancelled() {
                let sessions = server.listing();
                if sent.as_ref() != Some(&sessions) {
                    let update = DirectoryUpdate::Listing {
                        machine: "alpha".into(),
                        sessions: sessions.clone(),
                    };
                    let _ = out.send(update).await;
                    if server.two.load(Ordering::SeqCst) {
                        let mut theirs = sessions.clone();
                        for summary in &mut theirs {
                            summary.key = SessionKey::new("beta", &summary.key.id);
                        }
                        let update = DirectoryUpdate::Listing {
                            machine: "beta".into(),
                            sessions: theirs,
                        };
                        let _ = out.send(update).await;
                    }
                    sent = Some(sessions);
                }
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        })
    }

    common::record_bound_commands!();

    fn request(
        &self,
        session: SessionKey,
        command: Command,
    ) -> ev_live::BoxFuture<'static, Result<(), RequestError>> {
        self.0.sent.lock().unwrap().push((session, command));
        let refused = self.0.refuses.load(Ordering::SeqCst);
        Box::pin(async move {
            if refused {
                return Err(RequestError::new("the session is closed"));
            }
            Ok(())
        })
    }

    fn upload(
        &self,
        session: SessionKey,
        image: ev_live::Image,
        _progress: Arc<dyn Fn(usize) + Send + Sync>,
        _: ev_live::SubmitBinding,
    ) -> ev_live::BoxFuture<'static, Result<ev_protocol::Attachment, ev_live::UploadError>> {
        let mut uploaded = self.0.uploaded.lock().unwrap();
        uploaded.push(session);
        let attachment = ev_protocol::Attachment {
            reference: format!("blob-{}", uploaded.len()),
            name: String::new(),
            mime: image.mime.clone(),
            size: image.bytes.len() as u64,
            width: 0,
            height: 0,
        };
        Box::pin(async move { Ok(attachment) })
    }

    fn has_assistant(
        &self,
        _machine: Arc<str>,
    ) -> ev_live::BoxFuture<'static, Result<bool, RequestError>> {
        let failed = self
            .0
            .failing
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok();
        let has = !self.0.without.load(Ordering::SeqCst);
        let server = Arc::clone(&self.0);
        Box::pin(async move {
            if failed {
                Err(RequestError::new("connection reset"))
            } else {
                server.answered.fetch_add(1, Ordering::SeqCst);
                Ok(has)
            }
        })
    }

    fn assistant(
        &self,
        machine: Arc<str>,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::CreatedSession, RequestError>> {
        let mut away = self.0.away.load(Ordering::SeqCst);
        if away > 0 {
            away -= 1;
            self.0.away.store(away, Ordering::SeqCst);
            return Box::pin(async { Err(RequestError::new("connection reset")) });
        }
        if self.0.long.swap(false, Ordering::SeqCst) {
            self.0.moved.fetch_add(1, Ordering::SeqCst);
        }
        let id = chapter(1 + self.0.moved.load(Ordering::SeqCst));
        let late = self.0.late.swap(false, Ordering::SeqCst);
        let server = Arc::clone(&self.0);
        Box::pin(async move {
            while late && !server.release.load(Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
            Ok(ev_live::CreatedSession {
                key: SessionKey::new(&machine, &id),
                incarnation: Some(format!("life-{id}")),
            })
        })
    }
}

fn rig(server: &Arc<Server>) -> Rig {
    let mut setup = Setup::new(Arc::new(Assisted(Arc::clone(server))));
    setup.restored.sidebar_open = true;
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    let answers =
        !server.without.load(Ordering::SeqCst) && server.failing.load(Ordering::SeqCst) == 0;
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("the machine says it has an assistant", |desk| {
        !desk.sidebar().snapshot().machines.is_empty()
    });
    // the row waits for a second answer, the machine's capabilities
    if answers {
        rig.settle_frame("the assistant has its row", has_row);
    }
    rig
}

/// Whether the assistant's row shows, whatever its title and mark are.
fn has_row(rig: &Rig) -> bool {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .any(|node| node.label().contains(", alpha"))
}

#[test]
fn the_next_chapter_takes_the_draft_and_its_images_with_it() {
    let server = Arc::new(Server::default());
    let mut rig = rig(&server);
    let row = "Assistant, alpha";
    rig.click_label(row);
    rig.settle("the assistant is open", |desk| {
        desk.tabs()
            .active_tab()
            .is_some_and(|tab| tab.data.snapshot().status == ev_live::Status::Live)
    });
    rig.type_text("half a thought");
    rig.queue_paste(None, Some(png(8, 8)));
    rig.settle("the image is up", |desk| {
        desk.feed()
            .is_some_and(|tab| tab.composer.attach.ready().is_ok_and(|a| a.len() == 1))
    });
    server.moved.store(1, Ordering::SeqCst);
    rig.click_label(row);
    let next = SessionKey::new("alpha", &chapter(2));
    rig.settle("the next chapter is on screen", |desk| {
        desk.active_key() == Some(&next)
    });
    rig.settle("the image goes to the new session", |desk| {
        desk.feed()
            .is_some_and(|tab| tab.composer.attach.ready().is_ok_and(|a| a.len() == 1))
            && server.uploaded.lock().unwrap().last() == Some(&next)
    });
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "half a thought"
    );
    rig.enter(false);
    rig.settle("it is sent to the new session with its image", |_| {
        server.sent.lock().unwrap().iter().any(|(key, command)| {
            key == &next
                && matches!(command, Command::Submit { text, attachments, .. } | Command::PlanQueue { text, attachments, .. }
                    if text == "half a thought" && attachments.len() == 1)
        })
    });
}

/// Runs a turn of the listed assistant to its end, which asks the server
/// for the session the conversation goes on in, and takes the answer.
fn end_a_turn(rig: &mut Rig, server: &Server) {
    for status in [
        ev_live::SessionStatus::Running,
        ev_live::SessionStatus::Idle,
    ] {
        *server.status.lock().unwrap() = Some(status);
        for _ in 0..20 {
            rig.pump();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
}

#[test]
fn only_the_chapter_in_use_moves_on() {
    let server = Arc::new(Server::default());
    let mut rig = rig(&server);
    let row = "Assistant, alpha";
    let at = |at| SessionKey::new("alpha", &chapter(at));
    rig.click_label(row);
    rig.settle("the assistant is open", |desk| {
        desk.active_key() == Some(&at(1))
    });
    server.moved.store(1, Ordering::SeqCst);
    rig.click_label(row);
    rig.settle("the second chapter is on screen", |desk| {
        desk.active_key() == Some(&at(2))
    });

    // a pick with an empty box stays through the end of a turn
    let staged = |rig: &mut Rig| rig.desk().feed().unwrap().composer.staged.model.clone();
    rig.desk().feed().unwrap().composer.staged.model = "gpt-6.2-sol".into();
    assert_eq!(staged(&mut rig), "gpt-6.2-sol");
    end_a_turn(&mut rig, &server);
    rig.desk().open_session(&at(1));
    rig.pump();
    rig.desk().open_session(&at(2));
    end_a_turn(&mut rig, &server);
    assert_eq!(rig.desk().active_key(), Some(&at(2)));
    assert_eq!(staged(&mut rig), "gpt-6.2-sol", "the pick left the box");

    // the third chapter takes the draft of the second
    rig.type_text("half a thought");
    server.moved.store(2, Ordering::SeqCst);
    rig.click_label(row);
    rig.settle("the third chapter has the draft", |desk| {
        desk.active_key() == Some(&at(3))
            && desk
                .feed()
                .is_some_and(|tab| tab.composer.field.text() == "half a thought")
    });

    // an old chapter opened to read stays where it is
    rig.desk().open_session(&at(1));
    end_a_turn(&mut rig, &server);
    assert_eq!(rig.desk().active_key(), Some(&at(1)));
}

/// The next chapter starts empty, so it does not take the place of an
/// answer before that was read.
#[test]
fn an_answer_stays_until_it_was_read_and_left() {
    let server = Arc::new(Server::default());
    let mut rig = rig(&server);
    let row = "Assistant, alpha";
    let at = |at| SessionKey::new("alpha", &chapter(at));
    let other = SessionKey::new("alpha", "b0000001");
    rig.click_label(row);
    rig.settle("the assistant is open", |desk| {
        desk.active_key() == Some(&at(1))
    });

    // on screen: neither the turn's end nor a click on its row
    server.long.store(true, Ordering::SeqCst);
    end_a_turn(&mut rig, &server);
    rig.click_label(row);
    rig.nudge();
    assert!(server.long.load(Ordering::SeqCst), "asked under the reader");

    // the turn ends off the screen: the click opens what it said
    server.long.store(false, Ordering::SeqCst);
    rig.desk().open_session(&other);
    end_a_turn(&mut rig, &server);
    server.long.store(true, Ordering::SeqCst);
    rig.click_label(row);
    for _ in 0..10 {
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(
        server.long.load(Ordering::SeqCst),
        "asked before it was read"
    );
    assert_eq!(rig.desk().active_key(), Some(&at(1)));

    // read and left: the conversation goes on in the next session
    rig.desk().open_session(&other);
    rig.settle("the window asked", |_| !server.long.load(Ordering::SeqCst));
    rig.click_label(row);
    rig.settle("the next chapter is on screen", |desk| {
        desk.active_key() == Some(&at(2))
            && (desk.tabs().active_tab())
                .is_some_and(|tab| tab.data.snapshot().status == ev_live::Status::Live)
    });
    rig.settle("the list has the next chapter", |desk| {
        let snap = desk.sidebar().snapshot();
        snap.assistants.iter().any(|s| s.key == at(2))
    });
    rig.nudge();
    assert!(rig.rect_of("Show earlier messages").is_none());
}

/// Answers can arrive out of order. An older one says where the
/// conversation was, and must not take it and its draft back there.
#[test]
fn a_late_answer_does_not_take_the_conversation_back() {
    let server = Arc::new(Server::default());
    let mut rig = rig(&server);
    let row = "Assistant, alpha";
    let at = |at| SessionKey::new("alpha", &chapter(at));
    // asked while the first chapter is the one in use, answered last.
    server.late.store(true, Ordering::SeqCst);
    rig.click_label(row);
    rig.settle("the assistant is open", |desk| {
        desk.active_key() == Some(&at(1))
    });
    assert!(!server.late.load(Ordering::SeqCst), "it was asked for");
    server.moved.store(1, Ordering::SeqCst);
    rig.click_label(row);
    rig.settle("the second chapter is on screen", |desk| {
        desk.active_key() == Some(&at(2))
    });
    rig.type_text("half a thought");
    server.release.store(true, Ordering::SeqCst);
    for _ in 0..20 {
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(rig.desk().active_key(), Some(&at(2)));
    let text = rig.desk().feed().unwrap().composer.field.text().to_owned();
    assert_eq!(text, "half a thought");
}

/// The list can be ahead of the answer: the row then opens the next
/// chapter, and what the reader picks there is not the older box's to take.
#[test]
fn a_pick_in_the_next_chapter_stays_when_the_conversation_moves_there() {
    let server = Arc::new(Server::default());
    let mut rig = rig(&server);
    let row = "Assistant, alpha";
    let at = |at| SessionKey::new("alpha", &chapter(at));
    rig.click_label(row);
    rig.settle("the assistant is open", |desk| {
        desk.active_key() == Some(&at(1))
    });
    rest(&mut rig);
    server.late.store(true, Ordering::SeqCst);
    server.moved.store(1, Ordering::SeqCst);
    rig.settle("the list says it moved on", |_| {
        !server.late.load(Ordering::SeqCst)
    });
    server.late.store(true, Ordering::SeqCst);
    rig.click_label(row);
    assert_eq!(rig.desk().active_key(), Some(&at(2)));
    rig.desk().feed().unwrap().composer.staged.model = "gpt-6.2-sol".into();
    rig.type_text("/goal ");
    server.release.store(true, Ordering::SeqCst);
    rest(&mut rig);
    assert_eq!(rig.desk().active_key(), Some(&at(2)));
    let composer = &rig.desk().feed().unwrap().composer;
    assert_eq!(composer.staged.model, "gpt-6.2-sol");
    assert_eq!(composer.aim(), Some(ev_desk::chrome::composer::Aim::Goal));
}

/// The answer to the window's own request can be ahead of the list.
#[test]
fn a_click_opens_the_chapter_the_list_does_not_show_yet() {
    let server = Arc::new(Server::default());
    let mut rig = rig(&server);
    let row = "Assistant, alpha";
    let next = SessionKey::new("alpha", &chapter(2));
    rig.click_label(row);
    rig.desk()
        .open_session(&SessionKey::new("alpha", "b0000001"));
    rig.nudge();
    server.lags.store(true, Ordering::SeqCst);
    server.long.store(true, Ordering::SeqCst);
    rig.click_label(row);
    rig.settle("the next chapter is on screen", |desk| {
        desk.active_key() == Some(&next)
    });
    rig.desk()
        .open_session(&SessionKey::new("alpha", "b0000001"));
    rig.nudge();
    rig.click_label(row);
    assert_eq!(rig.desk().active_key(), Some(&next));
}

/// Nothing can be said in a session that closed.
#[test]
fn a_chapter_another_client_ended_is_followed() {
    let server = Arc::new(Server::default());
    let mut rig = rig(&server);
    rig.click_label("Assistant, alpha");
    rig.settle("the assistant is open", |desk| {
        desk.active_key() == Some(&SessionKey::new("alpha", &chapter(1)))
    });
    rig.type_text("half a thought");
    server.moved.store(1, Ordering::SeqCst);
    rig.settle("the draft is in the next chapter", |desk| {
        desk.active_key() == Some(&SessionKey::new("alpha", &chapter(2)))
            && (desk.feed()).is_some_and(|tab| tab.composer.field.text() == "half a thought")
    });
}

fn text(rig: &mut Rig) -> String {
    rig.desk().feed().unwrap().composer.field.text().to_owned()
}

/// Pumps long enough for an answer to land.
fn rest(rig: &mut Rig) {
    for _ in 0..30 {
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// The turn ended before the window opened: only the row's mark tells.
#[test]
fn an_answer_from_before_the_window_opened_stays_to_be_read() {
    let server = Arc::new(Server::default());
    server.updated.store(i64::MAX / 2, Ordering::SeqCst);
    let mut rig = rig(&server);
    server.long.store(true, Ordering::SeqCst);
    let (x, y, w, h) = rig.rect_of("Assistant, alpha, New result").expect("a mark");
    rig.click(x + w / 2.0, y + h / 2.0);
    rest(&mut rig);
    let first = SessionKey::new("alpha", &chapter(1));
    assert_eq!(rig.desk().active_key(), Some(&first));
    assert!(server.long.load(Ordering::SeqCst), "asked before the read");
}

/// A draft restored in a chapter that ended while the window was away.
#[test]
fn a_draft_left_in_an_ended_chapter_comes_along() {
    let server = Arc::new(Server::default());
    server.moved.store(2, Ordering::SeqCst);
    let mut rig = rig(&server);
    rig.desk()
        .open_session(&SessionKey::new("alpha", &chapter(1)));
    rig.pump();
    rig.type_text("half a thought");
    *server.title.lock().unwrap() = Some("Helper".into());
    rig.settle("the draft is in the last chapter", |desk| {
        desk.active_key() == Some(&SessionKey::new("alpha", &chapter(3)))
            && (desk.feed()).is_some_and(|tab| tab.composer.field.text() == "half a thought")
    });
}

/// The send failed because the chapter ended under it.
#[test]
fn a_refused_message_is_a_draft_in_the_next_chapter() {
    let server = Arc::new(Server::default());
    let mut rig = rig(&server);
    let at = |at| SessionKey::new("alpha", &chapter(at));
    rig.click_label("Assistant, alpha");
    rig.settle("the assistant is open", |desk| {
        desk.active_key() == Some(&at(1))
            && (desk.tabs().active_tab())
                .is_some_and(|tab| tab.data.snapshot().status == ev_live::Status::Live)
    });
    rig.type_text("half a thought");
    server.refuses.store(true, Ordering::SeqCst);
    rig.enter(false);
    rig.settle("the send failed", |desk| {
        desk.feed()
            .is_some_and(|tab| !tab.composer.sending() && !server.sent.lock().unwrap().is_empty())
    });
    server.refuses.store(false, Ordering::SeqCst);
    server.sent.lock().unwrap().clear();
    server.moved.store(1, Ordering::SeqCst);
    rig.settle("the draft is in the next chapter", |desk| {
        desk.active_key() == Some(&at(2))
            && (desk.feed()).is_some_and(|tab| tab.composer.field.text() == "half a thought")
            && (desk.tabs().active_tab())
                .is_some_and(|tab| tab.data.snapshot().status == ev_live::Status::Live)
    });
    rig.enter(false);
    rig.settle("it goes out there", |_| {
        server
            .sent
            .lock()
            .unwrap()
            .iter()
            .any(|(key, _)| *key == at(2))
    });
}

/// One failed request does not leave the tab on the closed session.
#[test]
fn a_failed_follow_is_asked_again() {
    let server = Arc::new(Server::default());
    let mut rig = rig(&server);
    rig.click_label("Assistant, alpha");
    rest(&mut rig);
    rig.type_text("half a thought");
    server.away.store(1, Ordering::SeqCst);
    server.moved.store(1, Ordering::SeqCst);
    rig.settle("the first request failed", |_| {
        server.away.load(Ordering::SeqCst) == 0
    });
    rest(&mut rig);
    *server.title.lock().unwrap() = Some("Helper".into());
    rig.settle("the tab moved", |desk| {
        desk.active_key() == Some(&SessionKey::new("alpha", &chapter(2)))
    });
    assert_eq!(text(&mut rig), "half a thought");
}

#[test]
fn an_idle_assistant_can_roll_without_leaving_the_page() {
    let server = Arc::new(Server::default());
    server.said.store(true, Ordering::SeqCst);
    server.long.store(true, Ordering::SeqCst);
    let mut rig = rig(&server);
    let first = SessionKey::new("alpha", &chapter(1));
    rig.desk().open_session(&first);
    expect_continuous_assistant(&mut rig);
}

fn expect_continuous_assistant(rig: &mut Rig) {
    rig.settle(
        "the current composer and earlier answer share a tab",
        |desk| {
            desk.active_key() == Some(&SessionKey::new("alpha", &chapter(2)))
                && desk.feed().is_some_and(|tab| {
                    let snap = tab.snapshot();
                    !snap.closed
                        && snap.status == ev_live::Status::Live
                        && snap.rows.iter().any(|row| {
                            matches!(&*row.body, ev_live::RowBody::Text(block)
                        if &*block.text == "the answer" && block.journal_seq.is_none())
                        })
                })
        },
    );
    rig.nudge();
    assert!(rig.rect_of("Continue conversation").is_none());
    assert!(rig.rect_of("Show earlier messages").is_none());
}

#[test]
fn restoring_a_closed_assistant_without_a_draft_resumes_the_conversation() {
    let server = Arc::new(Server::default());
    server.said.store(true, Ordering::SeqCst);
    server.moved.store(1, Ordering::SeqCst);
    let mut rig = rig(&server);
    rig.desk()
        .open_session(&SessionKey::new("alpha", &chapter(1)));
    expect_continuous_assistant(&mut rig);
    rig.type_text("keep going");
    rig.enter(false);
    rig.settle("the next message goes to the live assistant", |_| {
        server
            .sent
            .lock()
            .unwrap()
            .iter()
            .any(|(key, _)| *key.id == *chapter(2))
    });
    rig.settle(
        "new live rows follow history even with repeated turn ids",
        |desk| {
            let Some(tab) = desk.feed() else { return false };
            let snap = tab.snapshot();
            let messages = snap.rows.iter().filter_map(|row| match &*row.body {
                ev_live::RowBody::Text(block) => Some(&*block.text),
                _ => None,
            });
            snap.history_len == 2
                && messages.eq(["hello", "the answer", "keep going", "next answer"])
        },
    );
}

#[test]
fn scrollback_skips_an_empty_predecessor() {
    let server = Arc::new(Server::default());
    server.said.store(true, Ordering::SeqCst);
    server.moved.store(2, Ordering::SeqCst);
    let mut rig = rig(&server);
    rig.desk()
        .open_session(&SessionKey::new("alpha", &chapter(3)));
    rig.settle(
        "the last exchange is visible through an empty journal",
        |desk| {
            desk.feed()
                .is_some_and(|tab| tab.snapshot().history_len == 2)
        },
    );
}

#[test]
fn a_blank_feed_can_reach_chat_beyond_the_automatic_history_budget() {
    let server = Arc::new(Server::default());
    server.said.store(true, Ordering::SeqCst);
    server.moved.store(10, Ordering::SeqCst);
    let mut rig = rig(&server);
    rig.desk()
        .open_session(&SessionKey::new("alpha", &chapter(11)));
    rig.until_shown("Load earlier messages");
    assert_eq!(rig.desk().feed().unwrap().snapshot().history_len, 0);
    rig.click_label("Load earlier messages");
    rig.settle("the earlier exchange is visible", |desk| {
        desk.feed()
            .is_some_and(|tab| tab.snapshot().history_len == 2)
    });
    assert!(rig.rect_of("Load earlier messages").is_none());
}

#[test]
fn another_client_can_roll_while_the_answer_is_on_screen() {
    let server = Arc::new(Server::default());
    server.said.store(true, Ordering::SeqCst);
    let mut rig = rig(&server);
    rig.click_label("Assistant, alpha");
    rig.settle("the answer is on screen", |desk| {
        (desk.tabs().active_tab()).is_some_and(|tab| !tab.data.snapshot().rows.is_empty())
    });
    server.moved.store(1, Ordering::SeqCst);
    expect_continuous_assistant(&mut rig);
    let shown = rig.desk().panes().panes()[0].tabs().len();
    assert_eq!(shown, 1, "it took the tab's place");
}

#[test]
fn a_long_title_leaves_the_state_word_on_the_sidebar() {
    let title = "Plan the migration of every billing service to the new cluster";
    let server = Arc::new(Server::default());
    *server.title.lock().unwrap() = Some(title.into());
    *server.status.lock().unwrap() = Some(ev_live::SessionStatus::Question);
    let mut rig = rig(&server);
    let row = format!("{title}, alpha, Question");
    rig.settle_frame("its row shows", |rig| rig.rect_of(&row).is_some());
    let (x, _, width, _) = rig.rect_of(&row).expect("the assistant's row");
    let (at, _, word, _) = rig.rect_of("Question").expect("its state word");
    assert!(word > 0.0, "the word has no room");
    assert!(
        at + word <= x + width,
        "the word ends at {} in a row that ends at {}",
        at + word,
        x + width
    );
}

#[test]
fn next_needing_you_goes_to_an_assistant_that_waits() {
    for status in [
        ev_live::SessionStatus::Question,
        ev_live::SessionStatus::Question,
    ] {
        let server = Arc::new(Server::default());
        *server.status.lock().unwrap() = Some(status);
        let mut rig = rig(&server);
        assert!(rig.desk().active_key().is_none());
        rig.cmd('j', ev_host::code::J);
        assert_eq!(
            rig.desk().active_key(),
            Some(&SessionKey::new("alpha", &chapter(1))),
            "{status:?}"
        );
    }
}

/// A request that failed is not the server saying it has no assistant.
#[test]
fn a_failed_capability_request_is_asked_again() {
    let server = Arc::new(Server::default());
    server.failing.store(2, Ordering::SeqCst);
    let mut rig = rig(&server);
    assert!(rig.rect_of("Assistant, alpha").is_none(), "no answer yet");
    let started = std::time::Instant::now();
    while rig.rect_of("Assistant, alpha").is_none() {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "never asked again"
        );
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(
        started.elapsed() >= std::time::Duration::from_secs(1),
        "a delay"
    );
}

/// The header's rows leave room between their fills, as the sessions' do.
#[test]
#[allow(clippy::float_cmp)] // rows on one line share an exact top
fn the_headers_rows_do_not_touch() {
    let rig = rig(&Arc::new(Server::default()));
    let at = |label: &str| rig.rect_of(label).expect("a row");
    let (_, new, _, tall) = at("New session");
    assert!(rig.rect_of("More").is_none());
    let (assistants_x, assistants, ..) = at("Assistants");
    let (_, assistant, ..) = at("Assistant, alpha");
    let (sessions_x, sessions, ..) = at("Sessions");
    assert_eq!(assistants_x, sessions_x);
    assert!(assistants - (new + tall) >= 2.0);
    assert!(assistants < assistant && assistant < sessions);
    let (_, archive, ..) = at("Archive");
    let (_, settings, ..) = at("Settings");
    assert!(archive > sessions && settings == archive);
}

#[test]
fn a_server_without_the_capability_has_no_assistant_row() {
    let server = Arc::new(Server::default());
    server.without.store(true, Ordering::SeqCst);
    let mut rig = rig(&server);
    rig.settle("the server answered", |_| {
        server.answered.load(Ordering::SeqCst) > 0
    });
    rig.pump();
    assert!(rig.rect_of("New session").is_some(), "the header shows");
    assert!(rig.rect_of("Assistant, alpha").is_none());
    assert!(rig.rect_of("Assistants").is_none());
}

#[test]
fn a_click_opens_the_assistant_and_its_row_says_it_works() {
    let server = Arc::new(Server::default());
    *server.status.lock().unwrap() = Some(ev_live::SessionStatus::Running);
    let mut rig = rig(&server);
    assert!(rig.desk().active_key().is_none());
    assert!(rig.rect_of("Working").is_some(), "its state word");
    rig.click_label("Assistant, alpha, Working");
    let key = SessionKey::new("alpha", &chapter(1));
    rig.settle("it is open", |desk| desk.active_key() == Some(&key));
}

/// An assistant never ends: neither its row nor its tab offers to
/// archive it.
#[test]
fn an_assistant_offers_no_archive() {
    let server = Arc::new(Server::default());
    let mut rig = rig(&server);
    rig.click_label("Assistant, alpha");
    rig.settle("it is open", |desk| desk.tabs().active_tab().is_some());
    rig.pump();
    let archive_buttons = rig.rects_of("Archive").len();
    for label in ["Assistant, alpha", "Assistant"] {
        for (x, y, w, h) in rig.rects_of(label) {
            rig.right_click(x + w / 2.0, y + h / 2.0);
            assert_eq!(rig.rects_of("Archive").len(), archive_buttons, "{label}");
            rig.key(
                ev_host::Key::Escape,
                ev_host::Modifiers::NONE,
                ev_host::code::ESCAPE,
            );
        }
    }
}

#[test]
fn an_assistant_with_no_messages_says_what_it_is() {
    const TITLE: &str = "Assistant on";
    let server = Arc::new(Server::default());
    let mut rig = rig(&server);
    assert!(rig.rect_of(TITLE).is_none(), "nothing is open");
    rig.click_label("Assistant, alpha");
    rig.settle("its journal is read", |desk| {
        desk.tabs()
            .active_tab()
            .is_some_and(|tab| tab.data.snapshot().status == ev_live::Status::Live)
    });
    rig.nudge();
    assert!(rig.rect_of(TITLE).is_some());
    assert!(rig.rect_of("One conversation that never ends.").is_some());
}

/// Whether the row or card at `label` has the fill of the session on screen.
fn selected(rig: &Rig, label: &str) -> bool {
    let (x, y, w, h) = rig.rect_of(label).expect("the row");
    let fill = ev_draw::color::Paint::indexed(ev_desk::theme::slots::SELECTED);
    let mut drawn = rig.script.handler().presenter().0.resolved();
    drawn.any(|(instance, _)| {
        let rect = instance.rect();
        instance.fill_paint() == fill && (rect.x, rect.y, rect.w, rect.h) == (x, y, w, h)
    })
}

/// "New session" is in no session, whichever was open before it.
#[test]
fn the_start_page_leaves_no_assistant_selected() {
    let server = Arc::new(Server::default());
    let mut rig = rig(&server);
    rig.click_label("Assistant, alpha");
    rig.settle("it is open", |desk| desk.active_key().is_some());
    rig.nudge();
    assert!(selected(&rig, "Assistant, alpha"));
    rig.click_label("New session");
    rig.nudge();
    assert!(!selected(&rig, "Assistant, alpha"));
}

/// Two tabs that both say "Assistant" say on which machine.
#[test]
fn the_tabs_of_two_assistants_say_whose_they_are() {
    // the strip is the window's first 36 points
    let named = |rig: &Rig, machine: &str| rig.rects_of(machine).iter().any(|r| r.1 < 36.0);
    let server = Arc::new(Server::default());
    let mut one = rig(&server);
    one.click_label("Assistant, alpha");
    one.settle("it is open", |desk| desk.active_key().is_some());
    one.nudge();
    assert!(!named(&one, "alpha"), "one machine needs no name");

    let server = Arc::new(Server::default());
    server.two.store(true, Ordering::SeqCst);
    let mut two = rig(&server);
    two.settle("both machines are listed", |desk| {
        desk.sidebar().snapshot().machines.len() == 2
    });
    for machine in ["alpha", "beta"] {
        two.settle_frame("its row shows", |rig| {
            rig.rect_of(&format!("Assistant, {machine}")).is_some()
        });
        two.click_label(&format!("Assistant, {machine}"));
        two.settle("it is open", |desk| {
            desk.active_key()
                .is_some_and(|key| &*key.machine == machine)
        });
    }
    two.nudge();
    assert!(named(&two, "alpha") && named(&two, "beta"));
    assert_eq!(two.rects_of("Assistants").len(), 1);
    let header = two.rect_of("Assistants").unwrap().1;
    let sessions = two.rect_of("Sessions").unwrap().1;
    for label in ["Assistant, alpha", "Assistant, beta"] {
        let y = two.rect_of(label).unwrap().1;
        assert!(header < y && y < sessions, "{label}");
    }
}

/// A session of one task is not the assistant.
#[test]
fn an_empty_session_has_no_assistants_words() {
    let server = Arc::new(Server::default());
    server.plain.store(true, Ordering::SeqCst);
    let mut rig = rig(&server);
    rig.desk()
        .open_session(&SessionKey::new("alpha", &chapter(1)));
    rig.settle("its journal is read", |desk| {
        desk.tabs()
            .active_tab()
            .is_some_and(|tab| tab.data.snapshot().status == ev_live::Status::Live)
    });
    rig.nudge();
    assert!(rig.rect_of("Assistant on").is_none());
}
