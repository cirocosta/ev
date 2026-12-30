//! The Details view: what it says of a session, how its
//! sections fold, and what its edits send.

use crate::common;
use crate::common::screen::says;

use common::{Rig, journal_titled};
use ev_draw::geom::Rect;
use ev_live::{Command, GoalCommand};
use ev_protocol::command::{ExpectGoal, ExpectTitle, TitleEdit};

/// The first node with this label whose left edge is at `from` or more.
fn node_from(rig: &Rig, label: &str, from: f32) -> Option<Rect> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        // below the toolbar and the strip: the view's own, not a tab's
        .find(|n| n.label() == label && n.rect().x >= from && n.rect().y >= 40.0)
        .map(|n| n.rect())
}

/// A rig whose Details view is on screen.
fn details(mut rig: Rig) -> Rig {
    rig.desk().show_details();
    rig.nudge();
    rig
}

fn details_bus((rig, bus): (Rig, common::Bus)) -> (Rig, common::Bus) {
    (details(rig), bus)
}

fn labelled(rig: &Rig, label: &str) -> bool {
    node_from(rig, label, 0.0).is_some()
}

fn click_at(rig: &mut Rig, rect: Rect) {
    rig.click(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
}

mod session_clipboard {
    use std::sync::{Arc, mpsc};
    use std::time::{Duration, Instant};

    use ev_desk::app::Setup;
    use ev_host::{Button, Event, Host, Modifiers, Pointer, PointerKind};
    use ev_live::{
        Batch, BoxFuture, DirectoryRoute, FileContent, FileReadError, Firehose, OpenFile,
        RequestError, SaveError, SessionKey, Source, Status,
    };
    use tokio::sync::{mpsc::Sender, oneshot};
    use tokio_util::sync::CancellationToken;

    use super::*;

    const ID: &str = "0123456789abcdef0123456789abcdef";
    const SHORT: &str = "0123456789ab";
    const COPY_ID: &str = "Copy Session ID";
    const OPEN: &str = "Open Transcript";
    const PATH: &str = "/source-storage/retained/opaque-transcript.jsonl";
    const TEXT: &str = "{\"type\":\"transcript-fixture\"}\n";
    type Capture = (SessionKey, String, Answer);
    type Answer = oneshot::Sender<Result<String, RequestError>>;

    struct Journals {
        fixture: common::Fixture,
        captures: mpsc::Sender<Capture>,
        reads: mpsc::Sender<(SessionKey, String)>,
        saves: mpsc::Sender<(SessionKey, FileContent)>,
        heads: mpsc::Sender<bool>,
        origin: DirectoryRoute,
        registration: DirectoryRoute,
    }

    // Report true when the deferred read is polled, or false when the
    // reader drops the future unused. No negative assertion races a worker.
    struct HeadProbe(Option<mpsc::Sender<bool>>);

    impl Drop for HeadProbe {
        fn drop(&mut self) {
            if let Some(send) = self.0.take() {
                let _ = send.send(false);
            }
        }
    }

    impl Source for Journals {
        fn follow(
            &self,
            session: SessionKey,
            after: u64,
            cancel: CancellationToken,
            out: Sender<Batch>,
        ) -> BoxFuture<'static, ()> {
            let (send, mut recv) = tokio::sync::mpsc::channel::<Batch>(8);
            let follow = self.fixture.follow(session, after, cancel, send);
            let route = Arc::new(self.origin.clone());
            Box::pin(async move {
                tokio::pin!(follow);
                loop {
                    tokio::select! {
                        () = &mut follow => break,
                        batch = recv.recv() => {
                            let Some(mut batch) = batch else { break };
                            for signal in &mut batch.signals {
                                if matches!(signal, ev_live::Signal::FollowOrigin(_)) {
                                    *signal = ev_live::Signal::FollowOrigin(Arc::clone(&route));
                                }
                            }
                            if out.send(batch).await.is_err() { break }
                        }
                    }
                }
            })
        }

        fn watch(
            &self,
            cancel: CancellationToken,
            out: Sender<ev_live::DirectoryUpdate>,
        ) -> BoxFuture<'static, ()> {
            self.fixture.watch(cancel, out)
        }

        fn registered_route(&self, machine: &str) -> Option<DirectoryRoute> {
            (machine == "alpha").then(|| self.registration.clone())
        }

        fn transcript_route(
            &self,
            machine: &str,
            origin: &DirectoryRoute,
        ) -> Option<DirectoryRoute> {
            if origin != &self.origin || !origin.is_current() {
                return None;
            }
            self.registered_route(machine)
                .filter(DirectoryRoute::is_current)
        }

        fn read_file(
            &self,
            session: SessionKey,
            path: String,
        ) -> BoxFuture<'static, Result<FileContent, FileReadError>> {
            let _ = self.reads.send((session, path.clone()));
            Box::pin(async move {
                Ok(FileContent {
                    path,
                    content: "{\"type\":\"event\"}\n".into(),
                    version: "v1".into(),
                    git_head: None,
                })
            })
        }

        fn open_file(&self, session: SessionKey, path: String) -> BoxFuture<'static, OpenFile> {
            let read = self.read_file(session, path);
            let mut probe = HeadProbe(Some(self.heads.clone()));
            let head: ev_live::DeferredHead = Box::pin(async move {
                if let Some(send) = probe.0.take() {
                    let _ = send.send(true);
                }
                Some("ordinary HEAD".into())
            });
            Box::pin(async move { read.await.map(|file| (file, Some(head))) })
        }

        fn save_file(
            &self,
            session: SessionKey,
            file: FileContent,
        ) -> BoxFuture<'static, Result<FileContent, SaveError>> {
            let _ = self.saves.send((session, file.clone()));
            Box::pin(async move { Ok(file) })
        }

        fn transcript(
            &self,
            session: SessionKey,
            expected: String,
            route: DirectoryRoute,
        ) -> BoxFuture<'static, Result<String, RequestError>> {
            assert_eq!(route, self.registration);
            let (send, recv) = oneshot::channel();
            self.captures.send((session, expected, send)).unwrap();
            Box::pin(async {
                recv.await
                    .unwrap_or_else(|_| Err(RequestError::new("test ended")))
            })
        }
    }

    struct Files {
        bus: common::Bus,
        captures: mpsc::Receiver<Capture>,
        reads: mpsc::Receiver<(SessionKey, String)>,
        saves: mpsc::Receiver<(SessionKey, FileContent)>,
        heads: mpsc::Receiver<bool>,
        retire: Box<dyn Fn()>,
    }

    fn file_rig() -> (Rig, Files) {
        let fixture = common::Fixture::parse(&journal_titled("A session", &[("hi", "hello")]));
        let bus = fixture.bus();
        let (captures, capture_rx) = mpsc::channel();
        let (reads, read) = mpsc::channel();
        let (saves, save_rx) = mpsc::channel();
        let (heads, head) = mpsc::channel();
        let (origin, _) = DirectoryRoute::staged();
        let (registration, retire) = DirectoryRoute::staged();
        let mut setup = Setup::new(Arc::new(Journals {
            fixture,
            captures,
            reads,
            saves,
            heads,
            origin,
            registration,
        }));
        setup.open = vec![SessionKey::new("alpha", ID)];
        let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(common::calm())));
        rig.settle("the session is live", |desk| {
            desk.feed()
                .is_some_and(|feed| feed.snapshot().status == Status::Live)
        });
        (
            details(rig),
            Files {
                bus,
                captures: capture_rx,
                reads: read,
                saves: save_rx,
                heads: head,
                retire: Box::new(retire),
            },
        )
    }

    fn right_click(rig: &mut Rig, label: &str) {
        let at = rig.center_of(label).expect("the chip");
        let (x, y) = (at.x, at.y);
        rig.send(Event::Pointer(Pointer::new(PointerKind::Moved, (x, y))));
        rig.pump();
        for kind in [PointerKind::Down, PointerKind::Up] {
            rig.send(Event::Pointer(Pointer {
                kind,
                position: (x, y),
                button: Some(Button::Right),
                clicks: 1,
                modifiers: Modifiers::NONE,
                time: ev_host::Time::default(),
            }));
            rig.pump();
        }
    }

    #[test]
    fn the_session_menu_opens_the_transcript() {
        let (mut rig, files) = file_rig();
        let session = SessionKey::new("alpha", ID);
        // An ordinary editable tab of the identical path must not be reused.
        rig.desk().open_file(PATH, 0);
        rig.settle("ordinary editor loaded", |desk| {
            desk.views()
                .shown_file()
                .is_some_and(|tab| tab.host.phase() == &ev_desk::document::Phase::Ready)
        });
        let ordinary = rig.desk().views().shown_file().unwrap().serial;
        assert_eq!(
            files.reads.try_recv().unwrap(),
            (session.clone(), PATH.into())
        );
        assert!(
            files.heads.recv_timeout(Duration::from_secs(5)).unwrap(),
            "the ordinary editor uses its deferred Git baseline"
        );
        rig.desk().show_details();
        rig.nudge();
        right_click(&mut rig, SHORT);
        rig.click_label(OPEN);
        let (key, expected, answer) = files.captures.try_recv().expect("guarded capture");
        assert_eq!(key, session);
        assert_eq!(expected, "fixture-life");
        rig.script.host_mut().clipboard = Some("other app".into());
        answer.send(Ok(TEXT.into())).unwrap();
        rig.settle("transcript editor loaded", |desk| {
            desk.views().shown_file().is_some_and(|tab| {
                tab.serial != ordinary && tab.host.phase() == &ev_desk::document::Phase::Ready
            })
        });
        assert!(files.reads.try_recv().is_err());
        assert!(files.heads.try_recv().is_err());
        let file = rig.desk().views().shown_file().unwrap();
        assert!(file.host.editor().document().read_only());
        let text = file.host.editor().text();
        assert_eq!(text, TEXT);
        rig.key(ev_host::Key::char('i'), Modifiers::NONE, ev_host::code::I);
        rig.key(ev_host::Key::char('x'), Modifiers::NONE, ev_host::code::X);
        rig.cmd('s', ev_host::code::S);
        let file = rig.desk().views().shown_file().unwrap();
        assert_eq!(file.host.editor().text(), text);
        assert!(!file.dirty());
        assert!(!file.host.saving());
        assert!(files.saves.try_recv().is_err());
        assert_eq!(rig.script.host().clipboard_writes(), 0);
        assert_eq!(rig.script.host().clipboard.as_deref(), Some("other app"));
        rig.desk().show_file(ordinary);
        assert!(
            !rig.desk()
                .views()
                .shown_file()
                .unwrap()
                .host
                .editor()
                .document()
                .read_only()
        );
    }

    #[test]
    fn client_source_opens_transcript_with_distinct_route_stamps() {
        use crate::fake_server::{self, FakeServer};
        use ev_live::{ClientConfig, ClientSource};

        let server = FakeServer::start("alpha");
        server.set_sessions(&[fake_server::session(
            ID,
            "A session",
            "idle",
            "2026-10-18T10:00:03Z",
        )]);
        let journal = journal_titled("A session", &[("hi", "hello")]);
        server.set_journal(ID, journal.lines().map(str::to_owned).collect());
        let path = format!("/v1/sessions/{ID}/incarnations/fixture-life/transcript");
        let capture = serde_json::json!({"type": "transcript-fixture"});
        server.set_route("GET", &path, 200, capture.clone());

        let config = ClientConfig::new("desk-transcript-test").socket(server.path());
        let mut setup = Setup::new(Arc::new(ClientSource::new(config)));
        setup.open = vec![SessionKey::new("alpha", ID)];
        let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(common::calm())));
        rig.ready();
        let registration = rig.desk().hub().registered_route("alpha").unwrap();
        let snap = rig.desk().feed().unwrap().snapshot();
        let (incarnation, origin) = snap.transcript_owner().unwrap();
        assert_eq!(incarnation, "fixture-life");
        assert_ne!(origin, &registration);
        assert!(origin.is_current() && registration.is_current());

        let mut rig = details(rig);
        right_click(&mut rig, SHORT);
        rig.click_label(OPEN);
        rig.settle("guarded ClientSource transcript editor", |desk| {
            desk.views()
                .shown_file()
                .is_some_and(|tab| tab.host.phase() == &ev_desk::document::Phase::Ready)
        });
        let file = rig.desk().views().shown_file().unwrap();
        assert!(file.host.editor().document().read_only());
        assert_eq!(file.host.editor().text(), capture.to_string());
        assert_eq!(server.seen_where("GET", &path).len(), 1);
        assert!(
            server
                .seen_where("GET", &format!("/v1/sessions/{ID}/file"))
                .is_empty()
        );
    }

    fn deliver_transcript(rig: &mut Rig, answer: Answer) {
        deliver_transcript_result(rig, answer, Ok(TEXT.into()));
    }

    fn deliver_transcript_result(
        rig: &mut Rig,
        answer: Answer,
        result: Result<String, RequestError>,
    ) {
        use ev_desk::wiring::Mail;

        answer.send(result).unwrap();
        let inbox = rig.desk().inbox().clone();
        let start = Instant::now();
        let reply = loop {
            if let Some(mail) = inbox.pop() {
                assert!(matches!(&mail, Mail::TranscriptRead(_)));
                break mail;
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "no transcript reply"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        inbox.push(reply, &rig.script.host().waker());
        rig.nudge();
    }

    #[test]
    fn transcript_open_keeps_a_home_draft_in_another_pane() {
        use ev_desk::chrome::composer::Aim;
        use ev_desk::keys::{Action, PaneAction};

        let (mut rig, files) = file_rig();
        rig.resize(1800.0, 700.0);
        rig.desk().run(Action::Pane(PaneAction::Merge));
        rig.nudge();
        let left = rig.desk().panes().command();
        rig.desk()
            .open_session_beside(left, &SessionKey::new("alpha", "neighbor"));
        rig.nudge();
        let right = rig.desk().panes().command();
        assert_ne!(left, right);
        rig.desk().run(Action::NewSession);
        rig.nudge();
        rig.type_text("/plan fix the build");
        assert_eq!(rig.desk().start_aim(), Some(Aim::Plan));
        let home = rig.desk().panes().pane(right).unwrap().selected().unwrap();
        rig.desk().run(Action::Pane(PaneAction::Previous));
        rig.nudge();
        assert_eq!(rig.desk().panes().command(), left);
        right_click(&mut rig, SHORT);
        rig.click_label(OPEN);
        let (_, _, answer) = files.captures.try_recv().expect("transcript read");
        deliver_transcript(&mut rig, answer);
        rig.settle("transcript loaded", |desk| {
            desk.views()
                .shown_file()
                .is_some_and(|tab| tab.host.phase() == &ev_desk::document::Phase::Ready)
        });

        // its records are read, not edited: the text is a click away
        rig.click_label("Source");
        rig.click_label("Preview");
        assert!(rig.center_of("Source").is_some());
        assert!(rig.center_of("Edit").is_none());

        assert_eq!(rig.desk().panes().command(), left);
        assert_eq!(
            rig.desk().panes().pane(right).unwrap().selected(),
            Some(home)
        );
        rig.desk().run(Action::Pane(PaneAction::Next));
        rig.nudge();
        assert_eq!(rig.desk().start_message(), Some("fix the build"));
        assert_eq!(rig.desk().start_aim(), Some(Aim::Plan));
    }

    #[test]
    fn transcript_reply_does_not_take_command_focus_from_another_pane() {
        use ev_desk::keys::{Action, PaneAction};
        use ev_desk::panes::Resource;

        let (mut rig, files) = file_rig();
        let session = SessionKey::new("alpha", ID);
        let neighbor = SessionKey::new("alpha", "neighbor");
        rig.resize(1800.0, 700.0);
        rig.desk().run(Action::Pane(PaneAction::Merge));
        rig.nudge();
        let left = rig.desk().panes().command();
        let details = Resource::View(rig.desk().views().find_details(&session).unwrap());
        rig.desk().open_session_beside(left, &neighbor);
        rig.nudge();
        let right = rig.desk().panes().command();
        assert_ne!(left, right);
        rig.desk().run(Action::Pane(PaneAction::Previous));
        rig.nudge();
        assert_eq!(rig.desk().panes().command(), left);
        right_click(&mut rig, SHORT);
        rig.click_label(OPEN);
        let (key, _, answer) = files.captures.try_recv().expect("held transcript read");
        assert_eq!(key, session);

        rig.desk().run(Action::Pane(PaneAction::Next));
        rig.nudge();
        assert_eq!(rig.desk().panes().command(), right);
        assert_eq!(
            rig.desk().panes().pane(left).unwrap().selected(),
            Some(details)
        );
        assert_eq!(rig.desk().active_key(), Some(&neighbor));
        deliver_transcript(&mut rig, answer);

        assert_eq!(
            rig.desk().panes().command(),
            right,
            "the reply stole command focus"
        );
        assert_eq!(rig.desk().active_key(), Some(&neighbor));
        assert_eq!(
            rig.desk().panes().pane(left).unwrap().selected(),
            Some(details)
        );
        assert!(files.reads.try_recv().is_err());
    }

    #[test]
    fn transcript_reply_does_not_open_after_details_is_replaced() {
        let (mut rig, files) = file_rig();
        right_click(&mut rig, SHORT);
        rig.click_label(OPEN);
        let (_, _, answer) = files.captures.try_recv().unwrap();
        let serial = rig
            .desk()
            .views()
            .find_details(&SessionKey::new("alpha", ID))
            .unwrap();
        rig.desk().close_view(serial);
        rig.desk().show_details();
        rig.nudge();
        deliver_transcript(&mut rig, answer);
        assert!(rig.desk().views().shown_file().is_none());
        assert!(files.reads.try_recv().is_err());
    }

    #[test]
    fn transcript_reply_does_not_open_after_its_route_retires() {
        let (mut rig, files) = file_rig();
        right_click(&mut rig, SHORT);
        rig.click_label(OPEN);
        let (_, _, answer) = files.captures.try_recv().unwrap();
        (files.retire)();
        deliver_transcript(&mut rig, answer);
        assert!(rig.desk().views().shown_file().is_none());
        assert!(files.reads.try_recv().is_err());
    }

    #[test]
    fn a_new_open_supersedes_an_older_transcript_reply() {
        let (mut rig, files) = file_rig();
        right_click(&mut rig, SHORT);
        rig.click_label(OPEN);
        let (_, _, older) = files.captures.try_recv().unwrap();
        right_click(&mut rig, SHORT);
        rig.click_label(OPEN);
        let (_, _, newer) = files.captures.try_recv().unwrap();
        deliver_transcript(&mut rig, older);
        assert!(rig.desk().views().shown_file().is_none());
        assert!(files.reads.try_recv().is_err());
        deliver_transcript(&mut rig, newer);
        assert!(rig.desk().views().shown_file().is_some());
        assert!(files.reads.try_recv().is_err());
    }

    // Publish a replacement on the same route without advancing the painted frame.
    fn replace_owner_before_paint(rig: &mut Rig, files: &Files) {
        let mut later = files.bus.later.lock().unwrap();
        later.push(ev_live::Signal::Reset);
        later.extend(common::started_session(ID, "replacement-life").signals);
        drop(later);
        let slot = rig.desk().feed().unwrap().slot().clone();
        let start = Instant::now();
        while slot
            .load()
            .transcript_owner()
            .is_none_or(|(token, _)| token != "replacement-life")
        {
            assert!(start.elapsed() < Duration::from_secs(5), "no replacement");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn transcript_click_does_not_rebind_before_repaint() {
        let (mut rig, files) = file_rig();
        right_click(&mut rig, SHORT);
        let at = rig.center_of(OPEN).unwrap();
        for kind in [PointerKind::Moved, PointerKind::Down, PointerKind::Up] {
            rig.send(Event::Pointer(
                Pointer::new(kind, (at.x, at.y)).with_button(Button::Left),
            ));
        }
        let held = rig.frames();
        replace_owner_before_paint(&mut rig, &files);
        assert_eq!(rig.frames(), held);
        rig.pump();
        assert!(
            files.captures.try_recv().is_err(),
            "stale click issued a capture"
        );
        assert!(rig.desk().views().shown_file().is_none());
    }

    #[test]
    fn successful_transcript_reply_does_not_open_for_a_replacement() {
        let (mut rig, files) = file_rig();
        right_click(&mut rig, SHORT);
        rig.click_label(OPEN);
        let (_, expected, answer) = files.captures.try_recv().expect("held capture");
        assert_eq!(expected, "fixture-life");
        replace_owner_before_paint(&mut rig, &files);
        deliver_transcript(&mut rig, answer);
        assert!(
            rig.desk().views().shown_file().is_none(),
            "stale success opened a tab"
        );
    }

    #[test]
    fn open_transcript_does_not_open_a_replacement_session() {
        let (mut rig, files) = file_rig();
        right_click(&mut rig, SHORT);
        rig.click_label(OPEN);
        let (key, expected, answer) = files.captures.try_recv().unwrap();
        assert_eq!(key, SessionKey::new("alpha", ID));
        assert_eq!(expected, "fixture-life");

        let mut later = files.bus.later.lock().unwrap();
        later.push(ev_live::Signal::Reset);
        later.extend(common::started_session(ID, "replacement-life").signals);
        drop(later);
        rig.settle("replacement on the same route", |desk| {
            desk.feed().is_some_and(|feed| {
                feed.snapshot()
                    .transcript_owner()
                    .is_some_and(|(token, _)| token == "replacement-life")
            })
        });
        deliver_transcript_result(
            &mut rig,
            answer,
            Err(RequestError::new("session incarnation mismatch")),
        );
        assert!(rig.desk().views().shown_file().is_none());
        assert!(files.captures.try_recv().is_err());
        assert!(files.reads.try_recv().is_err());
    }

    #[test]
    fn primary_click_copies_the_full_id() {
        let (mut rig, _) = file_rig();
        rig.click_label(SHORT);
        assert_eq!(rig.script.host().clipboard.as_deref(), Some(ID));
    }

    #[test]
    fn right_click_offers_only_immediate_copy_and_guarded_open() {
        let (mut rig, _) = file_rig();
        right_click(&mut rig, SHORT);
        assert!(rig.center_of(COPY_ID).is_some());
        assert!(rig.center_of(OPEN).is_some());
        assert!(rig.center_of("Copy Transcript Path").is_none());
        assert_eq!(rig.script.host().clipboard_writes(), 0);
        rig.click_label(COPY_ID);
        assert_eq!(rig.script.host().clipboard.as_deref(), Some(ID));
        assert!(rig.center_of(COPY_ID).is_none());
    }

    #[test]
    fn menus_close_on_escape_and_follow_the_right_clicked_pane() {
        use ev_desk::keys::{Action, PaneAction};

        const OTHER: &str = "abcdef9876543210abcdef9876543210";
        const OTHER_SHORT: &str = "abcdef987654";
        let (mut rig, _) = file_rig();
        rig.resize(1800.0, 700.0);
        rig.desk().run(Action::Pane(PaneAction::Merge));
        rig.nudge();
        let left = rig.desk().panes().command();
        rig.desk()
            .open_session_beside(left, &SessionKey::new("alpha", OTHER));
        // what it loads grows its details, which would move its chip
        rig.settle("the neighbor is live", |desk| {
            desk.feed().is_some_and(|feed| {
                &*feed.key().id == OTHER && feed.snapshot().status == Status::Live
            })
        });
        let mut rig = details(rig);

        right_click(&mut rig, SHORT);
        assert!(rig.center_of(COPY_ID).is_some());
        rig.key(ev_host::Key::Escape, Modifiers::NONE, ev_host::code::ESCAPE);
        assert!(rig.center_of(COPY_ID).is_none());
        assert_eq!(rig.script.host().clipboard_writes(), 0);

        right_click(&mut rig, SHORT);
        let other = rig.center_of(OTHER_SHORT).expect("neighbor chip");
        rig.click(other.x, other.y);
        assert!(rig.center_of(COPY_ID).is_none());
        assert_eq!(rig.script.host().clipboard.as_deref(), Some(OTHER));

        right_click(&mut rig, SHORT);
        right_click(&mut rig, OTHER_SHORT);
        let geometry = rig.script.handler().geometry();
        assert_eq!(
            (0..geometry.len())
                .filter_map(|i| geometry.node(i))
                .filter(|node| node.label() == COPY_ID && node.role() == ev_ui::Role::MenuItem)
                .count(),
            1,
        );
        rig.click_label(COPY_ID);
        assert_eq!(rig.script.host().clipboard.as_deref(), Some(OTHER));
        assert_eq!(rig.script.host().clipboard_writes(), 2);
    }
}

#[test]
fn the_facts_say_where_the_session_stands() {
    let rig = details(Rig::with_journal(&journal_titled(
        "A named session",
        &[("hi", "hello")],
    )));
    for label in [
        "Automatic",
        "Instructions",
        "Inspect transcript and context",
    ] {
        assert!(labelled(&rig, label), "{label}");
    }
    // a finished turn says since when it rests
    let geometry = rig.script.handler().geometry();
    let has_idle = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .any(|n| n.label() == "Idle");
    assert!(has_idle, "the state's word");
    // folded by default: the sections the old inspector starts closed
    assert!(!labelled(&rig, "Skills"), "no catalog, no section");
}

#[test]
fn a_section_header_folds_and_opens_its_body() {
    let mut rig = details(Rig::with_journal(&journal_titled(
        "A named session",
        &[("hi", "hello")],
    )));
    let body = "Inspect transcript and context";
    assert!(labelled(&rig, body), "Instructions starts open");
    let header = node_from(&rig, "Instructions", 272.0).expect("the header");
    click_at(&mut rig, header);
    assert!(!labelled(&rig, body), "folded");
    let header = node_from(&rig, "Instructions", 272.0).expect("the header");
    click_at(&mut rig, header);
    assert!(labelled(&rig, body), "open again");
}

#[test]
fn editing_the_title_sends_it_and_escape_cancels() {
    let (mut rig, bus) = details_bus(Rig::with_bus(&journal_titled(
        "A named session",
        &[("hi", "hello")],
    )));
    let title = node_from(&rig, "hi", 272.0)
        .expect("the title in the panel: the first prompt names a session no one named");
    click_at(&mut rig, title);
    assert!(labelled(&rig, HINT), "the editor is open");
    rig.key(
        ev_host::Key::Escape,
        ev_host::Modifiers::NONE,
        ev_host::code::ESCAPE,
    );
    assert!(!labelled(&rig, HINT));
    assert!(bus.sent().is_empty(), "nothing was sent");
    let title = node_from(&rig, "hi", 272.0).expect("the title");
    click_at(&mut rig, title);
    rig.cmd('a', ev_host::code::A);
    rig.type_text("Renamed");
    rig.enter(false);
    rig.settle("the title write reached the source", |_| {
        !bus.sent().is_empty()
    });
    let meta = bus
        .sent()
        .into_iter()
        .find(|c| matches!(c, Command::SetMeta { .. }));
    assert!(
        matches!(
            &meta,
            Some(Command::SetMeta { title: Some(t), description: None, expect_title: Some(ExpectTitle { title: None }) }) if t == "Renamed"
        ),
        "{meta:?}"
    );
}

#[test]
fn set_a_goal_opens_the_description_editor() {
    let mut rig = details(Rig::with_journal(&journal_titled(
        "A named session",
        &[("hi", "hello")],
    )));
    let set = node_from(&rig, "Set a goal", 272.0).expect("the button");
    click_at(&mut rig, set);
    assert!(labelled(&rig, "What is this session for?"));
}

#[test]
fn a_goal_set_meanwhile_leaves_the_description_editor_in_reach() {
    let journal = journal_titled("A named session", &[("hi", "hello")]);
    let (mut rig, bus) = details_bus(Rig::with_bus(&journal));
    let seq = journal.lines().count() + 1;
    let set = node_from(&rig, "Set a goal", 272.0).expect("the button");
    click_at(&mut rig, set);
    rig.type_text("Half a sentence");
    bus.append(&format!(r#"{{"seq":{seq},"time":"2026-10-18T10:00:06Z","type":"goal","goal":{{"id":"g","action":"set","objective":"Another goal"}}}}"#));
    rig.settle("the goal", |desk| {
        desk.feed().is_some_and(|f| f.facts().facts.goal.is_some())
    });
    rig.pump();
    assert!(labelled(&rig, "What is this session for?"));
    escape(&mut rig);
    rig.pump();
    assert!(labelled(&rig, "Another goal"));
}

const HINT: &str = ev_desk::chrome::details::HINT;

fn session() -> ev_live::SessionKey {
    ev_live::SessionKey::new("alpha", "fixture")
}

fn escape(rig: &mut Rig) {
    rig.key(
        ev_host::Key::Escape,
        ev_host::Modifiers::NONE,
        ev_host::code::ESCAPE,
    );
}

/// Opens the title's editor and replaces its text with `text`.
fn retitle(rig: &mut Rig, text: &str) {
    let title = node_from(rig, "hi", 272.0).expect("the title in the panel");
    click_at(rig, title);
    rig.cmd('a', ev_host::code::A);
    rig.type_text(text);
}

/// Waits, with the commands released, until the hub settled every
/// command of the session and the window acted on the outcomes.
fn settled(rig: &mut Rig) {
    let requests = rig.desk().hub().requests();
    let started = std::time::Instant::now();
    while requests.load().pending(&session()) > 0 {
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    rig.settle("the window read the outcomes", |_| {
        requests
            .load()
            .session(&session())
            .is_none_or(|s| s.outcomes.is_empty())
    });
    rig.pump();
}

/// Pumps until a node says `text`.
fn wait_for_text(rig: &mut Rig, text: &str) {
    let started = std::time::Instant::now();
    while !says(rig, text) {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "never said: {text}"
        );
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn metas(bus: &common::Bus) -> Vec<String> {
    bus.sent()
        .into_iter()
        .filter_map(|c| match c {
            Command::SetMeta { title, .. } => title,
            _ => None,
        })
        .collect()
}

fn session_with_title() -> String {
    journal_titled("A named session", &[("hi", "hello")])
}

#[test]
fn slash_rename_opens_the_title_editor_and_returns_to_the_composer() {
    let (mut rig, bus) = Rig::with_bus(&session_with_title());
    rig.type_text("/rename Project draft");
    rig.enter(false);
    assert!(labelled(&rig, "Name this session"));
    assert!(bus.sent().is_empty(), "only the title editor opened");

    rig.enter(false);
    rig.settle("the title request arrives", |_| {
        metas(&bus) == ["Project draft"]
    });
    let started = std::time::Instant::now();
    while labelled(&rig, "Name this session") {
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        settled(&mut rig);
    }
    assert_eq!(bus.sent().len(), 1, "rename sent only the title request");

    rig.type_text("next draft");
    assert_eq!(
        rig.script
            .window(rig.window)
            .and_then(|window| window.text_input())
            .map(|input| input.text.as_str()),
        Some("next draft")
    );
}

#[test]
fn a_second_slash_rename_reaches_the_open_editor_or_stays_in_the_box() {
    for edited in [false, true] {
        let (mut rig, bus) = Rig::with_bus(&session_with_title());
        rig.type_text("/rename First name");
        rig.enter(false);
        if edited {
            rig.type_text("!");
        }
        let (one, digit) = common::digit(1);
        rig.cmd(one, digit);
        rig.nudge();
        rig.type_text("/rename Second name");
        rig.enter(false);
        assert!(labelled(&rig, "Name this session"));
        let kept = if edited { "/rename Second name" } else { "" };
        assert_eq!(rig.composer_text(), kept);
        rig.enter(false);
        rig.settle("the title request arrives", |_| !metas(&bus).is_empty());
        let saved = if edited { "First name!" } else { "Second name" };
        assert_eq!(metas(&bus), [saved]);
    }
}

#[test]
fn a_batched_rename_never_submits_as_chat() {
    use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, TextEvent, Time, code};

    for (before, typed, paste, modifier) in [
        ("", "/rename Private title", false, Modifiers::NONE),
        ("/", "rename Private title", false, Modifiers::NONE),
        ("", "/rename Private title", false, Modifiers::META),
        ("/", "rename Private title", true, Modifiers::NONE),
    ] {
        let (mut rig, bus) = Rig::with_bus(&session_with_title());
        if !before.is_empty() {
            rig.type_text(before);
        }
        if paste {
            rig.script.host_mut().clipboard = Some(typed.into());
            rig.send(Event::Key(
                KeyEvent::new(KeyState::Down, Key::char('v'))
                    .with_modifiers(Modifiers::META)
                    .with_code(code::V),
            ));
        } else {
            rig.send(Event::Text(
                TextEvent::Commit(typed.into()),
                Time::default(),
            ));
        }
        rig.send(Event::Key(
            KeyEvent::new(KeyState::Down, Key::Enter)
                .with_modifiers(modifier)
                .with_code(code::RETURN),
        ));
        rig.send(Event::Text(
            TextEvent::Commit("resume draft".into()),
            Time::default(),
        ));
        rig.pump();
        assert!(
            labelled(&rig, "Name this session"),
            "before: {before:?}, paste: {paste}, modifier: {modifier:?}"
        );
        assert_eq!(bus.sent(), [] as [Command; 0]);
        assert_eq!(
            rig.script
                .window(rig.window)
                .and_then(|window| window.text_input())
                .map(|input| input.text.as_str()),
            Some("Private title")
        );
        rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
        assert_eq!(
            rig.script
                .window(rig.window)
                .and_then(|window| window.text_input())
                .map(|input| input.text.as_str()),
            Some("resume draft")
        );
        assert_eq!(bus.sent(), [] as [Command; 0]);
    }

    let (mut rig, bus) = Rig::with_bus(&session_with_title());
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::Enter).with_code(code::RETURN),
    ));
    rig.send(Event::Text(
        TextEvent::Commit("/rename Later title".into()),
        Time::default(),
    ));
    rig.pump();
    assert!(!labelled(&rig, "Name this session"));
    assert_eq!(bus.sent(), [] as [Command; 0]);
    assert_eq!(
        rig.script
            .window(rig.window)
            .and_then(|window| window.text_input())
            .map(|input| input.text.as_str()),
        Some("/rename Later title")
    );
}

#[test]
fn composer_pastes_read_their_host_samples_across_panes() {
    use ev_desk::keys::{Action, PaneAction};
    use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, code};

    for copy_first in [false, true] {
        let journal = journal_titled("Clipboard", &[("hi", "hello")]);
        let neighbor = ev_live::SessionKey::new("alpha", "neighbor");
        let (mut rig, _) = Rig::with_children(&journal, "", &[("neighbor", &journal)]);
        rig.resize(1800.0, 700.0);
        rig.desk().open_details_view();
        rig.desk().run(Action::Pane(PaneAction::Merge));
        rig.nudge();
        let left = rig.desk().panes().command();
        rig.desk().open_session_beside(left, &neighbor);
        rig.nudge();
        rig.settle("the two panes are live", |desk| {
            desk.feed()
                .is_some_and(|feed| feed.snapshot().status == ev_live::Status::Live)
        });
        let directory = rig
            .center_of("Copy the session directory")
            .expect("Details");
        let composer = rig
            .center_of("Send a message, or / for commands")
            .expect("composer");
        assert!(directory.x < composer.x, "Details is declared first");
        rig.click(composer.x, composer.y);
        let click = |rig: &mut Rig, point: ev_draw::geom::Point| {
            for kind in [PointerKind::Down, PointerKind::Up] {
                rig.send(Event::Pointer(Pointer::new(kind, (point.x, point.y))));
            }
        };
        if copy_first {
            click(&mut rig, directory);
            click(&mut rig, composer);
        }
        for sample in ["first ", "second"] {
            rig.script.host_mut().clipboard = Some(sample.into());
            rig.send(Event::Key(
                KeyEvent::new(KeyState::Down, Key::char('v'))
                    .with_modifiers(Modifiers::META)
                    .with_code(code::V),
            ));
        }
        if !copy_first {
            click(&mut rig, directory);
            click(&mut rig, composer);
        }
        rig.pump();
        assert_eq!(
            rig.desk().feed().expect("neighbor").composer.field.text(),
            "first second",
        );
        assert_eq!(rig.script.host().clipboard.as_deref(), Some("/w"));
    }
}

#[test]
fn a_rename_reply_keeps_typing_queued_for_its_pane() {
    use ev_desk::keys::{Action, PaneAction};

    let journal = session_with_title();
    let neighbor = ev_live::SessionKey::new("alpha", "neighbor");
    let (mut rig, bus) = Rig::with_children(&journal, "", &[("neighbor", &journal)]);
    rig.desk().open_details_view();
    // keep the first session's Details and conversation in the left pane
    rig.desk().run(Action::Pane(PaneAction::Merge));
    rig.nudge();
    let left = rig.desk().panes().command();
    rig.desk().open_session_beside(left, &neighbor);
    rig.nudge();
    rig.settle("the neighbor is live", |desk| {
        desk.feed()
            .is_some_and(|feed| feed.snapshot().status == ev_live::Status::Live)
    });
    rig.type_text("/rename Project draft");
    rig.enter(false);
    assert!(labelled(&rig, "Name this session"));
    bus.hold(true);
    rig.enter(false);
    bus.await_entered(1);

    let requests = rig.desk().hub().requests();
    bus.hold(false);
    let began = std::time::Instant::now();
    while requests.load().pending(&neighbor) > 0 {
        assert!(began.elapsed() < std::time::Duration::from_secs(20));
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    // the result and the new text wait in the same frame
    rig.type_text("!");
    assert!(labelled(&rig, "Name this session"));
    assert_eq!(
        rig.script
            .window(rig.window)
            .and_then(|window| window.text_input())
            .map(|input| input.text.as_str()),
        Some("Project draft!")
    );

    bus.hold(true);
    bus.refuse("title was refused");
    rig.enter(false);
    bus.await_entered(2);
    rig.desk().activate_tab(0);
    rig.nudge();
    bus.hold(false);
    wait_for_text(&mut rig, "Could not save: title was refused");
    rig.type_text("different draft");
    assert_eq!(
        rig.script
            .window(rig.window)
            .and_then(|window| window.text_input())
            .map(|input| input.text.as_str()),
        Some("different draft")
    );
}

#[test]
fn an_old_save_that_is_accepted_does_not_close_the_newer_edit() {
    let (mut rig, bus) = details_bus(Rig::with_bus(&session_with_title()));
    bus.hold(true);
    retitle(&mut rig, "A");
    rig.enter(false);
    assert!(labelled(&rig, "Saving"), "the save is out");
    escape(&mut rig);
    assert!(!labelled(&rig, HINT), "Esc closed the editor");
    retitle(&mut rig, "B");
    bus.hold(false);
    rig.settle("A reached the server", |_| metas(&bus) == ["A"]);
    settled(&mut rig);
    assert!(labelled(&rig, HINT), "the editor of B is still open");
    // with its draft, which saves
    rig.enter(false);
    rig.settle("B arrives", |_| metas(&bus) == ["A", "B"]);
}

#[test]
fn an_old_save_that_fails_puts_no_error_on_the_newer_edit() {
    let (mut rig, bus) = details_bus(Rig::with_bus(&session_with_title()));
    bus.hold(true);
    bus.refuse("the server is down");
    retitle(&mut rig, "A");
    rig.enter(false);
    assert!(labelled(&rig, "Saving"));
    escape(&mut rig);
    retitle(&mut rig, "B");
    bus.hold(false);
    rig.settle("A reached the server", |_| metas(&bus) == ["A"]);
    settled(&mut rig);
    assert!(labelled(&rig, HINT), "the editor of B is open");
    assert!(
        !labelled(&rig, "Could not save: the server is down"),
        "the failure belongs to A"
    );
    // the reader still hears that A did not save
    assert!(
        says(&rig, "Could not save \u{201c}A\u{201d}: the server is down"),
        "a note names the save that failed"
    );
}

#[test]
fn text_typed_while_a_save_is_out_survives_its_acceptance() {
    let journal = session_with_title();
    let (mut rig, bus) = details_bus(Rig::with_bus(&journal));
    let title = ev_protocol::Edited {
        text: "A".into(),
        client: "viewer".into(),
        time: None,
    };
    bus.title_receipt(TitleEdit {
        seq: u64::try_from(journal.lines().count()).unwrap() + 1,
        title: Some(title.clone()),
    });
    bus.hold(true);
    retitle(&mut rig, "A");
    rig.enter(false);
    assert!(labelled(&rig, "Saving"));
    rig.type_text("!");
    bus.hold(false);
    rig.settle("A reached the server", |_| metas(&bus) == ["A"]);
    settled(&mut rig);
    assert!(labelled(&rig, HINT), "the editor is open");
    assert!(!labelled(&rig, "Saving"), "and it is not saving");
    assert!(
        !labelled(&rig, "Current title"),
        "the follow is still one event behind the receipt"
    );
    rig.enter(false);
    rig.settle("A! arrives", |_| metas(&bus) == ["A", "A!"]);
    assert!(
        matches!(&bus.sent()[1], Command::SetMeta { expect_title: Some(ExpectTitle { title: Some(expected) }), .. } if expected == &title)
    );
}

#[test]
fn a_newer_title_before_the_receipt_cannot_rebase_the_draft() {
    use serde_json::json;

    let journal = session_with_title();
    let (mut rig, bus) = details_bus(Rig::with_bus(&journal));
    let committed = ExpectTitle {
        title: Some(
            serde_json::from_value(
                json!({"text":"A","client":"viewer","time":"2026-10-18T15:00:00Z"}),
            )
            .unwrap(),
        ),
    };
    let changed = ExpectTitle {
        title: Some(
            serde_json::from_value(
                json!({"text":"External","client":"other","time":"2026-10-18T15:01:00Z"}),
            )
            .unwrap(),
        ),
    };
    bus.hold(true);
    bus.title_receipt(TitleEdit {
        seq: u64::try_from(journal.lines().count()).unwrap() + 1,
        title: committed.title.clone(),
    });
    retitle(&mut rig, "A");
    rig.enter(false);
    bus.await_entered(1);
    rig.type_text("!");
    for (index, edit) in [&committed, &changed].into_iter().enumerate() {
        let edit = edit.title.as_ref().unwrap();
        bus.append(
            &json!({"seq":journal.lines().count() + index + 1,"time":edit.time,
            "type":"meta","meta":{"title":edit.text,"client":edit.client}})
            .to_string(),
        );
    }
    rig.settle("another title is visible to the follower", |desk| {
        desk.feed().and_then(|feed| feed.facts().resolved_title()) == Some("External")
    });
    bus.hold(false);
    rig.settle("A reached the source", |_| metas(&bus) == ["A"]);
    settled(&mut rig);
    assert!(labelled(&rig, "External"));

    rig.enter(false);
    assert_eq!(
        metas(&bus),
        ["A"],
        "a known conflict needs explicit confirmation"
    );
    assert!(says(&rig, "Review the current title"));
    let save_over = node_from(&rig, "Save over this title", 272.0).expect("conflict action");
    click_at(&mut rig, save_over);
    rig.settle("explicit retry reached the source", |_| {
        metas(&bus) == ["A", "A!"]
    });
    let expected: Vec<_> = bus
        .sent()
        .into_iter()
        .filter_map(|command| match command {
            Command::SetMeta { expect_title, .. } => expect_title,
            _ => None,
        })
        .collect();
    assert_eq!(expected, [ExpectTitle { title: None }, changed]);
}
#[test]
fn a_save_that_settles_unread_leaves_the_draft_and_says_the_result_is_unknown() {
    let (mut rig, bus) = details_bus(Rig::with_bus(&session_with_title()));
    bus.hold(true);
    retitle(&mut rig, "Draft");
    rig.enter(false);
    assert!(labelled(&rig, "Saving"));
    // the source holds the save, so the 64 queue behind it and none is
    // refused. They finish before the window looks: the hub drops the
    // save's outcome unread
    bus.await_entered(1);
    for _ in 0..64 {
        rig.desk().hub().request(
            &session(),
            Command::Interrupt {
                turn: String::new(),
                take_control: false,
            },
        );
    }
    bus.hold(false);
    let requests = rig.desk().hub().requests();
    let started = std::time::Instant::now();
    while requests.load().pending(&session()) > 0 {
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // the hub published its last word outside a frame: ask for one
    rig.nudge();
    assert!(!labelled(&rig, "Saving"), "saving ended");
    assert!(labelled(&rig, HINT), "the editor is open");
    assert!(
        says(&rig, "result of the save is unknown"),
        "the editor says the result is unknown"
    );
    // saving again is possible and sets the same text
    rig.enter(false);
    rig.settle("the second save arrives", |_| {
        metas(&bus).last().is_some_and(|t| t == "Draft") && metas(&bus).len() == 2
    });
}

#[test]
fn reopening_files_coalesces_a_held_listing_and_hides_its_failure() {
    let (mut rig, bus) = Rig::with_bus(&session_with_title());
    rig.desk().show_files(&[]);
    rig.settle("the root is asked for", |_| bus.dir_calls().len() == 1);
    rig.nudge();
    // away and back: the view lists its folders again when it shows
    rig.desk().activate_tab(0);
    rig.nudge();
    rig.pump();
    rig.desk().open_files_view();
    rig.nudge();
    rig.pump();
    assert_eq!(bus.dir_calls().len(), 1, "reopening joins the held read");
    bus.answer_dir(0, Err("timed out"));
    rig.settle("the pending refresh starts after the held read", |_| {
        bus.dir_calls().len() == 2
    });
    assert!(!says(&rig, "timed out"), "the superseded failure painted");
    bus.answer_dir(1, Ok(&["new.txt"]));
    wait_for_text(&mut rig, "new.txt");
    assert!(!says(&rig, "timed out"));
}

/// A session with an explicit goal that works.
fn session_with_goal() -> String {
    format!(
        "{}\n{}",
        session_with_title(),
        r#"{"seq":7,"time":"2026-10-18T10:00:05Z","type":"goal","goal":{"id":"g1","action":"set","objective":"Ship the viewer"}}"#
    )
}

fn goal_commands(bus: &common::Bus) -> usize {
    bus.sent()
        .iter()
        .filter(|c| matches!(c, Command::Goal(_)))
        .count()
}

fn original_goal() -> ExpectGoal {
    ExpectGoal::Matching {
        id: "g1".into(),
        objective: "Ship the viewer".into(),
        finished: false,
    }
}

#[test]
fn queued_clear_does_not_target_a_replacement_before_repaint() {
    use ev_host::{Button, Event, Pointer, PointerKind};
    let (mut rig, bus) = details_bus(Rig::with_bus(&session_with_goal()));
    let button = node_from(&rig, "Clear", 272.0).expect("clear");
    let at = (button.x + button.w / 2.0, button.y + button.h / 2.0);
    for kind in [PointerKind::Moved, PointerKind::Down, PointerKind::Up] {
        rig.send(Event::Pointer(
            Pointer::new(kind, at).with_button(Button::Left),
        ));
    }
    bus.append(r#"{"seq":8,"time":"2026-10-18T10:00:06Z","type":"goal","goal":{"id":"g2","action":"set","objective":"A replacement"}}"#);
    let started = std::time::Instant::now();
    while rig.desk().feed().unwrap().slot().load().seq < 8 {
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    rig.pump();
    common::barrier::nothing_was_sent(&mut rig, &bus);
}

#[test]
fn goal_action_keeps_the_displayed_target_when_the_owner_changes_it() {
    let (mut rig, bus) = details_bus(Rig::with_bus(&session_with_goal()));
    bus.hold(true);
    press(&mut rig, "Pause");
    bus.await_entered(1);
    bus.append(r#"{"seq":8,"time":"2026-10-18T10:00:06Z","type":"goal","goal":{"id":"g2","action":"set","objective":"A replacement"}}"#);
    rig.settle("replacement goal", |desk| {
        desk.feed()
            .is_some_and(|f| f.facts().facts.goal.as_ref().is_some_and(|g| g.id == "g2"))
    });
    bus.refuse("the goal changed");
    bus.hold(false);
    rig.settle("the original action arrives", |_| goal_commands(&bus) == 1);
    assert!(
        matches!(bus.sent().as_slice(), [Command::Goal(GoalCommand::Pause(expect))] if *expect == original_goal())
    );
}

#[test]
fn clicking_the_title_keeps_a_dirty_or_saving_goal_editor() {
    for saving in [false, true] {
        let (mut rig, bus) = details_bus(Rig::with_bus(&session_with_goal()));
        press(&mut rig, "Edit");
        rig.cmd('a', ev_host::code::A);
        rig.type_text("Revised objective");
        if saving {
            bus.hold(true);
            rig.enter(false);
            bus.await_entered(1);
            assert!(labelled(&rig, "Saving"));
        }
        press(&mut rig, "hi");
        rig.nudge();
        assert_eq!(
            rig.script
                .window(rig.window)
                .and_then(|window| window.text_input())
                .map(|input| input.text.as_str()),
            Some("Revised objective"),
            "the goal draft must keep the keyboard (saving: {saving})"
        );
        assert!(says(&rig, "Finish the current Details edit first"));
        if saving {
            bus.hold(false);
        }
    }
}

#[test]
fn goal_edit_keeps_its_original_target_and_draft_after_replacement() {
    let (mut rig, bus) = details_bus(Rig::with_bus(&session_with_goal()));
    press(&mut rig, "Edit");
    rig.cmd('a', ev_host::code::A);
    rig.type_text("Revised objective");
    bus.append(r#"{"seq":8,"time":"2026-10-18T10:00:06Z","type":"goal","goal":{"id":"g2","action":"set","objective":"A replacement"}}"#);
    rig.settle("replacement goal", |desk| {
        desk.feed()
            .is_some_and(|f| f.facts().facts.goal.as_ref().is_some_and(|g| g.id == "g2"))
    });
    bus.refuse("the goal changed");
    rig.enter(false);
    rig.settle("edit refused", |desk| {
        goal_commands(&bus) == 1 && desk.hub().requests().load().pending(&session()) == 0
    });
    rig.nudge();
    assert!(
        matches!(bus.sent().as_slice(), [Command::Goal(GoalCommand::Edit { objective, expect })] if objective == "Revised objective" && *expect == original_goal())
    );
    assert!(labelled(&rig, "What should the session reach?"));
    assert_eq!(
        rig.script
            .window(rig.window)
            .and_then(|window| window.text_input())
            .map(|input| input.text.as_str()),
        Some("Revised objective")
    );
}

#[test]
fn a_folded_goal_editor_is_reopened_on_a_rejected_switch() {
    let mut rig = details(Rig::with_journal(&session_with_goal()));
    press(&mut rig, "Edit");
    rig.cmd('a', ev_host::code::A);
    rig.type_text("Kept goal draft");
    press(&mut rig, "Goal");
    assert!(!labelled(&rig, "What should the session reach?"));
    press(&mut rig, "Add labels");
    assert!(labelled(&rig, "What should the session reach?"));
    assert_eq!(
        rig.script
            .window(rig.window)
            .and_then(|window| window.text_input())
            .map(|input| input.text.as_str()),
        Some("Kept goal draft")
    );
}

fn press(rig: &mut Rig, label: &str) {
    let button = node_from(rig, label, 272.0).unwrap_or_else(|| panic!("the {label} button"));
    click_at(rig, button);
}

#[test]
fn a_goal_action_is_one_pending_request_then_an_error_the_reader_can_act_on() {
    let (mut rig, bus) = details_bus(Rig::with_bus(&session_with_goal()));
    rig.nudge();
    assert!(labelled(&rig, "Ship the viewer"), "the goal shows");
    bus.hold(true);
    bus.refuse("the server refused it");
    press(&mut rig, "Pause");
    rig.pump();
    // the request waits: a second click sends nothing
    press(&mut rig, "Pause");
    bus.hold(false);
    rig.settle("the first action arrives", |_| goal_commands(&bus) >= 1);
    settled(&mut rig);
    assert_eq!(goal_commands(&bus), 1, "one action was sent");
    assert!(
        says(&rig, "Could not change the goal: the server refused it"),
        "the failure shows in the Goal section"
    );
    // the control works again
    press(&mut rig, "Pause");
    rig.settle("the second action arrives", |_| goal_commands(&bus) == 2);
    settled(&mut rig);
    assert!(
        !says(&rig, "Could not change the goal"),
        "a new action clears the old error"
    );
}

#[test]
fn an_accepted_goal_action_leaves_the_goal_to_the_journal() {
    let (mut rig, bus) = details_bus(Rig::with_bus(&session_with_goal()));
    rig.nudge();
    bus.hold(true);
    press(&mut rig, "Clear");
    rig.pump();
    press(&mut rig, "Clear");
    bus.hold(false);
    rig.settle("the action arrives", |_| goal_commands(&bus) >= 1);
    settled(&mut rig);
    assert_eq!(goal_commands(&bus), 1);
    assert!(!says(&rig, "Could not change the goal"));
    assert!(
        labelled(&rig, "Ship the viewer"),
        "the goal is the journal's"
    );
    press(&mut rig, "Clear");
    rig.settle("it works again", |_| goal_commands(&bus) == 2);
}

#[test]
fn a_goal_action_whose_outcome_was_dropped_says_so_and_works_again() {
    let (mut rig, bus) = details_bus(Rig::with_bus(&session_with_goal()));
    rig.nudge();
    bus.hold(true);
    press(&mut rig, "Pause");
    rig.pump();
    // the source holds the action, so the 64 queue behind it
    bus.await_entered(1);
    for _ in 0..64 {
        rig.desk().hub().request(
            &session(),
            Command::Interrupt {
                turn: String::new(),
                take_control: false,
            },
        );
    }
    bus.hold(false);
    let requests = rig.desk().hub().requests();
    let started = std::time::Instant::now();
    while requests.load().pending(&session()) > 0 {
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // the hub published its last word outside a frame: ask for one
    rig.nudge();
    assert!(says(&rig, "result of changing the goal is unknown"));
    press(&mut rig, "Pause");
    rig.settle("it works again", |_| goal_commands(&bus) == 2);
}

/// The inline editor's emitted box edge, excluding the surrounding chrome.
fn editor_edges(rig: &Rig) -> Vec<(f32, ev_draw::color::Paint)> {
    let geometry = rig.script.handler().geometry();
    let field = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.role() == ev_ui::Role::TextField && n.label() == "Name this session")
        .expect("the inline title editor")
        .rect();
    rig.script
        .handler()
        .presenter()
        .0
        .resolved()
        .filter(|(i, at)| {
            let r = i.rect();
            i.glyph_slot().is_none()
                && i.border_width() > 0.0
                && (r.x + at.offset[0] - field.x).abs() < 1.0
                && (r.y + at.offset[1] - field.y).abs() < 1.0
                && (r.w - field.w).abs() < 1.0
                && (r.h - field.h).abs() < 1.0
        })
        .map(|(i, _)| (i.border_width(), i.border_paint()))
        .collect()
}

#[test]
fn the_inline_editor_keeps_its_focus_edge_when_the_caret_blinks_off() {
    let mut rig = details(Rig::with_journal(&session_with_title()));
    retitle(&mut rig, "Draft");
    let expected = (
        1.5,
        ev_draw::color::Paint::indexed(ev_desk::theme::role::TEXT_2),
    );
    assert!(
        editor_edges(&rig).contains(&expected),
        "{:?}",
        editor_edges(&rig)
    );
    rig.script.advance(std::time::Duration::from_millis(600));
    rig.pump();
    assert!(
        editor_edges(&rig).contains(&expected),
        "focus persists between caret paints: {:?}",
        editor_edges(&rig)
    );
}

#[test]
fn the_focused_inline_editor_keeps_its_edge_width_when_a_save_fails() {
    let (mut rig, bus) = details_bus(Rig::with_bus(&session_with_title()));
    bus.refuse("the server is down");
    retitle(&mut rig, "Draft");
    rig.enter(false);
    wait_for_text(&mut rig, "the server is down");
    let expected = (
        1.5,
        ev_draw::color::Paint::indexed(ev_desk::theme::slots::FAILED),
    );
    assert!(
        editor_edges(&rig).contains(&expected),
        "{:?}",
        editor_edges(&rig)
    );
}

fn replace_title_events(rig: &mut Rig) {
    use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, TextEvent, Time, code};
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::char('a'))
            .with_modifiers(Modifiers::META)
            .with_code(code::A),
    ));
    rig.send(Event::Text(
        TextEvent::Commit("replacement".into()),
        Time::default(),
    ));
}

#[test]
fn initial_title_click_accepts_replacement_at_each_release_boundary() {
    use ev_host::{Button, Event, Modifiers, Pointer, PointerKind, Time};
    let mut outcomes = Vec::new();
    for frames in [0, 1, 2] {
        let (mut rig, bus) = details_bus(Rig::with_bus(&session_with_title()));
        let title = node_from(&rig, "hi", 272.0).expect("title");
        let pointer = |kind| {
            Event::Pointer(Pointer {
                kind,
                position: (title.x + title.w / 2.0, title.y + title.h / 2.0),
                button: Some(Button::Left),
                clicks: 1,
                modifiers: Modifiers::NONE,
                time: Time::default(),
            })
        };
        rig.send(pointer(PointerKind::Down));
        rig.pump();
        rig.send(pointer(PointerKind::Up));
        for _ in 0..frames {
            rig.script.frame(rig.window);
        }
        replace_title_events(&mut rig);
        rig.pump();
        assert!(bus.sent().is_empty(), "opening must not save");
        rig.enter(false);
        rig.settle("the title save reaches the source", |_| {
            metas(&bus) == ["replacement"]
        });
        settled(&mut rig);
        outcomes.push((frames, metas(&bus)));
    }
    assert_eq!(
        outcomes,
        vec![
            (0, vec!["replacement".to_owned()]),
            (1, vec!["replacement".to_owned()]),
            (2, vec!["replacement".to_owned()])
        ]
    );
}

#[test]
fn settled_title_replacement_and_cancel_reopen_keep_the_published_title() {
    let (mut rig, bus) = details_bus(Rig::with_bus(&session_with_title()));
    let title = node_from(&rig, "hi", 272.0).unwrap();
    click_at(&mut rig, title);
    replace_title_events(&mut rig);
    rig.pump();
    escape(&mut rig);
    assert_eq!(bus.sent(), []);
    let title = node_from(&rig, "hi", 272.0).unwrap();
    click_at(&mut rig, title);
    rig.cmd('a', ev_host::code::A);
    rig.cmd('c', ev_host::code::C);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("hi"));
    replace_title_events(&mut rig);
    rig.pump();
    rig.enter(false);
    rig.settle("the title save reaches the source", |_| {
        metas(&bus) == ["replacement"]
    });
    settled(&mut rig);
    assert_eq!(metas(&bus), ["replacement"]);
}

#[test]
fn keyboard_title_activation_opens_without_submitting() {
    use ev_host::{Key, Modifiers, code};
    for (key, code) in [(Key::Enter, code::RETURN), (Key::Space, code::SPACE)] {
        let (mut rig, bus) = details_bus(Rig::with_bus(&session_with_title()));
        let title = node_from(&rig, "hi", 272.0).unwrap();
        // pressing focuses the title; releasing outside cancels its click.
        for (kind, position) in [
            (
                ev_host::PointerKind::Down,
                (title.x + title.w / 2.0, title.y + title.h / 2.0),
            ),
            (ev_host::PointerKind::Up, (0.0, 0.0)),
        ] {
            rig.send(ev_host::Event::Pointer(ev_host::Pointer {
                kind,
                position,
                button: Some(ev_host::Button::Left),
                clicks: 1,
                modifiers: Modifiers::NONE,
                time: ev_host::Time::default(),
            }));
            rig.pump();
        }
        rig.key(key, Modifiers::NONE, code);
        assert!(labelled(&rig, HINT));
        assert!(bus.sent().is_empty(), "activation must not submit");
        replace_title_events(&mut rig);
        rig.pump();
        rig.enter(false);
        rig.settle("the title save reaches the source", |_| {
            metas(&bus) == ["replacement"]
        });
        settled(&mut rig);
        assert_eq!(metas(&bus), ["replacement"]);
    }
}

/// Opens the labels' editor by its `caption`, replaces its text with
/// `text` and returns what was sent.
fn relabel(
    rig: &mut Rig,
    bus: &common::Bus,
    caption: &str,
    text: &str,
) -> ev_protocol::session_labels::SetLabels {
    let open = node_from(rig, caption, 272.0).expect("the labels");
    click_at(rig, open);
    assert!(labelled(rig, "Labels (key=value, ...)"), "the editor");
    rig.cmd('a', ev_host::code::A);
    rig.type_text(text);
    rig.enter(false);
    rig.settle("the labels reached the source", |_| !bus.sent().is_empty());
    match bus.sent().pop() {
        Some(Command::SetLabels(edit)) => {
            assert!(ev_protocol::peer::valid_session(&edit.request_id));
            edit
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_session_without_an_incarnation_can_be_labelled() {
    let journal = session_with_title().replace(r#""incarnation":"fixture-life","#, "");
    assert!(!journal.contains("incarnation"));
    let (mut rig, bus) = details_bus(Rig::with_bus(&journal));
    let edit = relabel(&mut rig, &bus, "Add labels", "phase=release");
    assert_eq!(edit.expected_incarnation, "");
    assert_eq!(edit.labels[0].to_string(), "phase=release");
}

#[test]
fn duplicate_label_keys_keep_the_editor_open_until_corrected() {
    let (mut rig, bus) = details_bus(Rig::with_bus(&session_with_title()));
    press(&mut rig, "Add labels");
    rig.type_text("team=core, team=ops");
    rig.enter(false);
    assert!(labelled(&rig, "Use each label key only once."));
    assert!(
        bus.sent().is_empty(),
        "duplicate keys must keep the draft local"
    );
    rig.cmd('a', ev_host::code::A);
    rig.type_text("team=ops");
    rig.enter(false);
    rig.settle("the corrected edit reaches the source", |_| {
        !bus.sent().is_empty()
    });
    assert!(matches!(bus.sent().as_slice(), [Command::SetLabels(edit)]
        if edit.labels.len() == 1 && edit.labels[0].to_string() == "team=ops"));
}

#[test]
fn session_labels_are_read_only_after_close() {
    let journal = session_with_title().replace(
        r#""incarnation":"fixture-life","#,
        r#""incarnation":"fixture-life","labels":[{"key":"team","value":"Research"}],"#,
    );
    let journal = format!(
        "{}\n{}",
        journal, r#"{"seq":7,"time":"2026-10-18T10:00:05Z","type":"close"}"#
    );
    let (mut rig, bus) = details_bus(Rig::with_bus(&journal));
    press(&mut rig, "team=Research");
    assert!(!labelled(&rig, "Labels (key=value, ...)"));
    assert!(bus.sent().is_empty(), "closed sessions are read-only");
}

#[test]
fn closing_during_a_label_edit_keeps_the_draft_without_sending_it() {
    let (mut rig, bus) = details_bus(Rig::with_bus(&session_with_title()));
    press(&mut rig, "Add labels");
    rig.type_text("team=ops");
    bus.append(r#"{"seq":7,"time":"2026-10-18T10:00:05Z","type":"close"}"#);
    rig.settle("the journal closed", |desk| {
        desk.feed().is_some_and(|feed| feed.snapshot().closed)
    });
    rig.nudge();
    assert!(labelled(&rig, "Labels are read-only."));
    rig.enter(false);
    assert!(labelled(&rig, "Labels are read-only."));
    assert_eq!(
        rig.script
            .window(rig.window)
            .and_then(|window| window.text_input())
            .map(|input| input.text.as_str()),
        Some("team=ops")
    );
    assert!(bus.sent().is_empty(), "closing must not submit the draft");
}

#[test]
fn assistant_chapters_do_not_offer_session_label_edits() {
    let journal = session_with_title().replace(
        r#""incarnation":"fixture-life","#,
        r#""incarnation":"fixture-life","assistant":{"chapter":1},"#,
    );
    let mut rig = details(Rig::with_journal(&journal));
    assert!(
        rig.desk()
            .feed()
            .unwrap()
            .snapshot()
            .facts
            .assistant
            .is_some()
    );
    assert!(!labelled(&rig, "Add labels"));
}

#[test]
fn label_edits_replace_the_displayed_pairs_and_preserve_the_guard() {
    let journal = session_with_title().replace(
        r#""incarnation":"fixture-life","#,
        r#""incarnation":"fixture-life","labels":[{"key":"team","value":"Research"}],"#,
    );
    let (mut rig, bus) = details_bus(Rig::with_bus(&journal));
    let edit = relabel(&mut rig, &bus, "team=Research", "team=Core, area=backend");
    assert_eq!(edit.expected_incarnation, "fixture-life");
    assert_eq!(edit.expected_revision, 0);
    assert_eq!(
        edit.labels
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["area=backend", "team=Core"]
    );
}

#[test]
fn a_long_word_in_the_state_line_wraps_inside_the_column() {
    use serde_json::json;
    let word = format!("ls {}", "unbreakable".repeat(40));
    let lines = [
        json!({"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{"id":"0123456789abcdef0123456789abcdef","cwd":"/w"}}),
        json!({"seq":2,"time":"2026-10-18T10:00:00Z","type":"turn.start","turn_start":{"id":"t"}}),
        json!({"seq":3,"time":"2026-10-18T10:00:00Z","type":"message","message":{"role":"assistant",
            "tool_calls":[{"id":"c","name":"shell","arguments":{"command":word}}]}}),
        json!({"seq":4,"time":"2026-10-18T10:00:00Z","type":"question","question":{"id":"q","call_id":"c","questions":[{"question":word}]}}),
    ];
    let journal = lines.map(|line| line.to_string()).join("\n");
    let rig = details(Rig::with_journal(&journal));
    let geometry = rig.script.handler().geometry();
    let state = node_from(&rig, "Waiting for your answer", 0.0).expect("the state");
    let detail = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label().contains("unbreakableunbreakable") && n.rect().x > state.x)
        .expect("the state line names the command")
        .rect();
    let edge = node_from(&rig, "Set a goal", 0.0).expect("a button at the column's edge");
    assert!(
        detail.x + detail.w <= edge.x + edge.w + 8.0,
        "{detail:?} leaves the column that ends at {edge:?}"
    );
    assert!(detail.h > 30.0, "{detail:?} does not wrap");
}

const QUIT_DETAILS: &str = "Finish the current Details edit before quitting.";
const UNSENT: &str = "Keep this unsent Details text";

fn type_quit_draft(rig: &mut Rig, caption: &str) {
    press(rig, caption);
    rig.cmd('a', ev_host::code::A);
    rig.type_text(UNSENT);
    assert_quit_draft(rig);
}

fn assert_quit_draft(rig: &Rig) {
    assert_eq!(
        rig.script
            .window(rig.window)
            .and_then(|w| w.text_input())
            .map(|i| i.text.as_str()),
        Some(UNSENT)
    );
}

fn refuse_details_quit(rig: &mut Rig, placeholder: &str) {
    rig.script.command(ev_host::Command::QuitRequested);
    rig.settle("quit decision", |desk| {
        desk.quit_requested() || desk.notice() == Some(QUIT_DETAILS)
    });
    assert!(!rig.script.host().quit_called, "Quit lost a Details draft");
    rig.nudge();
    assert_eq!(rig.desk().active_key(), Some(&session()));
    assert!(labelled(rig, placeholder), "reveal the editor");
    assert_quit_draft(rig);
}

fn cancel_details_then_quit(rig: &mut Rig, bus: &common::Bus) {
    escape(rig);
    rig.nudge();
    // A fake-source marker establishes no preceding save/submit, including
    // a command that has not yet reached the source at the instant of Escape.
    common::barrier::nothing_was_sent(rig, bus);
    rig.script.command(ev_host::Command::QuitRequested);
    rig.settle("quit accepted after Escape", |desk| desk.quit_requested());
    assert!(rig.script.host().quit_called);
}

fn hidden_details_quit(journal: &str, caption: &str, placeholder: &str, fold: bool, close: bool) {
    let (mut rig, bus) = details_bus(Rig::with_bus(journal));
    type_quit_draft(&mut rig, caption);
    if fold {
        press(&mut rig, "Goal");
        assert!(!labelled(&rig, placeholder));
    }
    rig.desk().toggle_details();
    if close {
        rig.desk().close_tab(0);
    }
    rig.nudge();
    refuse_details_quit(&mut rig, placeholder);
    cancel_details_then_quit(&mut rig, &bus);
}

#[test]
fn quit_details_hidden_title() {
    hidden_details_quit(
        &session_with_title(),
        "hi",
        "Name this session",
        false,
        false,
    );
}

#[test]
fn quit_details_hidden_labels() {
    hidden_details_quit(
        &session_with_title(),
        "Add labels",
        "Labels (key=value, ...)",
        false,
        false,
    );
}

#[test]
fn quit_details_hidden_folded_description() {
    hidden_details_quit(
        &session_with_title(),
        "Set a goal",
        "What is this session for?",
        true,
        false,
    );
}

#[test]
fn quit_details_hidden_folded_goal() {
    hidden_details_quit(
        &session_with_goal(),
        "Edit",
        "What should the session reach?",
        true,
        false,
    );
}

#[test]
fn quit_details_closed_owner_tab() {
    hidden_details_quit(
        &session_with_goal(),
        "Edit",
        "What should the session reach?",
        true,
        true,
    );
}

#[test]
fn quit_details_clean_editor_does_not_block() {
    let mut rig = details(Rig::with_journal(&session_with_goal()));
    press(&mut rig, "Edit");
    rig.desk().toggle_details();
    rig.nudge();
    rig.script.command(ev_host::Command::QuitRequested);
    rig.settle("clean editor quits", |desk| desk.quit_requested());
    assert!(rig.script.host().quit_called);
}

#[test]
fn quit_details_replaced_goal_keeps_draft() {
    let (mut rig, bus) = details_bus(Rig::with_bus(&session_with_goal()));
    type_quit_draft(&mut rig, "Edit");
    press(&mut rig, "Goal");
    rig.desk().toggle_details();
    bus.append(r#"{"seq":8,"time":"2026-10-18T10:00:06Z","type":"goal","goal":{"id":"g2","action":"set","objective":"A replacement"}}"#);
    rig.settle("replacement goal", |desk| {
        desk.feed()
            .is_some_and(|f| f.facts().facts.goal.as_ref().is_some_and(|g| g.id == "g2"))
    });
    refuse_details_quit(&mut rig, "What should the session reach?");
    cancel_details_then_quit(&mut rig, &bus);
}

#[test]
fn quit_details_owner_archived_or_missing() {
    use ev_live::{DirectoryUpdate, SessionStatus};
    use std::sync::Arc;
    for archived in [true, false] {
        let listed = common::listed::summary("fixture", None, 0);
        let other = common::listed::summary("other", None, 1);
        let source =
            common::listed::Listed::new(vec![listed.clone(), other.clone()], &session_with_goal());
        let later = Arc::clone(&source.later);
        let bus = source.bus();
        let mut setup = ev_desk::app::Setup::new(Arc::new(source));
        setup.open = vec![listed.key.clone()];
        let firehose = Arc::new(ev_live::Firehose::new(common::calm()));
        firehose.pause_live();
        let mut rig = details(Rig::with_setup(setup, firehose));
        rig.settle("listed live session", |desk| {
            desk.sidebar()
                .snapshot()
                .rows
                .iter()
                .any(|row| row.key == session())
                && desk
                    .feed()
                    .is_some_and(|f| matches!(f.snapshot().status, ev_live::Status::Live))
        });
        rig.nudge();
        type_quit_draft(&mut rig, "Edit");
        rig.desk().toggle_details();
        rig.desk().close_tab(0);
        let mut archived_summary = listed;
        archived_summary.status = SessionStatus::Closed;
        later.lock().expect("later").push(DirectoryUpdate::Listing {
            machine: "alpha".into(),
            sessions: if archived {
                vec![archived_summary, other]
            } else {
                vec![other]
            },
        });
        rig.settle(
            if archived {
                "owner archived in complete listing"
            } else {
                "owner absent in complete listing"
            },
            |desk| {
                let snap = desk.hub().directory().load();
                if archived {
                    snap.rows
                        .iter()
                        .any(|row| row.key == session() && row.status == SessionStatus::Closed)
                } else {
                    !snap.rows.iter().any(|row| row.key == session())
                }
            },
        );
        refuse_details_quit(&mut rig, "What should the session reach?");
        cancel_details_then_quit(&mut rig, &bus);
    }
}

#[test]
fn quit_details_saving_then_failed_edit_can_cancel() {
    let (mut rig, bus) = details_bus(Rig::with_bus(&session_with_goal()));
    type_quit_draft(&mut rig, "Edit");
    bus.hold(true);
    rig.enter(false);
    bus.await_entered(1);
    assert!(labelled(&rig, "Saving"));
    press(&mut rig, "Goal");
    rig.desk().toggle_details();
    refuse_details_quit(&mut rig, "What should the session reach?");
    assert!(labelled(&rig, "Saving"));
    bus.refuse("fixture save was refused");
    bus.hold(false);
    wait_for_text(&mut rig, "fixture save was refused");
    rig.desk().toggle_details();
    refuse_details_quit(&mut rig, "What should the session reach?");
    escape(&mut rig);
    rig.nudge();
    assert_eq!(goal_commands(&bus), 1, "no second save");
    rig.script.command(ev_host::Command::QuitRequested);
    rig.settle("quit after cancelling failed save", |desk| {
        desk.quit_requested()
    });
    assert!(rig.script.host().quit_called);
}

#[test]
fn quit_details_disconnected_owner_can_cancel() {
    let (mut rig, bus) = details_bus(Rig::with_bus(&session_with_goal()));
    type_quit_draft(&mut rig, "Edit");
    press(&mut rig, "Goal");
    rig.desk().toggle_details();
    bus.retire_follow();
    bus.connection(false);
    rig.settle("the session lost its route", |desk| {
        let snap = desk.tabs().active_tab().unwrap().data.slot().load();
        matches!(snap.status, ev_live::Status::Lost(_)) && snap.transcript_owner().is_none()
    });
    refuse_details_quit(&mut rig, "What should the session reach?");
    escape(&mut rig);
    rig.nudge();
    // The owner is still disconnected: a marker write would not be a
    // valid control. Escape must not even enqueue a new request.
    assert_eq!(rig.desk().hub().requests().load().pending(&session()), 0);
    assert_eq!(bus.sent(), [] as [ev_live::Command; 0]);
    rig.script.command(ev_host::Command::QuitRequested);
    rig.settle("disconnected editor cancels and quits", |desk| {
        desk.quit_requested()
    });
    assert!(rig.script.host().quit_called);
    assert_eq!(bus.sent(), [] as [ev_live::Command; 0]);
}

#[test]
fn quit_details_replaced_follow_owner_keeps_draft() {
    let (mut rig, bus) = details_bus(Rig::with_bus(&session_with_goal()));
    let original = rig.desk().tabs().active_tab().unwrap().data.slot().load();
    assert!(original.transcript_owner().is_some());
    type_quit_draft(&mut rig, "Edit");
    rig.desk().toggle_details();
    bus.replace_follow_owner();
    // A new route accompanies a reconnect lineage, which publishes the
    // new snapshot; a bare FollowOrigin alone does not publish.
    bus.later
        .lock()
        .expect("later")
        .push(ev_live::Signal::Lineage("replacement-lineage".into()));
    rig.settle("the same session has another follow owner", |desk| {
        let snap = desk.tabs().active_tab().unwrap().data.slot().load();
        snap.transcript_owner().is_some() && !snap.same_source(&original)
    });
    refuse_details_quit(&mut rig, "What should the session reach?");
    cancel_details_then_quit(&mut rig, &bus);
}

#[test]
fn quit_details_composition_only_must_refuse() {
    use ev_host::{Event, TextEvent, Time};
    const ORIGINAL: &str = "Ship the viewer";
    let (mut rig, bus) = details_bus(Rig::with_bus(&session_with_goal()));
    press(&mut rig, "Edit");
    let input = |rig: &Rig| {
        let window = rig.script.window(rig.window).expect("the window");
        (
            window
                .text_input()
                .expect("focused goal editor")
                .text
                .clone(),
            window.marked_range(),
        )
    };
    assert_eq!(input(&rig), (ORIGINAL.to_owned(), None));
    rig.cmd('a', ev_host::code::A);
    // Compose exactly the selected original text: the characters did not
    // change, so only the active mark makes the clean editor block Quit.
    rig.send(Event::Text(
        TextEvent::Compose {
            text: ORIGINAL.into(),
            selection: (ORIGINAL.len(), ORIGINAL.len()),
            replacement: None,
        },
        Time::default(),
    ));
    rig.pump();
    let composing = (ORIGINAL.to_owned(), Some((0, ORIGINAL.len())));
    assert_eq!(input(&rig), composing);

    rig.script.command(ev_host::Command::QuitRequested);
    rig.settle("composition-only quit decision", |desk| {
        desk.quit_requested() || desk.notice() == Some(QUIT_DETAILS)
    });
    assert!(
        !rig.script.host().quit_called,
        "Quit lost the active Details composition"
    );
    rig.nudge();
    assert_eq!(rig.desk().active_key(), Some(&session()));
    assert!(labelled(&rig, "What should the session reach?"));
    assert_eq!(
        input(&rig),
        composing,
        "the original text and active mark remain focused"
    );

    // Finish the IME explicitly, then Escape the editor without saving.
    rig.send(Event::Text(
        TextEvent::Commit(ORIGINAL.into()),
        Time::default(),
    ));
    rig.pump();
    assert_eq!(input(&rig), (ORIGINAL.to_owned(), None));
    cancel_details_then_quit(&mut rig, &bus);
}
