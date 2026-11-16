//! A paused conversation with short or selected long picker choices.

use std::collections::HashMap;
use std::sync::{Arc, mpsc as channel};
use std::time::Duration;

use ev_desk::{app::Setup, staged::Staged};
use ev_live::{BoxFuture, Command, DirectoryUpdate, RequestError, SessionKey, Source};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::events::Journal;
use super::{Rig, calm, listed, wakes::Notifications};
use serde_json::json;

pub const MODEL: &str = "research-model-with-an-extended-context-window";
pub const EFFORT: &str = "extended-reasoning-for-complex-problems";

pub fn rig(running: bool, long: bool) -> (Rig, Gates, Notifications) {
    build(running, long, "")
}

pub fn controlled() -> (Rig, Gates, Notifications) {
    build(true, false, "terminal")
}

fn build(running: bool, long: bool, controller: &str) -> (Rig, Gates, Notifications) {
    let mut j =
        Journal::new(json!({"settings": {"model": "m", "effort": "high", "permissions": "ask"}}));
    if running {
        j.push(
            0,
            "input",
            json!({"id": "i", "text": "check", "mode": "queue"}),
        );
        j.push(0, "turn.start", json!({"id": "t"}));
        j.push(
            0,
            "message",
            json!({"role": "user", "text": "check", "input": "i"}),
        );
    } else {
        j.turn(1, (0, 1), "check", "done", json!({"status": "done"}));
    }
    let text = j.text();
    let events = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("event"))
        .collect();
    let id = "0123456789abcdef0123456789abcdef";
    let row = listed::summary(id, None, 1_792_324_800_000);
    let key = row.key.clone();
    let staged = Staged::new(
        vec![DirectoryUpdate::Listing {
            machine: "alpha".into(),
            sessions: vec![row],
        }],
        HashMap::from([(id.to_owned(), events)]),
    );
    let staged = staged.controlled_by(controller);
    let (sent, received) = channel::channel();
    let mut setup = Setup::new(Arc::new(Held { staged, sent }));
    setup.open = vec![key];
    setup.clock = Arc::new(|| 1_792_324_800_000);
    let firehose = Arc::new(ev_live::Firehose::new(ev_live::Params {
        sessions: 0,
        ..calm()
    }));
    firehose.pause_live();
    let notifications = Notifications::new();
    let mut rig = Rig::with_setup_wakes(setup, firehose, Some(&notifications));
    notifications.until(
        &mut rig,
        "the fixed conversation is live and painted",
        |desk| {
            !desk.sidebar().is_empty()
                && desk.feed().is_some_and(|f| {
                    matches!(f.snapshot().status, ev_live::Status::Live)
                        && f.view().layout().is_some_and(|l| {
                            !l.rows_in_view.is_empty() && !l.needs_frame && l.placeholders == 0
                        })
                })
        },
    );
    rig.desk().feed().expect("feed").composer.models = Some(Arc::new(ev_live::Models {
        models: vec!["m".into(), MODEL.into()],
        efforts: vec!["high".into(), EFFORT.into()],
        providers: Vec::new(),
    }));
    rig.nudge();
    if long {
        rig.click_label("m");
        rig.click_label(MODEL);
        rig.click_label("high");
        rig.click_label(EFFORT);
    }
    rig.desk().feed().expect("feed").composer.set_box("next");
    rig.desk().focus_feed();
    rig.nudge();
    (rig, Gates(received), notifications)
}

struct Held {
    staged: Staged,
    sent: channel::Sender<Gate>,
}

impl Source for Held {
    fn follow(
        &self,
        session: SessionKey,
        after: u64,
        cancel: CancellationToken,
        out: mpsc::Sender<ev_live::Batch>,
    ) -> BoxFuture<'static, ()> {
        self.staged.follow(session, after, cancel, out)
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        out: mpsc::Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        self.staged.watch(cancel, out)
    }

    fn request(
        &self,
        _: SessionKey,
        command: Command,
    ) -> BoxFuture<'static, Result<(), RequestError>> {
        let (release, held) = oneshot::channel();
        self.sent
            .send(Gate { command, release })
            .expect("request observer");
        Box::pin(async move {
            held.await
                .map_err(|_| RequestError::new("request gate dropped"))?
        })
    }
}

pub struct Gate {
    pub command: Command,
    release: oneshot::Sender<Result<(), RequestError>>,
}

impl Gate {
    pub fn accept(self) {
        self.release.send(Ok(())).expect("source awaits acceptance");
    }
    /// The window must consume Configure before it can emit Submit.
    pub fn accept_published(self, rig: &mut Rig) {
        let slot = rig.desk().hub().requests();
        let key = rig.desk().active_key().expect("conversation").clone();
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("publication waiter")
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(20), async {
                    // Entering the source can race publication of Queued.
                    // Observe that request before releasing its answer.
                    let id = loop {
                        let generation = slot.generation();
                        if let Some(id) = slot.load().session(&key).and_then(|s| {
                            s.outcomes
                                .iter()
                                .find(|(_, outcome)| *outcome == ev_live::Outcome::Pending)
                                .map(|(id, _)| *id)
                        }) {
                            break id;
                        }
                        slot.changed(generation).await;
                    };
                    self.accept();
                    loop {
                        let generation = slot.generation();
                        if matches!(slot.load().fate(&key, id), ev_live::Fate::Accepted) {
                            break;
                        }
                        slot.changed(generation).await;
                    }
                })
                .await
                .expect("Configure acceptance published");
            });
        rig.pump();
    }
}

pub struct Gates(channel::Receiver<Gate>);

impl Gates {
    /// The request has entered the source before this returns.
    pub fn next(&self) -> Gate {
        self.0
            .recv_timeout(Duration::from_secs(20))
            .expect("request reached source")
    }

    /// Commands enter in order. An unexpected duplicate must enter before
    /// this marker, whose published acceptance is the consumption barrier.
    pub fn barrier(&self, rig: &mut Rig, notifications: &Notifications) {
        let key = rig.desk().active_key().expect("conversation").clone();
        let marker = Command::Submit {
            id: "footer-marker".into(),
            text: "marker".into(),
            mode: ev_live::SubmitMode::Queue,
            attachments: Vec::new(),
        };
        let id = rig.desk().hub().request(&key, marker.clone());
        let entered = self.next();
        assert_eq!(entered.command, marker, "unexpected command before marker");
        entered.accept();
        notifications.until(rig, "the marker acceptance", |desk| {
            matches!(
                desk.hub().requests().load().fate(&key, id),
                ev_live::Fate::Accepted
            )
        });
        rig.desk().hub().acknowledge(&key, id);
    }
}
