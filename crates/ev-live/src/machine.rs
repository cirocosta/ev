//! A machine page's report: what one server's machine is doing, polled
//! while the page shows, as the old viewer's page polled it
//! (`144c5067:crates/ev-view/src/feed.rs`, `health`, every 3 seconds).
//!
//! Contract:
//!
//! - **The poll.** A [`MachineWatch`] asks the machine's server for its
//!   host facts and build (`GET /v1/info`) and for what runs on it
//!   (`GET /v1/server/machine`) at once, then every [`POLL_EVERY`] on
//!   the runtime's clock, and at once again on [`MachineWatch::refresh`]
//!   (a refresh during a poll waits for it to end, then rediscovers its
//!   route before starting a new poll). Its ticket completes only with
//!   that check's answer, including a discovery failure. Dropping the watch
//!   ends the task: a page nobody shows asks nothing.
//! - **A failed poll** keeps the last report on screen with the error
//!   (the old page's rule), and adds no sample.
//! - **The history** is a ring of [`SAMPLES`] samples (2 minutes at one
//!   a poll) of the load against the CPUs, the share of memory and of
//!   the disk in use, and the sessions at work (the machine's in the
//!   directory, as the old page tallied its listing). Each snapshot
//!   carries every chart's points already in the chart's unit box and
//!   the words of each row, so the window does no arithmetic and formats
//!   nothing.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use ev_client::{Host, MachineReport};
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::directory::{DirectorySnap, SessionStatus};
use crate::request::RequestError;
use crate::slot::{Slot, Wakes};
use crate::source::Source;

/// How often the page asks again.
pub const POLL_EVERY: Duration = Duration::from_secs(3);
/// How many samples a chart keeps: 2 minutes of polls.
pub const SAMPLES: usize = 40;

/// One chart of the host's rows: the line's points in the unit box (x
/// from 0 at the left to 1 at the right, the newest sample at the
/// right; y from 0 at the bottom to 1 at the top) and what the row says.
#[derive(Clone, Debug, PartialEq)]
pub struct Chart {
    pub points: Arc<[[f32; 2]]>,
    /// The row's value now, such as `1.2 of 8 CPUs`.
    pub value: Arc<str>,
    /// Changes with every new sample: the window lays the line again only
    /// then.
    pub rev: u64,
}

impl Default for Chart {
    fn default() -> Self {
        Self {
            points: Arc::from(Vec::new()),
            value: Arc::from(""),
            rev: 0,
        }
    }
}

/// What a machine page shows, immutable and shared.
#[derive(Clone, Debug, Default)]
pub struct MachineHealth {
    /// A poll has ended, well or not.
    pub polled: bool,
    /// The host facts of the last poll that had them.
    pub host: Option<Arc<Host>>,
    pub load: Chart,
    pub memory: Chart,
    pub disk: Chart,
    pub sessions: Chart,
    /// The system, architecture and uptime: `macos/arm64 · up 3d 4h`.
    pub detail: Arc<str>,
    /// `Server build X`, and whether it is the last one known.
    pub build: Arc<str>,
    /// What runs on the machine, as last answered.
    pub report: Option<Arc<MachineReport>>,
    /// Why the last poll failed, with the last report kept.
    pub error: Option<Arc<str>>,
    /// A poll is on its way.
    pub polling: bool,
    /// Counts the polls that ended.
    pub polls: u64,
    /// The newest explicit refresh whose discovery and poll ended. A
    /// poll already running when it was requested cannot complete it.
    pub refreshed: u64,
    /// The memory endpoint selected by the latest explicit check, or
    /// its definite binding failure. Periodic polls do not replace it.
    pub memory_connection: Option<Result<Arc<crate::MemoryConnection>, RequestError>>,
}

/// One answer's values for the charts.
#[derive(Copy, Clone, Debug, PartialEq)]
struct Sample {
    /// The load against the CPUs.
    load: f32,
    memory: Option<f32>,
    disk: Option<f32>,
    sessions: f32,
}

/// The poll's state on the runtime.
#[derive(Default)]
struct State {
    samples: VecDeque<Sample>,
    snap: MachineHealth,
    /// The build of the last poll that said it.
    build: String,
}

impl State {
    /// Folds one poll's answers into the snapshot.
    fn apply(
        &mut self,
        info: Result<ev_client::Info, RequestError>,
        report: Result<MachineReport, RequestError>,
        tally: Tally,
    ) {
        let snap = &mut self.snap;
        snap.polled = true;
        snap.polling = false;
        snap.polls += 1;
        let host_error = match info {
            Ok(info) => {
                if !info.build.is_empty() {
                    self.build = info.build;
                }
                snap.build = build_label(&self.build, false).into();
                match info.host {
                    Some(host) => {
                        self.samples.push_back(Sample {
                            load: share(host.load1, f64::from(host.cpus.max(1))),
                            memory: used(&host),
                            disk: host.disk.as_ref().and_then(disk_share),
                            sessions: share(f64::from(tally.total()), 1.0),
                        });
                        while self.samples.len() > SAMPLES {
                            self.samples.pop_front();
                        }
                        let rev = snap.polls;
                        snap.load = chart(&self.samples, |s| Some(s.load), rev, load_value(&host));
                        snap.memory = chart(&self.samples, |s| s.memory, rev, memory_value(&host));
                        snap.disk = chart(&self.samples, |s| s.disk, rev, disk_value(&host));
                        snap.sessions = chart(
                            &self.samples,
                            |s| Some(s.sessions),
                            rev,
                            tally.words(host.shells),
                        );
                        snap.detail = detail(&host).into();
                        snap.host = Some(Arc::new(host));
                        None
                    }
                    None => Some("this server does not report its machine".to_owned()),
                }
            }
            Err(error) => {
                snap.build = build_label(&self.build, true).into();
                Some(error.to_string())
            }
        };
        let report_error = match report {
            Ok(report) => {
                snap.report = Some(Arc::new(report));
                None
            }
            Err(error) => Some(error.to_string()),
        };
        snap.error = host_error.or(report_error).map(Arc::from);
    }
}

/// The sessions of a machine at work, by status, from the directory.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
struct Tally {
    running: u32,
    waiting: u32,
    idle: u32,
}

impl Tally {
    fn of(directory: &DirectorySnap, machine: &str) -> Self {
        let mut tally = Self::default();
        for summary in directory.rows.iter().filter(|s| *s.key.machine == *machine) {
            match summary.status {
                SessionStatus::Running => tally.running += 1,
                SessionStatus::Approval | SessionStatus::Question => tally.waiting += 1,
                SessionStatus::Idle => tally.idle += 1,
                SessionStatus::Closed => {}
            }
        }
        tally
    }

    fn total(self) -> u32 {
        self.running + self.waiting + self.idle
    }

    /// `1 running, 2 idle, 3 shells`, zeros left out; `none`.
    fn words(self, shells: u32) -> Arc<str> {
        let shell = if shells == 1 { "shell" } else { "shells" };
        let parts: Vec<String> = [
            (self.running, "running"),
            (self.waiting, "waiting"),
            (self.idle, "idle"),
            (shells, shell),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, name)| format!("{n} {name}"))
        .collect();
        if parts.is_empty() {
            "none".into()
        } else {
            parts.join(", ").into()
        }
    }
}

#[allow(clippy::cast_possible_truncation)] // a share of a chart
fn share(part: f64, whole: f64) -> f32 {
    (part / whole) as f32
}

/// The share of memory in use, when the machine reports what is
/// available.
#[allow(clippy::cast_precision_loss)] // a share needs no precision
fn used(host: &Host) -> Option<f32> {
    (host.mem_total > 0 && host.mem_available > 0 && host.mem_available <= host.mem_total).then(
        || {
            share(
                (host.mem_total - host.mem_available) as f64,
                host.mem_total as f64,
            )
        },
    )
}

#[allow(clippy::cast_precision_loss)] // a share needs no precision
fn disk_share(disk: &ev_client::Disk) -> Option<f32> {
    (disk.total > 0 && disk.available <= disk.total)
        .then(|| share((disk.total - disk.available) as f64, disk.total as f64))
}

/// The points of the samples `value` has, the newest at the right: a
/// share of 1 fills the box, unless one went higher. A flat series (one
/// sample, or all alike) is a line at mid-height: its height would say
/// nothing the value beside it does not, and at the top or the bottom
/// it reads as a full or an empty box.
#[allow(clippy::cast_precision_loss)] // at most 40 samples
fn chart(
    samples: &VecDeque<Sample>,
    value: impl Fn(&Sample) -> Option<f32>,
    rev: u64,
    words: Arc<str>,
) -> Chart {
    let values: Vec<f32> = samples.iter().filter_map(&value).collect();
    let top = values.iter().copied().fold(1.0f32, f32::max);
    let flat = values
        .windows(2)
        .all(|w| (w[0] - w[1]).abs() <= f32::EPSILON);
    let n = values.len();
    let step = 1.0 / (SAMPLES - 1) as f32;
    let points = values
        .iter()
        .enumerate()
        .map(|(at, v)| {
            let y = if flat { 0.5 } else { (v / top).clamp(0.0, 1.0) };
            [1.0 - (n - 1 - at) as f32 * step, y]
        })
        .collect();
    Chart {
        points,
        value: words,
        rev,
    }
}

fn load_value(host: &Host) -> Arc<str> {
    let cpus = if host.cpus == 1 { "CPU" } else { "CPUs" };
    format!("{:.1} of {} {cpus}", host.load1, host.cpus).into()
}

fn memory_value(host: &Host) -> Arc<str> {
    match used(host) {
        Some(_) => format!(
            "{} of {} GB",
            gigabytes(host.mem_total - host.mem_available),
            gigabytes(host.mem_total)
        ),
        None if host.mem_total > 0 => format!("{} GB, use not reported", gigabytes(host.mem_total)),
        None => "not reported".to_owned(),
    }
    .into()
}

fn disk_value(host: &Host) -> Arc<str> {
    match host.disk.as_ref() {
        Some(disk) if disk_share(disk).is_some() => format!(
            "{} of {} GiB \u{b7} {} GiB available",
            gigabytes(disk.total - disk.available),
            gigabytes(disk.total),
            gigabytes(disk.available)
        )
        .into(),
        Some(_) => "capacity not reported".into(),
        None => "not reported".into(),
    }
}

/// `macos/arm64 · up 3d 4h`.
fn detail(host: &Host) -> String {
    let mut parts = vec![format!("{}/{}", host.os, host.arch)];
    if host.uptime > 0 {
        parts.push(format!("up {}", uptime(host.uptime)));
    }
    parts.join(" \u{b7} ")
}

/// `Server build X`, marked when the server did not answer.
fn build_label(build: &str, disconnected: bool) -> String {
    let shown = if build.is_empty() { "unknown" } else { build };
    let suffix = match (disconnected, build.is_empty()) {
        (true, false) => " \u{b7} last-known (disconnected)",
        (true, true) => " \u{b7} disconnected",
        (false, _) => "",
    };
    format!("Server build {shown}{suffix}")
}

/// Bytes as gigabytes with one decimal: `3.5`.
#[allow(clippy::cast_precision_loss)] // shown with one decimal
fn gigabytes(n: u64) -> String {
    format!("{:.1}", n as f64 / (1u64 << 30) as f64)
}

/// An uptime in its two largest units: `37d 4h`, `5h 12m`, `8m`.
fn uptime(seconds: u64) -> String {
    let (d, h, m) = (
        seconds / 86_400,
        seconds % 86_400 / 3600,
        seconds % 3600 / 60,
    );
    match (d, h) {
        (0, 0) => format!("{m}m"),
        (0, _) => format!("{h}h {m}m"),
        _ => format!("{d}d {h}h"),
    }
}

/// A machine page's watch: see the module. Dropping it ends its task.
pub struct MachineWatch {
    slot: Slot<MachineHealth>,
    machine: Arc<str>,
    refresh: watch::Sender<u64>,
    cancel: CancellationToken,
}

impl Drop for MachineWatch {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl MachineWatch {
    pub(crate) fn start(
        source: Arc<dyn Source>,
        (tasks, handle, wakes): (&TaskTracker, &Handle, &Wakes),
        directory: Slot<DirectorySnap>,
        cancel: CancellationToken,
        machine: Arc<str>,
    ) -> Self {
        let slot = Slot::new(Arc::new(MachineHealth::default()), wakes);
        // a watch exists while its page shows: each poll wakes the window
        slot.watch(true);
        let (refresh, asks) = watch::channel(0);
        tasks.spawn_on(
            run(
                source,
                Arc::clone(&machine),
                directory,
                slot.clone(),
                asks,
                cancel.clone(),
            ),
            handle,
        );
        Self {
            slot,
            machine,
            refresh,
            cancel,
        }
    }

    /// The newest report.
    pub fn slot(&self) -> &Slot<MachineHealth> {
        &self.slot
    }

    pub fn machine(&self) -> &Arc<str> {
        &self.machine
    }

    /// Asks for the next periodic health sample now, without rediscovery.
    /// Used by synthetic chart fixtures and poll measurements.
    pub fn poll(&self) {
        self.refresh.send_modify(|_| {});
    }

    /// Rediscovers the machine and asks again, after a poll already on
    /// its way ends. The returned ticket completes in
    /// [`MachineHealth::refreshed`]. Repeated requests coalesce.
    pub fn refresh(&self) -> u64 {
        let mut ticket = 0;
        self.refresh.send_modify(|next| {
            *next += 1;
            ticket = *next;
        });
        ticket
    }
}

/// Polls until the watch is dropped.
async fn run(
    source: Arc<dyn Source>,
    machine: Arc<str>,
    directory: Slot<DirectorySnap>,
    slot: Slot<MachineHealth>,
    mut asks: watch::Receiver<u64>,
    cancel: CancellationToken,
) {
    let mut state = State::default();
    loop {
        // capture before discovery or either request starts: an older
        // answer cannot finish a click made while it was on its way
        let ticket = *asks.borrow_and_update();
        let refresh = ticket > state.snap.refreshed;
        if state.snap.polled {
            state.snap.polling = true;
            slot.publish(Arc::new(state.snap.clone()));
        }
        let answers = async {
            let connection = if refresh {
                match source.refresh_machine(Arc::clone(&machine)).await {
                    Ok(()) => match Arc::clone(&source).bind_memory(Arc::clone(&machine)).await {
                        Ok(connection) => Some(Ok(connection)),
                        Err(error) => {
                            return (Err(error.clone()), Err(error.clone()), Some(Err(error)));
                        }
                    },
                    Err(error) => {
                        return (Err(error.clone()), Err(error.clone()), Some(Err(error)));
                    }
                }
            } else {
                None
            };
            let (info, report) = tokio::join!(
                source.info(Arc::clone(&machine)),
                source.machine_report(Arc::clone(&machine))
            );
            (info, report, connection)
        };
        let (info, report, connection) = tokio::select! {
            () = cancel.cancelled() => return,
            answers = answers => answers,
        };
        let tally = Tally::of(&directory.load(), &machine);
        state.apply(info, report, tally);
        state.snap.refreshed = ticket;
        if refresh {
            state.snap.memory_connection = connection;
        }
        slot.publish(Arc::new(state.snap.clone()));
        tokio::select! {
            () = cancel.cancelled() => return,
            () = tokio::time::sleep(POLL_EVERY) => {}
            ask = asks.changed() => if ask.is_err() { return },
        }
    }
}

#[cfg(test)]
#[path = "machine_refresh_tests.rs"]
mod refresh_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// A server whose machine answers with a load of `load`, or fails
    /// while `down`.
    struct Fake {
        polls: Arc<AtomicUsize>,
        down: Arc<AtomicBool>,
    }

    impl Source for Fake {
        fn follow(
            &self,
            _: crate::SessionKey,
            _: u64,
            _: CancellationToken,
            _: tokio::sync::mpsc::Sender<crate::Batch>,
        ) -> crate::BoxFuture<'static, ()> {
            Box::pin(async {})
        }

        fn watch(
            &self,
            _: CancellationToken,
            _: tokio::sync::mpsc::Sender<crate::directory::DirectoryUpdate>,
        ) -> crate::BoxFuture<'static, ()> {
            Box::pin(async {})
        }

        fn info(
            &self,
            _: Arc<str>,
        ) -> crate::BoxFuture<'static, Result<ev_client::Info, RequestError>> {
            let n = self.polls.fetch_add(1, Ordering::SeqCst);
            let down = self.down.load(Ordering::SeqCst);
            Box::pin(async move {
                if down {
                    return Err(RequestError::new("connection refused"));
                }
                let info = serde_json::json!({
                    "api": 4, "name": "alpha", "build": "b1", "defaults": {},
                    "host": {"os": "macos", "arch": "arm64", "cpus": 8,
                        "load1": 2.0 + f64::from(u32::try_from(n).unwrap_or(0)), "mem_total": 16u64 << 30,
                        "mem_available": 4u64 << 30, "uptime": 90_000,
                        "disk": {"path": "/", "total": 100u64 << 30, "available": 25u64 << 30}},
                });
                Ok(serde_json::from_value(info).expect("an info"))
            })
        }

        fn machine_report(
            &self,
            _: Arc<str>,
        ) -> crate::BoxFuture<'static, Result<MachineReport, RequestError>> {
            Box::pin(async { Ok(MachineReport::default()) })
        }
    }

    fn start() -> (MachineWatch, Arc<AtomicUsize>, Arc<AtomicBool>, TaskTracker) {
        let (polls, down) = (
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicBool::new(false)),
        );
        let source = Arc::new(Fake {
            polls: Arc::clone(&polls),
            down: Arc::clone(&down),
        });
        let wakes = Wakes::new(|| {});
        let tasks = TaskTracker::new();
        let directory = Slot::new(Arc::new(DirectorySnap::empty()), &wakes);
        let watch = MachineWatch::start(
            source,
            (&tasks, &Handle::current(), &wakes),
            directory,
            CancellationToken::new(),
            "alpha".into(),
        );
        (watch, polls, down, tasks)
    }

    /// The next snapshot after `seen` that ended a poll.
    async fn next_poll(slot: &Slot<MachineHealth>, seen: &mut u64) -> Arc<MachineHealth> {
        loop {
            slot.changed(*seen).await;
            let (snap, generation) = slot.load_with_generation();
            *seen = generation;
            if !snap.polling {
                return snap;
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_page_polls_every_three_seconds_and_keeps_two_minutes() {
        let (watch, polls, _down, _tasks) = start();
        let mut seen = 0;
        let first = next_poll(watch.slot(), &mut seen).await;
        assert_eq!(first.load.value.as_ref(), "2.0 of 8 CPUs");
        assert_eq!(first.memory.value.as_ref(), "12.0 of 16.0 GB");
        assert_eq!(first.detail.as_ref(), "macos/arm64 \u{b7} up 1d 1h");
        assert_eq!(first.build.as_ref(), "Server build b1");
        // one sample is a flat series: mid-height, whatever its value
        assert_eq!(first.load.points.as_ref(), [[1.0, 0.5]]);
        let second = next_poll(watch.slot(), &mut seen).await;
        // a load of 2, then 3, on 8 CPUs: a quarter of the box, then more
        assert!((second.load.points[0][1] - 0.25).abs() < 1e-6);
        assert!((second.load.points[1][1] - 0.375).abs() < 1e-6);
        // the memory in use does not move: its line is at mid-height
        assert!(
            second
                .memory
                .points
                .iter()
                .all(|p| (p[1] - 0.5).abs() < 1e-6)
        );
        let started = tokio::time::Instant::now();
        // 46 polls in all, 6 more than the ring keeps
        for _ in 0..44 {
            next_poll(watch.slot(), &mut seen).await;
        }
        assert_eq!(started.elapsed(), POLL_EVERY * 44, "one poll every 3 s");
        let snap = watch.slot().load();
        assert_eq!(snap.load.points.len(), SAMPLES, "the ring keeps 40");
        assert!(snap.load.points[0][0].abs() < 1e-6);
        assert!((snap.load.points[SAMPLES - 1][0] - 1.0).abs() < 1e-6);
        assert_eq!(polls.load(Ordering::SeqCst), 46);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_poll_keeps_the_last_report_with_the_error_and_refresh_asks_now() {
        let (watch, polls, down, _tasks) = start();
        let mut seen = 0;
        let first = next_poll(watch.slot(), &mut seen).await;
        down.store(true, Ordering::SeqCst);
        let asked = tokio::time::Instant::now();
        watch.refresh();
        let failed = next_poll(watch.slot(), &mut seen).await;
        assert_eq!(asked.elapsed(), Duration::ZERO, "not the next poll's time");
        assert_eq!(polls.load(Ordering::SeqCst), 2, "refresh asked at once");
        assert!(
            failed
                .error
                .as_deref()
                .is_some_and(|e| e.contains("connection refused"))
        );
        assert_eq!(failed.load, first.load, "the last report stays, no sample");
        assert_eq!(
            failed.build.as_ref(),
            "Server build b1 \u{b7} last-known (disconnected)"
        );
        down.store(false, Ordering::SeqCst);
        let back = next_poll(watch.slot(), &mut seen).await;
        assert_eq!(back.error, None);
        assert_eq!(back.load.points.len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_dropped_watch_asks_nothing_more() {
        let (watch, polls, _down, tasks) = start();
        let mut seen = 0;
        next_poll(watch.slot(), &mut seen).await;
        drop(watch);
        tasks.close();
        tasks.wait().await;
        tokio::time::sleep(POLL_EVERY * 10).await;
        assert_eq!(polls.load(Ordering::SeqCst), 1);
    }
}
