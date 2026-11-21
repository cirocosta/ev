//! Starting a session (`docs/ev-view/workspace.md`, "Open and create
//! sessions"): Home, the directory page, and the wait for the server,
//! through the window over a source that records what it is asked.

use crate::common;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use common::{Rig, calm};
use ev_desk::app::Setup;
use ev_host::{Event, Key, Modifiers, Scroll, ScrollUnit, code};
use ev_live::{
    Command, Create, DirectoryUpdate, Firehose, Params, RequestError, SessionKey, Source,
};

/// What the source was asked, and how it answers.
#[derive(Default)]
struct Ledger {
    created: Mutex<Vec<(String, Create)>>,
    sent: Mutex<Vec<(SessionKey, Command)>>,
    refusals: Mutex<VecDeque<String>>,
    hold: AtomicBool,
}

struct Starter(Arc<Ledger>);

impl Source for Starter {
    fn follow(
        &self,
        _session: SessionKey,
        _after: u64,
        cancel: tokio_util::sync::CancellationToken,
        _out: tokio::sync::mpsc::Sender<ev_live::Batch>,
    ) -> ev_live::BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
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
            match ledger.refusals.lock().expect("refusals").pop_front() {
                Some(why) => Err(RequestError::new(&why)),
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
    ledger.refusals.lock().expect("refusals").push_back(why);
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
fn split_panes_keep_the_home_message_when_its_async_origin_pane_closes() {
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
    let at = rig.desk().tabs().find(&second).unwrap();
    rig.desk().close_tab(at);
    ledger.hold.store(false, Ordering::SeqCst);
    rig.settle("the completion rejects the vanished pane", |desk| {
        !created(&ledger).is_empty() && desk.start_page().is_none()
    });
    assert_eq!(rig.desk().active_key(), Some(&first));
    assert!(ledger.sent.lock().unwrap().is_empty());
    rig.cmd('n', code::N);
    assert_eq!(rig.desk().start_message(), Some("keep this first message"));
}
