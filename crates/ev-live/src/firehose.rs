//! A synthetic source: sessions and their events generated in process,
//! deterministically from a seed, at a chosen rate. It exists for perf
//! cases and the showcase, so it is always compiled.
//!
//! Contract: `sessions` sessions, about 30% of them children of earlier
//! ones, whose summaries change `summary_changes_per_sec` times a second
//! in total. A followed session gets a valid journal (it folds without a
//! `Note::Error`): `replay_events` persisted events delivered as fast as
//! the consumer takes them, a `live` frame, then `events_per_sec`
//! persisted events a second in batches every 2 ms, with the streamed
//! `text` frames a live model call sends in between (they come on top of
//! the rate). Limits: the rate is best effort; a slow consumer gets fewer
//! events, never a queue.
//!
//! Commands: `request` answers a followed session's commands with the
//! events the server would write. A submit starts the next turn with the
//! client's input id and text; an interrupt ends the open turn; a claim
//! makes a `control` frame naming `Params::client`. With `question_every`,
//! a live journal waits for answers and replay answers immediately.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use ev_protocol::Event;
use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use tokio::sync::mpsc::{self, Sender, UnboundedSender};
use tokio::sync::oneshot;
use tokio::time::{Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use crate::directory::{
    DirectoryUpdate, Interner, SessionKey, SessionStatus, Summary, SummaryChange,
};
use crate::request::{Command, RequestError};
use crate::source::{Batch, BoxFuture, Signal, Source};

pub(crate) mod journal;

use journal::{Journal, Rng, Waits};

mod png;
mod providers;

/// How long a live batch spans: within the 1 to 5 ms of a real stream.
const BATCH_EVERY: Duration = Duration::from_millis(2);
/// Persisted events per replay batch.
const REPLAY_BATCH: usize = 512;
/// How often directory changes are sent.
const DIRECTORY_EVERY: Duration = Duration::from_millis(10);

/// What to generate.
#[derive(Clone, Debug)]
pub struct Params {
    pub seed: u64,
    pub sessions: usize,
    /// Summary changes a second, over all sessions.
    pub summary_changes_per_sec: f64,
    /// Persisted events of history a followed session replays.
    pub replay_events: usize,
    /// Persisted events a second a followed session gets once live.
    pub events_per_sec: f64,
    /// Every this many tool rounds a session asks a question; zero is
    /// never.
    pub question_every: u32,
    /// The client id a claim names as the controller.
    pub client: String,
    /// Journals that read like real sessions: Markdown answers, shell
    /// results with facts, file edits with diffs.
    pub rich: bool,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            seed: 1,
            sessions: 100,
            summary_changes_per_sec: 0.0,
            replay_events: 1000,
            events_per_sec: 100.0,
            question_every: 0,
            client: "firehose".into(),
            rich: false,
        }
    }
}

struct Shared {
    paused: AtomicBool,
    /// Persisted events delivered so far, per followed session.
    delivered: Mutex<FxHashMap<SessionKey, Arc<AtomicU64>>>,
    /// Where the commands of each followed session go.
    calls: Mutex<FxHashMap<SessionKey, UnboundedSender<Call>>>,
    /// The synthetic machines' provider configuration.
    providers: Mutex<providers::Store>,
    /// Counts the asks of a server's information: the synthetic host's
    /// load follows it, so a machine page's charts move.
    infos: std::sync::atomic::AtomicU64,
}

/// A command and where to say how it went.
struct Call {
    command: Command,
    reply: oneshot::Sender<Result<(), RequestError>>,
}

/// Takes a session's command queue out when its follow ends.
struct Registered<'a> {
    shared: &'a Shared,
    session: &'a SessionKey,
}

impl Drop for Registered<'_> {
    fn drop(&mut self) {
        self.shared.calls.lock().remove(self.session);
    }
}

/// The synthetic source.
pub struct Firehose {
    params: Params,
    keys: Vec<SessionKey>,
    shared: Arc<Shared>,
}

const MACHINES: [&str; 3] = ["alpha", "beta", "gamma"];
const PROJECTS: usize = 40;

impl Firehose {
    pub fn new(params: Params) -> Self {
        let mut strings = Interner::default();
        let mut rng = Rng::new(params.seed);
        let machines: Vec<Arc<str>> = MACHINES.iter().map(|m| strings.intern(m)).collect();
        let keys = (0..params.sessions)
            .map(|at| SessionKey {
                machine: Arc::clone(&machines[at % machines.len()]),
                id: strings.intern(&rng.hex()),
            })
            .collect();
        Self {
            params,
            keys,
            shared: Arc::new(Shared {
                paused: AtomicBool::new(false),
                delivered: Mutex::new(FxHashMap::default()),
                calls: Mutex::new(FxHashMap::default()),
                providers: Mutex::new(providers::Store::default()),
                infos: std::sync::atomic::AtomicU64::new(0),
            }),
        }
    }

    /// The key of session `n`, in creation order.
    pub fn key(&self, n: usize) -> Option<&SessionKey> {
        self.keys.get(n)
    }

    /// The sessions' summaries as first listed: deterministic from the
    /// seed.
    pub fn summaries(&self) -> Vec<Summary> {
        let mut strings = Interner::default();
        let mut rng = Rng::new(self.params.seed ^ 0x5eed);
        let cwds: Vec<Arc<str>> = (0..PROJECTS)
            .map(|p| strings.intern(&format!("/work/project-{p}")))
            .collect();
        let none: Arc<str> = strings.intern("");
        self.keys
            .iter()
            .enumerate()
            .map(|(at, key)| {
                // a child names an earlier session, so there is no cycle.
                let parent =
                    (at > 0 && rng.below(10) < 3).then(|| self.keys[rng.below(at)].clone());
                Summary {
                    incarnation: None,
                    key: key.clone(),
                    title: format!("session {at}: {}", &key.id[..8]).into(),
                    status: status(&mut rng),
                    updated_ms: 1_700_000_000_000
                        + i64::try_from(rng.below(86_400_000)).unwrap_or(0),
                    parent,
                    depth: 0,
                    cwd: Arc::clone(&cwds[rng.below(PROJECTS)]),
                    activity: Arc::clone(&none),
                    last_turn: None,
                    extra: None,
                }
            })
            .collect()
    }

    /// Persisted events delivered for `session` so far; zero for a
    /// session that is not followed.
    pub fn delivered(&self, session: &SessionKey) -> u64 {
        self.shared
            .delivered
            .lock()
            .get(session)
            .map_or(0, |count| count.load(Ordering::Acquire))
    }

    /// Stops generating live events, so a test can compare what a
    /// follow folded with what was delivered.
    pub fn pause_live(&self) {
        self.shared.paused.store(true, Ordering::Release);
    }

    /// Makes every provider write apply and then fail with an uncertain
    /// error, as a connection cut after the request left does.
    pub fn lose_provider_answers(&self, on: bool) {
        self.shared.providers.lock().lose_answers = on;
    }

    /// The keys the synthetic providers received so far, in order: for a
    /// test that checks what a viewer sent.
    pub fn provider_keys(&self) -> Vec<String> {
        self.shared.providers.lock().keys.clone()
    }

    /// Makes every key write fail with `message`, in which `{key}` stands
    /// for the key sent (a server that echoes its input); `None` stops.
    pub fn refuse_provider_keys(&self, message: Option<&str>) {
        self.shared.providers.lock().refuse_keys = message.map(str::to_owned);
    }

    /// Holds the answers of provider calls while `on`: the server acts at
    /// once, and the caller hears when this is turned off.
    pub fn hold_provider_answers(&self, on: bool) {
        self.shared
            .providers
            .lock()
            .hold
            .store(on, Ordering::Release);
    }

    /// Resumes live events.
    pub fn resume_live(&self) {
        self.shared.paused.store(false, Ordering::Release);
    }
}

fn status(rng: &mut Rng) -> SessionStatus {
    status_of(rng.below(100))
}

/// The status for a roll of a hundred.
fn status_of(roll: usize) -> SessionStatus {
    match roll {
        0..=49 => SessionStatus::Idle,
        50..=84 => SessionStatus::Running,
        85..=96 => SessionStatus::Question,
        _ => SessionStatus::Closed,
    }
}

impl Source for Firehose {
    fn follow(
        &self,
        session: SessionKey,
        after: u64,
        cancel: CancellationToken,
        out: Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        let params = self.params.clone();
        let shared = Arc::clone(&self.shared);
        Box::pin(async move {
            let delivered = Arc::clone(shared.delivered.lock().entry(session.clone()).or_default());
            tokio::select! {
                () = cancel.cancelled() => {}
                () = stream(&params, &shared, &session, after, &delivered, &out) => {}
            }
        })
    }

    fn request(
        &self,
        session: SessionKey,
        command: Command,
    ) -> BoxFuture<'static, Result<(), RequestError>> {
        let queue = self.shared.calls.lock().get(&session).cloned();
        Box::pin(async move {
            let ended = || RequestError::new("the follow ended");
            let Some(queue) = queue else {
                return Err(RequestError::new("the session is not followed"));
            };
            let (reply, outcome) = oneshot::channel();
            queue.send(Call { command, reply }).map_err(|_| ended())?;
            outcome.await.unwrap_or_else(|_| Err(ended()))
        })
    }

    fn request_submit(
        &self,
        session: SessionKey,
        command: Command,
        _binding: crate::SubmitBinding,
    ) -> BoxFuture<'static, Result<Option<ev_protocol::command::Accepted>, RequestError>> {
        let answer = self.request(session, command);
        Box::pin(async move { answer.await.map(|()| None) })
    }

    fn blob(
        &self,
        _session: SessionKey,
        reference: Arc<str>,
    ) -> BoxFuture<'static, Result<Arc<[u8]>, RequestError>> {
        // every reference "holds" a generated picture
        Box::pin(async move { Ok(Arc::from(png::picture(&reference))) })
    }

    fn info(&self, machine: Arc<str>) -> BoxFuture<'static, Result<ev_client::Info, RequestError>> {
        // the synthetic servers start a session on their first model, at
        // medium, asking before effects; their host's load waves with each
        // ask, between 1 and 7 of 8 CPUs
        let n = self.shared.infos.fetch_add(1, Ordering::Relaxed);
        let wave = [3.0, 4.2, 5.1, 4.4, 2.9, 1.8, 2.6, 6.3, 5.0, 3.7];
        let load = wave[usize::try_from(n % 10).unwrap_or(0)];
        let body = serde_json::json!({
            "api": 4,
            "name": &*machine,
            "build": "2026.11.15-synthetic",
            "defaults": {"model": "synthetic", "effort": "medium"},
            "host": {"os": "macos", "arch": "arm64", "cpus": 8, "load1": load,
                "mem_total": 32u64 << 30, "mem_available": (12u64 + n % 5) << 30,
                "uptime": 3 * 86_400 + 4 * 3600, "shells": 2,
                "disk": {"path": "/", "total": 1000u64 << 30, "available": 412u64 << 30}},
        });
        let info = serde_json::from_value(body).map_err(|e| RequestError::new(&e.to_string()));
        Box::pin(async move { info })
    }

    fn models(
        &self,
        _machine: Arc<str>,
    ) -> BoxFuture<'static, Result<ev_client::Models, RequestError>> {
        let names = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        Box::pin(async move {
            Ok(ev_client::Models {
                providers: vec![ev_client::Provider {
                    name: "codex".into(),
                    models: names(&["synthetic", "synthetic-large"]),
                    efforts: names(&["low", "medium", "high"]),
                    ..Default::default()
                }],
            })
        })
    }

    fn providers(
        &self,
        machine: Arc<str>,
        request: crate::providers::ProviderRequest,
    ) -> BoxFuture<'static, Result<crate::providers::Providers, crate::providers::ProviderError>>
    {
        let (answer, hold) = {
            let mut store = self.shared.providers.lock();
            (store.ask(&machine, request), store.hold.clone())
        };
        Box::pin(async move {
            while hold.load(Ordering::Acquire) {
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
            answer
        })
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        let mut summaries = self.summaries();
        let rate = self.params.summary_changes_per_sec;
        let mut rng = Rng::new(self.params.seed ^ 0xd1ec);
        Box::pin(async move {
            // one listing per machine, as a source that asks each machine
            // would send.
            for machine in MACHINES {
                let sessions: Vec<Summary> = summaries
                    .iter()
                    .filter(|s| &*s.key.machine == machine)
                    .cloned()
                    .collect();
                if sessions.is_empty() {
                    continue;
                }
                let listing = DirectoryUpdate::Listing {
                    machine: Arc::clone(&sessions[0].key.machine),
                    sessions,
                };
                tokio::select! {
                    () = cancel.cancelled() => return,
                    sent = out.send(listing) => if sent.is_err() { return },
                }
            }
            if rate <= 0.0 || summaries.is_empty() {
                cancel.cancelled().await;
                return;
            }
            let mut tick = tokio::time::interval(DIRECTORY_EVERY);
            tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
            let (mut owed, mut clock) = (0.0, 1_700_000_100_000i64);
            loop {
                tokio::select! {
                    () = cancel.cancelled() => return,
                    _ = tick.tick() => {}
                }
                owed += rate * DIRECTORY_EVERY.as_secs_f64();
                clock += i64::try_from(DIRECTORY_EVERY.as_millis()).unwrap_or(10);
                let mut changes = Vec::new();
                while owed >= 1.0 {
                    owed -= 1.0;
                    let at = rng.below(summaries.len());
                    let summary = &mut summaries[at];
                    summary.status = status(&mut rng);
                    summary.updated_ms = clock;
                    changes.push(SummaryChange::Upsert(summary.clone()));
                }
                if changes.is_empty() {
                    continue;
                }
                tokio::select! {
                    () = cancel.cancelled() => return,
                    sent = out.send(DirectoryUpdate::Changes(changes)) => if sent.is_err() { return },
                }
            }
        })
    }
}

/// Sends a session's replay, its `live` frame, and its live events.
async fn stream(
    params: &Params,
    shared: &Shared,
    session: &SessionKey,
    after: u64,
    delivered: &AtomicU64,
    out: &Sender<Batch>,
) {
    let mut seed = Rng::new(params.seed);
    // each session gets its own stream from its id.
    let mix = session
        .id
        .bytes()
        .fold(seed.next(), |h, b| h.rotate_left(5) ^ u64::from(b));
    let mut journal = Journal::new(mix, &session.id, "/work/firehose")
        .rich(params.rich)
        .with_waits(Waits {
            question_every: params.question_every,
        });
    let (calls, mut commands) = mpsc::unbounded_channel();
    shared.calls.lock().insert(session.clone(), calls);
    let _registered = Registered { shared, session };
    // The synthetic journal has one owner for the lifetime of this follow.
    let (_retire, changes) = tokio::sync::watch::channel(0);
    let origin = crate::DirectoryRoute::new(Arc::new(AtomicBool::new(true)), changes);
    let connected = Batch::now(vec![
        Signal::Connected,
        Signal::FollowOrigin(Arc::new(origin)),
        Signal::Lineage(Arc::clone(&session.id)),
    ]);
    if out.send(connected).await.is_err() {
        return;
    }
    let mut batch = Vec::with_capacity(REPLAY_BATCH);
    while usize::try_from(journal.seq()).unwrap_or(usize::MAX) < params.replay_events {
        let event = journal.persisted();
        if event.seq > after {
            batch.push(Signal::Event(Box::new(event)));
        }
        if batch.len() == REPLAY_BATCH {
            if out
                .send(Batch::now(std::mem::take(&mut batch)))
                .await
                .is_err()
            {
                return;
            }
            batch.reserve(REPLAY_BATCH);
            delivered.store(journal.seq(), Ordering::Release);
        }
    }
    batch.push(Signal::Event(Box::new(live_frame(&journal))));
    if out.send(Batch::now(batch)).await.is_err() {
        return;
    }
    delivered.store(journal.seq(), Ordering::Release);
    journal.go_live();

    let mut tick = tokio::time::interval(BATCH_EVERY);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let (mut owed, mut last) = (0.0, Instant::now());
    loop {
        tick.tick().await;
        let now = Instant::now();
        // a slow consumer must not make the next batch a flood.
        owed +=
            (params.events_per_sec * (now - last).as_secs_f64()).min(params.events_per_sec / 10.0);
        last = now;
        let mut batch = Vec::new();
        // commands come first, so a decision is not behind a flood.
        let mut replies = Vec::new();
        while let Ok(Call { command, reply }) = commands.try_recv() {
            let outcome = journal
                .handle(command, &params.client, &mut batch)
                .map_err(|why| RequestError::new(&why));
            replies.push((reply, outcome));
        }
        if shared.paused.load(Ordering::Acquire) {
            owed = 0.0;
        }
        while owed >= 1.0 {
            owed -= 1.0;
            journal.step(&mut batch, true);
        }
        if !batch.is_empty() {
            if out.send(Batch::now(batch)).await.is_err() {
                return;
            }
            delivered.store(journal.seq(), Ordering::Release);
        }
        // the events are on their way before the command is answered.
        for (reply, outcome) in replies {
            let _ = reply.send(outcome);
        }
    }
}

/// The frame that ends a replay, with the text streamed so far.
fn live_frame(journal: &Journal) -> Event {
    let mut frame = journal_frame();
    if let Some(live) = frame.live.as_mut() {
        journal.streamed().clone_into(&mut live.text);
    }
    frame
}

fn journal_frame() -> Event {
    serde_json::from_value(
        serde_json::json!({"seq": 0, "time": "2026-10-18T12:00:00+02:00",
        "type": "live", "live": {"status": {"activity": ""}, "controller": "", "text": ""}}),
    )
    .unwrap_or_else(|e| panic!("firehose live frame: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_in_a_hundred_summary_changes_close_a_session() {
        // cases that keep a session open for their whole run rely on it.
        let count = |status| (0..100).filter(|&roll| status_of(roll) == status).count();
        assert_eq!(count(SessionStatus::Idle), 50);
        assert_eq!(count(SessionStatus::Running), 35);
        assert_eq!(count(SessionStatus::Question), 12);
        assert_eq!(count(SessionStatus::Closed), 3);
    }
}
