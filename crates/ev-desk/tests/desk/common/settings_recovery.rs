//! synthetic credential journals and event-gated provider reads; every effect refuses.

use super::{Rig, calm, listed, screen, wakes::Notifications};
use ev_desk::{
    app::Setup,
    feed::hit::Hit,
    staged_feed::{ID, Journal},
};
use ev_live::{
    Batch, BoxFuture, DirectoryUpdate, Firehose, Params, ProviderError, ProviderRequest, Providers,
    RowBody, SessionKey, Signal, Source, Status,
};
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc as sync};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

pub const A: &str = "work-enterprise-connection-with-a-long-name";
pub const B: &str = "other-connection";

pub struct Read {
    pub machine: Arc<str>,
    pub release: oneshot::Sender<Result<Providers, ProviderError>>,
}

struct Update {
    signals: Vec<Signal>,
    sent: sync::Sender<()>,
    slot: ev_live::Slot<ev_live::SessionSnap>,
}

struct Paused {
    journals: HashMap<String, Vec<ev_protocol::Event>>,
    updates: Mutex<HashMap<String, mpsc::UnboundedReceiver<Update>>>,
    listings: Vec<DirectoryUpdate>,
    entered: sync::Sender<Read>,
    reads: Arc<AtomicUsize>,
    effects: Arc<AtomicUsize>,
}

impl Source for Paused {
    fn follow(
        &self,
        key: SessionKey,
        _: u64,
        cancel: CancellationToken,
        out: mpsc::Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        let events = self
            .journals
            .get(&*key.id)
            .expect("known synthetic session")
            .clone();
        let mut updates = self
            .updates
            .lock()
            .expect("updates")
            .remove(&*key.id)
            .expect("one follow per session");
        Box::pin(async move {
            let mut signals = vec![Signal::Connected];
            signals.extend(events.into_iter().map(|e| Signal::Event(Box::new(e))));
            signals.push(super::connection_display::live());
            if out.send(Batch::now(signals)).await.is_err() {
                return;
            }
            loop {
                let update = tokio::select! {
                    () = cancel.cancelled() => return,
                    update = updates.recv() => {
                        let Some(update) = update else {
                            // giving back the steady window does not restart follow.
                            cancel.cancelled().await;
                            return;
                        };
                        update
                    }
                };
                if out.send(Batch::now(update.signals)).await.is_err() {
                    return;
                }
                loop {
                    let (snapshot, generation) = update.slot.load_with_generation();
                    if snapshot.reset_epoch == 1 {
                        break;
                    }
                    tokio::select! {()=cancel.cancelled()=>return,()=update.slot.changed(generation)=>{}}
                }
                let _ = update.sent.send(());
            }
        })
    }
    fn watch(
        &self,
        cancel: CancellationToken,
        out: mpsc::Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        let listings = self.listings.clone();
        Box::pin(async move {
            for listing in listings {
                if out.send(listing).await.is_err() {
                    return;
                }
            }
            cancel.cancelled().await;
        })
    }
    fn work_projects(
        &self,
        _: Arc<str>,
    ) -> BoxFuture<'static, Result<Vec<ev_live::WorkProject>, ev_live::RequestError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn providers(
        &self,
        machine: Arc<str>,
        request: ProviderRequest,
    ) -> BoxFuture<'static, Result<Providers, ProviderError>> {
        if !matches!(request, ProviderRequest::Read) {
            self.effects.fetch_add(1, Ordering::SeqCst);
            return Box::pin(async { Err(ProviderError::new("synthetic source refuses effects")) });
        }
        self.reads.fetch_add(1, Ordering::SeqCst);
        let (release, answer) = oneshot::channel();
        self.entered
            .send(Read { machine, release })
            .expect("read observer");
        Box::pin(async move {
            answer
                .await
                .unwrap_or_else(|_| Err(ProviderError::new("synthetic read canceled")))
        })
    }
}

pub fn reply(ids: &[&str]) -> Providers {
    Providers { local:true, snapshot:serde_json::from_value(json!({
        "revision":"synthetic-v1","can_manage":true,"can_set_defaults":true,
        "config":{"connections":ids.iter().map(|id|json!({"id":id,"name":format!("Choice {id}"),"adapter":"chat","base_url":"https://invalid.example"})).collect::<Vec<_>>(),"defaults":{"work":{"connection":ids.first().copied().unwrap_or(""),"enabled":true,"budget":3}}},
        "adapters":[{"id":"chat","name":"Chat","capabilities":["session"]}]
    })).expect("synthetic provider config") }
}

fn events(id: &str, child: Option<(&str, &str)>, connection: &str) -> Vec<ev_protocol::Event> {
    let mut j = Journal::new(json!({"id":id}));
    if let Some((machine, child)) = child {
        j.push(0, "turn.start", json!({"id":"delegating"}));
        j.push(0,"message",json!({"role":"assistant","tool_calls":[{"id":"child-call","name":"subagent","arguments":{"task":"inspect","machine":machine}}]}));
        j.push(0,"delegation",json!({"action":"start","child":child,"call":"child-call","machine":machine,"task":"inspect","permissions":"ask","status":"starting"}));
        j.push(
            0,
            "message",
            json!({"role":"tool","tool_call_id":"child-call","text":"started"}),
        );
        j.push(0, "turn.end", json!({"id":"delegating","status":"done"}));
    }
    for (n, conn) in [(1, connection), (2, B)] {
        j.turn(
            n,
            (n, n + 1),
            "deploy",
            "",
            json!({"status":"error","error":"no key","reason":"credentials","connection":conn}),
        );
    }
    let events: Vec<ev_protocol::Event> = j
        .text()
        .lines()
        .map(|l| serde_json::from_str(l).expect("event"))
        .collect();
    let mut state = ev_protocol::State::default();
    for e in &events {
        state.apply(e).expect("admitted synthetic journal");
    }
    events
}

pub struct Harness {
    pub rig: Rig,
    pub notifications: Notifications,
    received: sync::Receiver<Read>,
    reads: Arc<AtomicUsize>,
    effects: Arc<AtomicUsize>,
    updates: HashMap<String, mpsc::UnboundedSender<Update>>,
    _scratch: Option<tempfile::TempDir>,
}

impl Harness {
    pub fn new(nested: bool) -> Self {
        Self::with_machine(nested, "alpha", true)
    }
    pub fn with_machine(nested: bool, root_machine: &str, listed_all: bool) -> Self {
        Self::build(nested, root_machine, listed_all, false)
    }
    pub fn with_general_files() -> Self {
        Self::build(false, "alpha", true, true)
    }
    fn build(nested: bool, root_machine: &str, listed_all: bool, files: bool) -> Self {
        let beta = ev_protocol::child_id(ID, "child-call");
        let gamma = ev_protocol::child_id(&beta, "child-call");
        let keys = [
            SessionKey::new(root_machine, ID),
            SessionKey::new("beta", &beta),
            SessionKey::new("gamma", &gamma),
        ];
        let child =
            |at: usize| (nested && at < 2).then(|| (&*keys[at + 1].machine, &*keys[at + 1].id));
        let mut journals = HashMap::new();
        let mut updates = HashMap::new();
        let mut channels = HashMap::new();
        let mut listings = Vec::new();
        for (at, key) in keys.iter().enumerate() {
            journals.insert(key.id.to_string(), events(&key.id, child(at), A));
            let (send, receive) = mpsc::unbounded_channel();
            updates.insert(key.id.to_string(), send);
            channels.insert(key.id.to_string(), receive);
            if listed_all || at == 0 {
                let mut row = listed::summary(&key.id, None, 1_792_324_800_000);
                row.key = if !listed_all && at == 0 {
                    SessionKey::new("alpha", &key.id)
                } else {
                    key.clone()
                };
                listings.push(DirectoryUpdate::Listing {
                    machine: Arc::clone(&row.key.machine),
                    sessions: vec![row],
                });
            }
        }
        let (entered, received) = sync::channel();
        let reads = Arc::new(AtomicUsize::new(0));
        let effects = Arc::new(AtomicUsize::new(0));
        let source = Paused {
            journals,
            updates: Mutex::new(channels),
            listings,
            entered,
            reads: reads.clone(),
            effects: effects.clone(),
        };
        let mut setup = Setup::new(Arc::new(source));
        setup.open = vec![keys[0].clone()];
        setup.clock = Arc::new(|| 1_792_324_800_000);
        let scratch = files.then(|| {
            tempfile::Builder::new()
                .prefix("ev-recovery-")
                .tempdir_in("/tmp")
                .expect("owned scratch")
        });
        if let Some(dir) = &scratch {
            let path = dir.path().join("settings.json");
            std::fs::write(&path, "{}").expect("owned settings");
            setup.files = ev_desk::settings::Files {
                settings: Some(path),
                shortcuts: Some(dir.path().join("shortcuts.json")),
            };
        }
        let firehose = Arc::new(Firehose::new(Params {
            sessions: 0,
            ..calm()
        }));
        firehose.pause_live();
        let notifications = Notifications::new();
        let mut rig = Rig::with_setup_wakes(setup, firehose, Some(&notifications));
        notifications.until(&mut rig, "credential source/catalog prepared", |d| {
            d.sidebar().snapshot().total == if listed_all { 3 } else { 1 }
                && !d.hub().projects_asking()
                && d.hub().projects().generation() == if listed_all { 3 } else { 1 }
                && d.feed().is_some_and(|f| {
                    matches!(f.snapshot().status, Status::Live)
                        && f.view().layout().is_some_and(|l| {
                            !l.needs_frame && l.placeholders == 0 && !l.rows_in_view.is_empty()
                        })
                })
        });
        rig.nudge();
        Self {
            rig,
            notifications,
            received,
            reads,
            effects,
            updates,
            _scratch: scratch,
        }
    }
    pub fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
    pub fn effects(&self) -> usize {
        self.effects.load(Ordering::SeqCst)
    }
    pub fn next(&self) -> Read {
        self.received
            .recv_timeout(Duration::from_secs(20))
            .expect("provider read entered")
    }
    pub fn consumed(&mut self, before: u64) {
        self.notifications
            .until(&mut self.rig, "provider result consumed", |d| {
                d.settings_consumed() > before && !d.providers_busy()
            });
    }
    pub fn credential(&mut self, machine: Option<&str>, connection: &str) -> u64 {
        screen::rows_where(&mut self.rig,|b|matches!(b,RowBody::TurnEnd(e) if e.missing_key.as_deref()==Some(connection)&&e.missing_key_machine.as_deref()==machine))[0].1
    }
    pub fn click(&mut self, machine: Option<&str>, connection: &str) -> ev_ui::Click {
        self.rig.desk().set_settings_open(false);
        self.rig.nudge();
        let id = self.credential(machine, connection);
        screen::reveal(&mut self.rig, id);
        let (x, y) = screen::hit_point(&mut self.rig, id, Hit::OpenSettings)
            .expect("presented recovery control");
        let hit = self
            .rig
            .desk()
            .feed()
            .expect("feed")
            .view()
            .surface()
            .hit(ev_draw::geom::Point::new(x, y))
            .expect("presented hit");
        self.rig.click(x, y);
        ev_ui::Click { hit, double: false }
    }
    pub fn open_children(&mut self) {
        for n in 1..=2 {
            let (index, id) =
                screen::rows_where(&mut self.rig, |b| matches!(b, RowBody::Child(_)))[n - 1];
            self.rig.desk().toggle_inline_child(index, id);
            self.notifications
                .until(&mut self.rig, "next nested child prepared", |d| {
                    d.feed().is_some_and(|f| {
                        f.snapshot()
                            .rows
                            .iter()
                            .filter(|r| matches!(&*r.body, RowBody::TurnEnd(_)))
                            .count()
                            == if n == 1 { 6 } else { 8 }
                            && f.view()
                                .layout()
                                .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
                    })
                });
        }
    }
    pub fn replace_before_paint(&mut self, connection: &str) {
        let key = self.rig.desk().feed().expect("feed").key().clone();
        let slot = self.rig.desk().feed().expect("feed").slot().clone();
        let mut signals = vec![Signal::Reset, Signal::Connected];
        signals.extend(
            events(&key.id, None, connection)
                .into_iter()
                .map(|e| Signal::Event(Box::new(e))),
        );
        signals.push(super::connection_display::live());
        let (sent, entered) = sync::channel();
        self.updates[&*key.id]
            .send(Update {
                signals,
                sent,
                slot: slot.clone(),
            })
            .expect("source update");
        entered
            .recv_timeout(Duration::from_secs(20))
            .expect("actual replacement Slot publication");
        assert_eq!(slot.load().reset_epoch, 1);
    }
}

pub fn recovered() -> Rig {
    let mut h = Harness::new(false);
    h.click(Some("alpha"), A);
    let read = h.next();
    let before = h.rig.desk().settings_consumed();
    read.release.send(Ok(reply(&[B, A]))).expect("read");
    h.consumed(before);
    super::rest::assert_rests(&mut h.rig, "provider recovery ready");
    h.rig
}

pub fn refused() -> Rig {
    let mut h = Harness::with_machine(false, "", true);
    h.click(None, A);
    super::rest::assert_rests(&mut h.rig, "unknown recovery notice");
    h.rig
}
