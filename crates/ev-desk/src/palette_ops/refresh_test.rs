//! Synthetic remote replies, staged before each headless mailbox drain.

use std::cell::Cell;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::render::NullRenderer;
use ev_draw::text::{FixedShaper, ShapeCache, Shaper};
use ev_host::{Appearance, Script, WindowId, WindowOptions};
use ev_live::{
    Batch, BoxFuture, DirectoryListing, DirectoryStatus, RequestError, SessionKey, Source,
};
use ev_protocol::FileEntry;
use ev_ui::{App, Context, Driver, NullPresenter, Ui, surface::Pool};
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

use crate::app::{Desk, Setup};
use crate::palette::{Files, Palette, Scope};
use crate::wiring::{Asked, Mail};

const WAIT: Duration = Duration::from_secs(10);
const FOLDERS: usize = 20;

// No transport or follow traffic. The Hub wraps the staged replies exactly
// as it wraps responses from a remote source.
#[derive(Default)]
struct Remote {
    listing: Mutex<Option<Result<DirectoryListing, RequestError>>>,
    directory: Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<ev_live::DirectoryUpdate>>>,
}

impl Source for Remote {
    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<ev_live::DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        let updates = self.directory.lock().unwrap().take();
        Box::pin(async move {
            let Some(mut updates) = updates else {
                cancel.cancelled().await;
                return;
            };
            loop {
                let update = tokio::select! {
                    () = cancel.cancelled() => return,
                    update = updates.recv() => update,
                };
                let Some(update) = update else {
                    return;
                };
                if out.send(update).await.is_err() {
                    return;
                }
            }
        })
    }

    fn follow(
        &self,
        _: SessionKey,
        _: u64,
        cancel: CancellationToken,
        _: Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(cancel.cancelled_owned())
    }

    fn list_dir(
        &self,
        _: SessionKey,
        path: String,
    ) -> BoxFuture<'static, Result<DirectoryListing, RequestError>> {
        let reply = self.listing.lock().unwrap().take().expect("staged listing");
        if let Ok(listing) = &reply {
            assert_eq!(listing.path, path);
        }
        Box::pin(async { reply })
    }

    fn file_status(
        &self,
        _: SessionKey,
        path: String,
    ) -> BoxFuture<'static, Result<DirectoryStatus, RequestError>> {
        Box::pin(async move {
            Ok(DirectoryStatus {
                path,
                entries: [("seed.rs".into(), "M".into())].into(),
            })
        })
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Stages {
    listing: Duration,
    paths: Duration,
    slot: Duration,
    drain: Duration,
    listings: usize,
    projections: usize,
    slots: usize,
}

thread_local! {
    static MEASURE: Cell<Option<Stages>> = const { Cell::new(None) };
}

#[derive(Clone, Copy)]
pub(crate) enum Stage {
    Listing,
    Paths,
    Slot,
}

pub(crate) fn start() -> Option<Instant> {
    MEASURE.get().is_some().then(Instant::now)
}

pub(crate) fn record(start: Option<Instant>, stage: Stage) {
    if let Some(start) = start {
        let elapsed = start.elapsed();
        let mut sample = MEASURE.get().unwrap();
        let (total, count) = match stage {
            Stage::Listing => (&mut sample.listing, &mut sample.listings),
            Stage::Paths => (&mut sample.paths, &mut sample.projections),
            Stage::Slot => (&mut sample.slot, &mut sample.slots),
        };
        *total += elapsed;
        *count += 1;
        MEASURE.set(Some(sample));
    }
}

struct MailOnly(Desk, Option<Stages>);

impl App for MailOnly {
    fn build(&mut self, ui: &mut Ui) {
        MEASURE.set(Some(Stages::default()));
        let start = Instant::now();
        self.0.handle_mail(ui, &mut Vec::new());
        let elapsed = start.elapsed();
        let mut stages = MEASURE.take().unwrap();
        stages.drain = elapsed;
        self.1 = Some(stages);
    }

    fn wake(&mut self) -> bool {
        self.0.inbox.waiting()
    }
}

struct Fixture {
    script: Script<Driver<MailOnly, NullPresenter>>,
    window: WindowId,
    key: SessionKey,
    remote: Arc<Remote>,
    per_folder: usize,
}

#[test]
fn quit_snapshot_advances_receipt_for_unremembered_arrangement() {
    let mut fixture = Fixture::new(1);
    let desk = fixture.desk();
    let dir = tempfile::tempdir().unwrap();
    let (persist, _) =
        crate::persist::Persist::open(crate::record::Records::new(dir.path())).unwrap();
    desk.persist = Some(persist);
    desk.tabs_dirty = false;
    desk.remember_for_quit();
    let (previous, result) = desk
        .persist
        .as_ref()
        .unwrap()
        .flush_handle()
        .flush_generation();
    result.unwrap();
    desk.tabs_dirty = true;
    desk.remember_for_quit();
    assert!(!desk.tabs_dirty);
    assert!(desk.persist.as_ref().unwrap().generation() > previous);
    drop(desk.persist.take());
}

fn test_window<A: App>(
    remote: Arc<Remote>,
    wrap: impl FnOnce(Desk) -> A,
) -> Script<Driver<A, NullPresenter>> {
    let heap = Arc::new(HeapBlocks::new());
    let arena = Arena::new(heap.clone(), 1 << 16);
    let atlas = Atlas::default();
    let shaper: Arc<dyn Shaper> = Arc::new(FixedShaper);
    Script::with_waker(|waker| {
        let cx = Context {
            shaper: shaper.clone(),
            shapes: Arc::new(ShapeCache::new(1 << 16)),
            atlas: atlas.clone(),
            arena: arena.clone(),
            pool: Arc::new(Pool::inline(shaper.clone(), atlas.clone(), arena.clone())),
            scale: 1.0,
            appearance: Appearance::Dark,
            waker,
        };
        let desk = Desk::new(&cx, Setup::new(remote));
        let theme = desk.theme();
        let presenter = NullPresenter(NullRenderer::new(arena.clone(), heap, atlas.clone()));
        Driver::new(
            wrap(desk),
            presenter,
            shaper,
            atlas,
            arena,
            WindowOptions::default(),
            theme,
        )
    })
}

/// Change 100 existing sessions, keeping machine metadata unchanged.
const PALETTE_SESSIONS: usize = 1_100;

fn palette_listing(updated: bool) -> ev_live::DirectoryUpdate {
    use ev_live::{DirectoryUpdate, SessionStatus, Summary};
    DirectoryUpdate::Listing {
        machine: "mac".into(),
        sessions: (0..PALETTE_SESSIONS)
            .map(|i| Summary {
                key: SessionKey::new("mac", &i.to_string()),
                title: if updated && i >= 1_000 {
                    if i == 1_000 { "Quit" } else { "updated" }
                } else {
                    "other"
                }
                .into(),
                status: SessionStatus::Idle,
                updated_ms: 0,
                parent: None,
                depth: 0,
                cwd: "/work".into(),
                activity: "".into(),
                last_turn: None,
                extra: None,
            })
            .collect(),
    }
}

/// Wait for the hub's publication without delivering a UI wake or frame.
fn wait_listing(
    runtime: &tokio::runtime::Runtime,
    slot: &ev_live::Slot<ev_live::DirectorySnap>,
    updated: bool,
) -> Arc<ev_live::DirectorySnap> {
    runtime.block_on(async {
        tokio::time::timeout(WAIT, async {
            loop {
                let generation = slot.generation();
                let snapshot = slot.load();
                // Slot::publish swaps the snapshot before incrementing
                // its generation. Wait for the complete publication.
                if snapshot.generation == generation
                    && snapshot.rows.len() == PALETTE_SESSIONS
                    && snapshot.rows.iter().any(|row| row.title.as_ref() == "Quit") == updated
                {
                    break snapshot;
                }
                slot.changed(generation).await;
            }
        })
        .await
        .expect("directory listing published")
    })
}

#[test]
fn queued_enter_uses_the_directory_of_the_adopting_frame() {
    use ev_host::{Event, Key, KeyEvent, KeyState, TextEvent, Time, code};

    let (updates, receive) = tokio::sync::mpsc::unbounded_channel();
    let remote = Remote {
        directory: Mutex::new(Some(receive)),
        ..Remote::default()
    };
    let mut script = test_window(Arc::new(remote), |desk| desk);
    let window = script.windows()[0];
    let size = (1000., 760.);
    script.send(window, Event::Focus(true));
    assert!(script.resize(window, size, 1.0));

    // Publish through the directory task, not directly into its slot:
    // the initial sidebar filter reply is another real publisher and can
    // overwrite a manually staged snapshot with an empty directory.
    let slot = script.handler().app().wiring.directory().clone();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    updates.send(palette_listing(false)).unwrap();
    let initial = wait_listing(&runtime, &slot, false);
    assert!(script.resize(window, size, 1.0));
    let desk = script.handler_mut().app_mut();
    assert_eq!(desk.sidebar.snapshot().generation, initial.generation);
    desk.toggle_palette(Scope::All);
    desk.palette_mut().unwrap().settle();
    assert!(script.resize(window, size, 1.0));

    let rank = park_work(script.handler().app().palette().unwrap(), "rank");
    script.send(
        window,
        Event::Text(TextEvent::Commit("quit".to_owned()), Time::default()),
    );
    script.send(
        window,
        Event::Key(KeyEvent::new(KeyState::Down, Key::Enter).with_code(code::RETURN)),
    );
    assert!(script.frame(window));
    rank.next();
    rank.release.send(()).unwrap();

    // Finish the old search without servicing its wake. The next frame
    // gets both a completed search and the newer sidebar snapshot.
    let palette = script.handler().app().palette().unwrap();
    let deadline = Instant::now() + WAIT;
    while !palette.ready() {
        assert!(Instant::now() < deadline, "search did not finish");
        std::thread::yield_now();
    }
    let build = park_work(palette, "build");
    updates.send(palette_listing(true)).unwrap();
    // Do not deliver a wake or a frame until the new directory is in
    // the slot, while the old completed rank still waits for adoption.
    let newer = wait_listing(&runtime, &slot, true);
    assert!(
        Arc::ptr_eq(&initial.machines, &newer.machines),
        "only session rows changed"
    );
    assert!(script.resize(window, size, 1.0));
    let desk = script.handler_mut().app_mut();
    assert_eq!(desk.sidebar.snapshot().generation, newer.generation);
    assert!(
        !desk.quit_requested(),
        "ran Quit from the previous snapshot"
    );
    let palette = desk
        .palette_mut()
        .expect("Enter must wait for the new session");
    build.next();
    build.release.send(()).unwrap();
    palette.settle();
    assert!(script.resize(window, size, 1.0));
    let desk = script.handler().app();
    assert!(!desk.quit_requested());
    assert_eq!(desk.active_key(), Some(&SessionKey::new("mac", "1000")));
}

impl Fixture {
    fn new(per_folder: usize) -> Self {
        let remote = Arc::new(Remote::default());
        let key = SessionKey::new("synthetic-remote", "workspace");
        let script = test_window(Arc::clone(&remote), |desk| MailOnly(desk, None));
        let window = script.windows()[0];
        let mut fixture = Self {
            script,
            window,
            key,
            remote,
            per_folder,
        };
        fixture.queue(DirectoryListing {
            path: String::new(),
            entries: (0..FOLDERS)
                .map(|i| entry(format!("dir-{i:02}"), true))
                .collect(),
            truncated: false,
            git_deferred: false,
        });
        for i in 0..FOLDERS {
            fixture.queue_folder(i, "seed.rs", false);
        }
        fixture.drain();
        let key = fixture.key.clone();
        let desk = fixture.desk();
        let mut palette = Palette::with_waker(desk.cx.waker.clone(), Vec::new(), Scope::Files);
        palette.context = Some(key);
        desk.palette = Some(palette);
        desk.palette_sync_files(true);
        fixture.palette().settle();
        fixture
    }

    fn desk(&mut self) -> &mut Desk {
        &mut self.script.handler_mut().app_mut().0
    }

    fn palette(&mut self) -> &mut Palette {
        self.desk().palette.as_mut().unwrap()
    }

    fn queue_folder(&mut self, folder: usize, name: &str, truncated: bool) -> u64 {
        self.queue(DirectoryListing {
            path: format!("dir-{folder:02}"),
            entries: std::iter::once(entry(name.to_owned(), false))
                .chain((1..self.per_folder).map(|i| entry(format!("file-{i:03}.rs"), false)))
                .collect(),
            truncated,
            git_deferred: false,
        })
    }

    fn queue(&mut self, listing: DirectoryListing) -> u64 {
        let path = listing.path.clone();
        *self.remote.listing.lock().unwrap() = Some(Ok(listing));
        let key = self.key.clone();
        let desk = self.desk();
        let (ticket, refresh) = desk
            .files
            .entry(key.clone())
            .or_default()
            .ask(&path, true)
            .unwrap();
        let (tx, rx) = mpsc::channel();
        desk.hub()
            .list_dir_routed(&key, &path, refresh, move |reply| tx.send(reply).unwrap());
        let reply = rx.recv_timeout(WAIT).expect("listing reply");
        desk.inbox.push(
            Mail::Listing(Asked { key, ticket }, path, reply),
            &desk.cx.waker,
        );
        ticket
    }

    fn drain(&mut self) -> Stages {
        self.script.wake_pending();
        assert!(self.script.frame(self.window));
        self.script
            .handler_mut()
            .app_mut()
            .1
            .take()
            .expect("mailbox drain")
    }

    fn queue_badge(&mut self, folder: usize, ticket: u64) {
        let key = self.key.clone();
        let path = format!("dir-{folder:02}");
        let desk = self.desk();
        let (tx, rx) = mpsc::channel();
        desk.hub()
            .file_status_for_listing(&key, &path, None, move |reply| {
                tx.send(reply).unwrap();
            });
        let reply = rx.recv_timeout(WAIT).expect("badge reply");
        desk.inbox.push(
            Mail::Status(Asked { key, ticket }, path, reply),
            &desk.cx.waker,
        );
    }
}

fn entry(name: String, directory: bool) -> FileEntry {
    FileEntry {
        name,
        directory,
        git_status: String::new(),
    }
}

#[test]
fn a_refused_picker_read_does_not_project_or_submit_names() {
    let mut fixture = Fixture::new(500);
    let key = fixture.key.clone();
    let path = "extra";
    // Give the unchanged 10k-name catalog one reachable, uncached folder.
    let mut entries: Vec<_> = (0..FOLDERS)
        .map(|i| entry(format!("dir-{i:02}"), true))
        .collect();
    entries.push(entry(path.into(), true));
    fixture.queue(DirectoryListing {
        path: String::new(),
        entries,
        truncated: false,
        git_deferred: false,
    });
    fixture.drain();
    let (ticket, generation) = fixture
        .desk()
        .files
        .get_mut(&key)
        .unwrap()
        .ask_picker(path)
        .unwrap();
    let crawl = &mut fixture.desk().picker_crawl;
    crawl.reads.push((ticket, true));
    crawl.folders += 1;
    *fixture.remote.listing.lock().unwrap() =
        Some(Err(RequestError::new("too many file requests")));
    let desk = fixture.desk();
    let (tx, rx) = mpsc::channel();
    desk.hub()
        .list_dir_routed(&key, path, generation, move |reply| tx.send(reply).unwrap());
    desk.inbox.push(
        Mail::Listing(
            Asked { key, ticket },
            path.into(),
            rx.recv_timeout(WAIT).unwrap(),
        ),
        &desk.cx.waker,
    );
    let stages = fixture.drain();
    assert_eq!(
        (stages.listings, stages.projections, stages.slots),
        (1, 0, 0)
    );
    let desk = fixture.desk();
    assert!(desk.picker_crawl.retry_at.take().is_some());
    desk.palette_sync_files(true);
    assert_eq!(desk.picker_crawl.next, [path]);
}

#[test]
fn measures_each_stage_of_a_coalesced_drain() {
    let mut fixture = Fixture::new(10);
    let before = fixture.palette().file_submissions();
    let key = fixture.key.clone();
    let ticket = fixture.queue_folder(0, "seed.rs", false);
    let stages = fixture.drain();
    assert_eq!(
        (stages.listings, stages.projections, stages.slots),
        (1, 0, 0)
    );
    assert_eq!(
        fixture.desk().files[&key].listing_ticket("dir-00"),
        Some(ticket)
    );
    assert_eq!(fixture.palette().file_submissions(), before);

    assert_eq!(
        fixture.desk().files[&key].badge_status("dir-00", "seed.rs"),
        None
    );
    fixture.queue_badge(0, ticket);
    let stages = fixture.drain();
    assert_eq!(
        (stages.listings, stages.projections, stages.slots),
        (0, 0, 0)
    );
    assert_eq!(
        fixture.desk().files[&key].badge_status("dir-00", "seed.rs"),
        Some("M")
    );
    assert_eq!(fixture.palette().file_submissions(), before);

    for (folder, name) in [(0, "changed-a.rs"), (1, "changed-b.rs")] {
        fixture.queue_folder(folder, name, false);
    }
    let stages = fixture.drain();
    assert_eq!(
        (stages.listings, stages.projections, stages.slots),
        (2, 1, 1)
    );
    let palette = fixture.palette();
    assert_eq!(palette.file_submissions() - before, 1);
    palette.filter("changed");
    palette.settle();
    let rows: Vec<_> = (0..palette.len())
        .map(|i| palette.row(i).unwrap().label.as_str())
        .collect();
    assert_eq!(rows.len(), 2);
    assert!(rows.contains(&"changed-a.rs") && rows.contains(&"changed-b.rs"));
}

#[test]
fn backlogged_refresh_skips_b_and_shows_c_for_the_new_query() {
    let mut fixture = Fixture::new(500);
    let gate = park_builds(fixture.palette());

    let before = fixture.palette().file_submissions();
    fixture.queue_folder(0, "needle-a.rs", false);
    fixture.drain();
    let a = gate.next();
    assert_eq!(a, before + 1);
    fixture.queue_folder(0, "needle-b.rs", false);
    fixture.drain();
    assert_eq!(fixture.palette().file_submissions(), a + 1);
    fixture.palette().filter("needle");
    fixture.queue_folder(0, "needle-c.rs", true);
    fixture.drain();
    assert_eq!(fixture.palette().file_submissions(), a + 2);
    assert!(matches!(
        gate.arrived.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));

    gate.release.send(()).unwrap();
    assert_eq!(gate.next(), a + 2);
    // C is built but still parked. Neither A nor B can have published.
    assert!(!fixture.palette().ready());
    fixture.palette().poll();
    assert!((0..fixture.palette().len()).all(|i| {
        !fixture
            .palette()
            .row(i)
            .unwrap()
            .label
            .starts_with("needle-")
    }));
    gate.release.send(()).unwrap();
    poll_until(fixture.palette(), |p| {
        p.row(0).is_some_and(|row| row.label == "needle-c.rs")
    });
    assert!(matches!(
        gate.arrived.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    assert_eq!(fixture.palette().len(), 1);
    assert_eq!(fixture.palette().files, Files::Partial);
    assert_eq!(
        fixture.palette().count_line(),
        "Partial results: some folders were not fully listed."
    );

    fixture.palette().filter("no-match-xyz");
    poll_until(fixture.palette(), Palette::is_empty);
    assert!(fixture.palette().is_empty());
    assert_eq!(fixture.palette().note(), "No matches in partial results.");
}

fn poll_until(palette: &mut Palette, ready: impl Fn(&Palette) -> bool) {
    let deadline = Instant::now() + WAIT;
    while !ready(palette) {
        assert!(
            Instant::now() < deadline,
            "palette did not show the expected result"
        );
        palette.poll();
        std::thread::sleep(Duration::from_millis(1));
    }
}

pub(crate) struct BuildGate {
    arrived: mpsc::Receiver<u64>,
    pub(crate) release: mpsc::Sender<()>,
}

impl BuildGate {
    pub(crate) fn next(&self) -> u64 {
        self.arrived
            .recv_timeout(WAIT)
            .expect("palette worker parked before publish")
    }
}

fn park_builds(palette: &Palette) -> BuildGate {
    park_work(palette, "files")
}

pub(crate) fn park_work(palette: &Palette, target: &'static str) -> BuildGate {
    let (arrived, builds) = mpsc::channel();
    let (release, parked) = mpsc::channel();
    let parked = Mutex::new(parked);
    let owner = std::thread::current().id();
    palette.hook(Arc::new(move |kind, seq| {
        if kind == target && std::thread::current().id() != owner && arrived.send(seq).is_ok() {
            // Dropping the test's sender releases a parked worker on unwind.
            let _ = parked.lock().unwrap().recv();
        }
    }));
    BuildGate {
        arrived: builds,
        release,
    }
}

#[test]
#[ignore = "release-mode headless timings, not a latency gate"]
fn headless_refresh_timings() {
    const ROUNDS: usize = 200;
    const WARMUP: usize = 20;
    for (per_folder, backlog) in [(10, false), (500, false), (500, true)] {
        let mut fixture = Fixture::new(per_folder);
        let mut changed = Vec::with_capacity(ROUNDS);
        let mut prior = Vec::with_capacity(ROUNDS);
        let mut unchanged = Vec::with_capacity(ROUNDS);
        let mut badges = Vec::with_capacity(ROUNDS);
        for round in 0..WARMUP + ROUNDS {
            let gate = backlog.then(|| park_builds(fixture.palette()));
            for name in ["needle-a.rs", "needle-b.rs", "needle-c.rs"] {
                for folder in 0..2 {
                    fixture.queue_folder(folder, name, false);
                }
                let stages = fixture.drain();
                match (name, &gate) {
                    ("needle-a.rs", Some(gate)) => {
                        gate.next();
                    }
                    (_, None) => {
                        fixture.palette().settle();
                    }
                    _ => {}
                }
                if round >= WARMUP {
                    match name {
                        "needle-b.rs" => prior.push(stages),
                        "needle-c.rs" => changed.push(stages),
                        _ => {}
                    }
                }
            }
            drop(gate);
            fixture.palette().settle();
            let ticket = fixture.queue_folder(0, "needle-c.rs", false);
            let same = fixture.drain();
            fixture.queue_badge(0, ticket);
            let badge = fixture.drain();
            if round >= WARMUP {
                unchanged.push(same);
                badges.push(badge);
            }
        }
        let files = per_folder * FOLDERS;
        println!(
            "{files} files, {FOLDERS} folders, {ROUNDS} samples per case (after {WARMUP} warmups)"
        );
        for (label, samples) in [
            (
                if backlog {
                    "backlogged B, empty slot (2 replies)"
                } else {
                    "idle B (2 replies)"
                },
                prior,
            ),
            (
                if backlog {
                    "backlogged C, replacing B (2 replies)"
                } else {
                    "idle C (2 replies)"
                },
                changed,
            ),
            ("unchanged (1 reply) after settling", unchanged),
            ("badge-only (1 reply) after settling", badges),
        ] {
            println!("{label}");
            print_stages(&samples);
        }
    }
}

fn print_stages(samples: &[Stages]) {
    for (stage, duration) in [
        (
            "listing apply",
            (|s: &Stages| s.listing) as fn(&Stages) -> Duration,
        ),
        ("path projection", |s| s.paths),
        ("slot ask incl. drop", |s| s.slot),
        ("mailbox drain", |s| s.drain),
    ] {
        let mut times: Vec<_> = samples.iter().map(duration).collect();
        times.sort_unstable();
        let percentile =
            |p: usize| times[(times.len() * p).div_ceil(100) - 1].as_secs_f64() * 1000.0;
        let over = |ms| {
            times
                .iter()
                .filter(|t| **t > Duration::from_micros(ms))
                .count()
        };
        println!(
            "  {stage:20} p50/p95/p99/max ms {:8.4}/{:8.4}/{:8.4}/{:8.4}, >8.3/>16.7 ms {}/{}",
            percentile(50),
            percentile(95),
            percentile(99),
            percentile(100),
            over(8_300),
            over(16_700)
        );
    }
}
