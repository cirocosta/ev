//! Fixed journals with append channels and named completion barriers.

use std::collections::HashMap;
use std::future::Future;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ev_desk::app::{Desk, Setup};
use ev_live::{Batch, BoxFuture, Firehose, Params, SessionKey, Signal, Source, Status};
use ev_protocol::Event;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::wakes::Notifications;
use super::{Rig, calm};

#[derive(Default)]
struct Journal {
    events: Vec<Event>,
    followers: Vec<mpsc::UnboundedSender<Vec<Signal>>>,
}

#[derive(Default)]
struct Journals(Mutex<HashMap<String, Journal>>);

fn parse(text: &str) -> Vec<Event> {
    text.lines()
        .map(|line| serde_json::from_str(line).expect("event"))
        .collect()
}

fn live() -> Signal {
    Signal::Event(Box::new(
        serde_json::from_value(serde_json::json!({
            "seq":0,"time":"2026-10-18T12:00:00+02:00","type":"live",
            "live":{"status":{"activity":""},"controller":"","text":""}
        }))
        .expect("live"),
    ))
}

impl Source for Journals {
    fn follow(
        &self,
        key: SessionKey,
        _after: u64,
        cancel: CancellationToken,
        out: mpsc::Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        let (sent, mut received) = mpsc::unbounded_channel();
        // registering and copying the replay share the append lock: an
        // append belongs either to the replay or to the channel, once.
        let events = {
            let mut journals = self.0.lock().expect("journals");
            let journal = journals.get_mut(&*key.id).expect("known journal");
            journal.followers.push(sent);
            journal.events.clone()
        };
        Box::pin(async move {
            let mut signals = vec![Signal::Connected];
            signals.extend(
                events
                    .into_iter()
                    .map(|event| Signal::Event(Box::new(event))),
            );
            signals.push(live());
            loop {
                tokio::select! {
                    () = cancel.cancelled() => return,
                    result = out.send(Batch::now(signals)) => if result.is_err() { return; }
                }
                let events = tokio::select! {
                    () = cancel.cancelled() => return,
                    events = received.recv() => match events { Some(events) => events, None => return }
                };
                signals = events;
            }
        })
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        _out: mpsc::Sender<ev_live::DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }

    fn models(
        &self,
        _machine: Arc<str>,
    ) -> BoxFuture<'static, Result<ev_live::Models, ev_live::RequestError>> {
        Box::pin(async { Ok(super::models()) })
    }
}

pub struct TimelineRig {
    rig: Rig,
    notifications: Notifications,
    journals: Arc<Journals>,
}

impl Deref for TimelineRig {
    type Target = Rig;
    fn deref(&self) -> &Rig {
        &self.rig
    }
}
impl DerefMut for TimelineRig {
    fn deref_mut(&mut self) -> &mut Rig {
        &mut self.rig
    }
}

/// The timeout only diagnoses a missing completion; it does not drive work.
pub fn complete<T>(what: &str, future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("wait runtime")
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(20), future)
                .await
                .unwrap_or_else(|error| panic!("waiting for {what}: {error}"))
        })
}

impl TimelineRig {
    pub fn new(journal: &str) -> Self {
        Self::with_children(journal, &[])
    }

    pub fn with_children(journal: &str, children: &[(&str, &str)]) -> Self {
        Self::build(journal, children, false)
    }

    pub fn restored_timeline(journal: &str) -> Self {
        Self::build(journal, &[], true)
    }

    fn build(journal: &str, children: &[(&str, &str)], restore: bool) -> Self {
        Self::configured(
            journal,
            children,
            restore,
            Arc::new(|| 1_800_000_000_000),
            ev_draw::atlas::Atlas::default(),
        )
    }

    pub fn with_clock(journal: &str, clock: ev_desk::app::Clock) -> Self {
        Self::configured(journal, &[], false, clock, ev_draw::atlas::Atlas::default())
    }

    pub fn with_atlas(journal: &str, atlas: ev_draw::atlas::Atlas) -> Self {
        Self::configured(journal, &[], false, Arc::new(|| 1_800_000_000_000), atlas)
    }

    fn configured(
        journal: &str,
        children: &[(&str, &str)],
        restore: bool,
        clock: ev_desk::app::Clock,
        atlas: ev_draw::atlas::Atlas,
    ) -> Self {
        let journals = Arc::new(Journals::default());
        {
            let mut all = journals.0.lock().expect("journals");
            for (id, text) in std::iter::once(("fixture", journal)).chain(children.iter().copied())
            {
                all.insert(
                    id.to_owned(),
                    Journal {
                        events: parse(text),
                        followers: Vec::new(),
                    },
                );
            }
        }
        let mut setup = Setup::new(journals.clone());
        setup.restored.sidebar_open = true;
        setup.open = vec![SessionKey::new("alpha", "fixture")];
        if restore {
            setup.restored.tabs.clone_from(&setup.open);
            setup.restored.active = Some(0);
            setup.restored.views = vec![ev_desk::record::workbench::OpenView {
                session: ev_desk::record::workbench::SessionKey("alpha".into(), "fixture".into()),
                kind: "timeline".into(),
                root: String::new(),
                shown: false,
                extra: std::collections::BTreeMap::new(),
            }];
        }
        setup.clock = clock;
        let firehose = Arc::new(Firehose::new(Params {
            sessions: 0,
            ..calm()
        }));
        firehose.pause_live();
        let notifications = Notifications::new();
        let rig = Rig::with_setup_wakes_atlas(setup, firehose, Some(&notifications), atlas);
        let mut fixture = Self {
            rig,
            notifications,
            journals,
        };
        fixture.wait("the journal is in view", |desk| {
            desk.feed().is_some_and(|feed| {
                matches!(feed.snapshot().status, Status::Live)
                    && feed.view().layout().is_some_and(|layout| {
                        !layout.rows_in_view.is_empty()
                            && !layout.needs_frame
                            && layout.placeholders == 0
                    })
            })
        });
        fixture
    }

    pub fn wait(&mut self, what: &str, done: impl FnMut(&mut Desk) -> bool) {
        self.notifications.until(&mut self.rig, what, done);
    }

    pub fn laid_out(&mut self) {
        self.wait("the spans are laid out", |desk| {
            desk.shown_timeline_mut()
                .is_some_and(|view| view.snapshot().ready && view.snapshot().spans > 0)
        });
    }

    pub fn append(&self, text: &str) {
        let events = parse(text);
        let mut all = self.journals.0.lock().expect("journals");
        let journal = all.get_mut("fixture").expect("root journal");
        journal.events.extend(events.iter().cloned());
        let signals: Vec<_> = events
            .into_iter()
            .map(|event| Signal::Event(Box::new(event)))
            .collect();
        journal
            .followers
            .retain(|sent| sent.send(signals.clone()).is_ok());
    }

    pub fn reset(&self, text: &str) {
        let events = parse(text);
        let mut all = self.journals.0.lock().expect("journals");
        let journal = all.get_mut("fixture").expect("root journal");
        journal.events.clone_from(&events);
        let mut signals = vec![Signal::Reset];
        signals.extend(
            events
                .into_iter()
                .map(|event| Signal::Event(Box::new(event))),
        );
        signals.push(live());
        journal
            .followers
            .retain(|sent| sent.send(signals.clone()).is_ok());
    }

    pub fn retired(&mut self, what: &str, mut done: impl FnMut(&mut Desk) -> bool) {
        complete(what, async {
            loop {
                let seen = self.desk().hub().retire_stats().runtime_frees;
                self.pump();
                if done(self.desk()) {
                    // a destructor can update its own probe just before
                    // the batch publishes its completed-free counter.
                    let _finished = self.desk().hub().hold_retirement().await;
                    if done(self.desk()) {
                        return;
                    }
                }
                self.desk().hub().retired_after(seen).await;
            }
        });
    }
}
