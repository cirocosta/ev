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
    ) -> ev_live::BoxFuture<'static, Result<SessionKey, RequestError>> {
        Box::pin(async move {
            Ok(SessionKey {
                machine,
                id: create.id.as_str().into(),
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
