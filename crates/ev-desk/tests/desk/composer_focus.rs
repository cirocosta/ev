//! The message box has the keyboard when a conversation is shown and
//! nothing else on the page had it: after a session starts and when the
//! reader comes back to a session tab.

use crate::common;

use std::sync::Arc;

use common::{Rig, calm, key_of};
use ev_desk::app::Setup;
use ev_host::{Key, Modifiers, code};
use ev_live::{
    Command, Create, DirectoryUpdate, Firehose, Params, RequestError, SessionKey, Source,
};

fn composer_text(rig: &mut Rig) -> String {
    rig.desk()
        .feed()
        .expect("a conversation is shown")
        .composer
        .field
        .text()
        .to_owned()
}

#[test]
fn coming_back_to_a_session_tab_puts_the_keyboard_in_its_message_box() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let (a, b) = (key_of(&rig, 0), key_of(&rig, 1));
    rig.desk().open_session(&a);
    rig.nudge();
    rig.type_text("one");
    assert_eq!(composer_text(&mut rig), "one");
    rig.desk().open_session(&b);
    rig.nudge();
    rig.type_text("two");
    assert_eq!(composer_text(&mut rig), "two", "a new tab has the keyboard");
    // the reader clicks the feed, then goes back to the first tab
    rig.desk().focus_feed();
    rig.nudge();
    rig.desk().activate_tab(0);
    rig.nudge();
    rig.type_text("!");
    assert_eq!(
        composer_text(&mut rig),
        "one!",
        "the box has the keys again"
    );
}

fn typed(rig: &mut Rig, c: char, hardware: u16) {
    let event = ev_host::KeyEvent::new(
        ev_host::KeyState::Down,
        Key::Char {
            typed: c,
            base: c.to_ascii_lowercase(),
        },
    )
    .with_code(hardware)
    .with_text(&c.to_string());
    rig.send(ev_host::Event::Key(event));
    rig.pump();
}

#[test]
fn words_typed_while_the_feed_has_the_keyboard_start_a_message() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let a = key_of(&rig, 0);
    rig.desk().open_session(&a);
    rig.nudge();
    rig.type_text("draft ");
    rig.desk().focus_feed();
    rig.nudge();
    // issue 1918: these keys were dropped. Without a search, even `n`
    // is a letter of the message
    typed(&mut rig, 'n', code::N);
    assert_eq!(composer_text(&mut rig), "draft n", "the box took the key");
    // the box has the keyboard now, so the rest goes there directly
    rig.type_text("ow");
    assert_eq!(composer_text(&mut rig), "draft now");
}

#[test]
fn keys_queued_in_one_frame_hand_off_at_the_first_printable_key() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let a = key_of(&rig, 0);
    rig.desk().open_session(&a);
    rig.nudge();
    rig.desk().focus_feed();
    rig.nudge();
    let press = |c: char, hardware: u16| {
        ev_host::Event::Key(
            ev_host::KeyEvent::new(
                ev_host::KeyState::Down,
                Key::Char {
                    typed: c,
                    base: c.to_ascii_lowercase(),
                },
            )
            .with_code(hardware)
            .with_text(&c.to_string()),
        )
    };
    // one frame: a space before the first letter scrolls the feed; after
    // it, a space and `/` are text in order
    for (c, hardware) in [
        (' ', code::SPACE),
        ('a', code::A),
        (' ', code::SPACE),
        ('/', code::SLASH),
        ('b', code::B),
    ] {
        rig.send(press(c, hardware));
    }
    rig.pump();
    assert_eq!(composer_text(&mut rig), "a /b");
    assert!(
        !rig.desk().feed().expect("feed").searching(),
        "the `/` after the handoff is text, not a search"
    );
}

struct Starter;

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
            let _ = out
                .send(DirectoryUpdate::Listing {
                    machine: "alpha".into(),
                    sessions: Vec::new(),
                })
                .await;
            cancel.cancelled().await;
        })
    }

    fn request(
        &self,
        _session: SessionKey,
        _command: Command,
    ) -> ev_live::BoxFuture<'static, Result<(), RequestError>> {
        Box::pin(async { Ok(()) })
    }

    fn create_session(
        &self,
        machine: Arc<str>,
        create: Create,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::CreatedSession, RequestError>> {
        Box::pin(async move {
            Ok(ev_live::CreatedSession {
                key: SessionKey {
                    machine,
                    id: create.id.as_str().into(),
                },
                incarnation: Some("fixture-incarnation".into()),
            })
        })
    }
}

#[test]
fn text_typed_after_start_in_directory_lands_in_the_new_sessions_message_box() {
    let setup = Setup::new(Arc::new(Starter));
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("the machine is known", |desk| {
        desk.sidebar().snapshot().machines.len() == 1
    });
    rig.key(
        Key::Char {
            typed: 'N',
            base: 'n',
        },
        Modifiers::META | Modifiers::SHIFT,
        code::N,
    );
    rig.type_text("~/work/repo");
    rig.click_label("Start in directory");
    rig.settle("the session opens", |desk| desk.active_key().is_some());
    rig.pump();
    rig.type_text("hello");
    assert_eq!(composer_text(&mut rig), "hello");
}
