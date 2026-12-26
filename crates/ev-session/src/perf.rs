//! Deterministic journals, timing, and allocation counts for the manual
//! server performance tests (`make server-perf`). Only the `perf` feature
//! compiles this; the tests themselves are ignored by default.
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::time::{Duration, Instant};

pub use crate::catalog::CACHE_FILE_NAME as SESSION_CATALOG_FILE;

pub mod alloc {
    //! A counting wrapper for the test executable's allocator. Counts
    //! are process wide, so run the perf tests on one test thread.
    #![allow(unsafe_code)]
    use std::alloc::{GlobalAlloc, Layout};
    use std::cell::Cell;
    use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering};

    /// Counts, split across threads: one shared counter serialized every
    /// allocation of parallel work, which made 4 threads slower than one.
    #[repr(align(128))]
    struct Shard {
        allocs: AtomicU64,
        bytes: AtomicU64,
        live: AtomicI64,
    }
    const SHARDS: usize = 64;
    static SHARDED: [Shard; SHARDS] = [const {
        Shard {
            allocs: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            live: AtomicI64::new(0),
        }
    }; SHARDS];
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    /// Live bytes as threads report them in steps of at least `STEP`,
    /// and their highest value since the last `reset_peak`.
    static REPORTED: AtomicI64 = AtomicI64::new(0);
    static PEAK: AtomicI64 = AtomicI64::new(0);
    const STEP: i64 = 64 << 10;
    thread_local! {
        static SHARD: Cell<usize> = const { Cell::new(usize::MAX) };
        static UNREPORTED: Cell<i64> = const { Cell::new(0) };
    }

    fn shard() -> &'static Shard {
        let index = SHARD
            .try_with(|shard| {
                if shard.get() == usize::MAX {
                    shard.set(NEXT.fetch_add(1, Ordering::Relaxed) % SHARDS);
                }
                shard.get()
            })
            .unwrap_or(0);
        &SHARDED[index]
    }

    /// Allocations (reallocations included) and the bytes they asked for.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct Count {
        pub allocs: u64,
        pub bytes: u64,
    }

    pub fn counted() -> Count {
        SHARDED.iter().fold(Count::default(), |count, shard| Count {
            allocs: count.allocs + shard.allocs.load(Ordering::Relaxed),
            bytes: count.bytes + shard.bytes.load(Ordering::Relaxed),
        })
    }

    /// Live heap bytes: what the program asked for and has not freed,
    /// without the allocator's own overhead.
    pub fn live() -> i64 {
        SHARDED
            .iter()
            .map(|shard| shard.live.load(Ordering::Relaxed))
            .sum()
    }

    /// The highest `live` since the last reset, give or take `STEP` bytes
    /// for each thread.
    pub fn peak() -> i64 {
        PEAK.load(Ordering::Relaxed)
    }

    pub fn reset_peak() {
        let live = live();
        REPORTED.store(live, Ordering::Relaxed);
        PEAK.store(live, Ordering::Relaxed);
    }

    fn count(size: usize) {
        let shard = shard();
        shard.allocs.fetch_add(1, Ordering::Relaxed);
        shard.bytes.fetch_add(size as u64, Ordering::Relaxed);
    }

    fn grow(delta: isize) {
        shard().live.fetch_add(delta as i64, Ordering::Relaxed);
        let _ = UNREPORTED.try_with(|unreported| {
            let pending = unreported.get() + delta as i64;
            if pending.abs() < STEP {
                unreported.set(pending);
                return;
            }
            unreported.set(0);
            let now = REPORTED.fetch_add(pending, Ordering::Relaxed) + pending;
            PEAK.fetch_max(now, Ordering::Relaxed);
        });
    }

    /// Install with `#[global_allocator]` around the allocator the server
    /// binary uses.
    pub struct Counting<A>(pub A);

    // SAFETY: every call goes to the wrapped allocator unchanged.
    unsafe impl<A: GlobalAlloc> GlobalAlloc for Counting<A> {
        #[expect(clippy::cast_possible_wrap, reason = "allocations fit in an isize")]
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            count(layout.size());
            grow(layout.size() as isize);
            // SAFETY: the caller upholds `alloc`'s contract.
            unsafe { self.0.alloc(layout) }
        }
        #[expect(clippy::cast_possible_wrap, reason = "allocations fit in an isize")]
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            count(layout.size());
            grow(layout.size() as isize);
            // SAFETY: the caller upholds `alloc_zeroed`'s contract.
            unsafe { self.0.alloc_zeroed(layout) }
        }
        #[expect(clippy::cast_possible_wrap, reason = "allocations fit in an isize")]
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            grow(-(layout.size() as isize));
            // SAFETY: the caller upholds `dealloc`'s contract.
            unsafe { self.0.dealloc(ptr, layout) }
        }
        #[expect(clippy::cast_possible_wrap, reason = "allocations fit in an isize")]
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            count(new_size);
            grow(new_size as isize - layout.size() as isize);
            // SAFETY: the caller upholds `realloc`'s contract.
            unsafe { self.0.realloc(ptr, layout, new_size) }
        }
    }
}

pub mod counters {
    //! Process-wide counts the server code adds to only with the `perf`
    //! feature: journal syncs and waits for `Manager`'s operation lock.
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    static RECORD_SYNCS: AtomicU64 = AtomicU64::new(0);
    static OTHER_SYNCS: AtomicU64 = AtomicU64::new(0);
    static OPERATIONS: AtomicU64 = AtomicU64::new(0);
    static OPERATION_WAIT: AtomicU64 = AtomicU64::new(0);
    static OPERATION_WAIT_MAX: AtomicU64 = AtomicU64::new(0);

    /// Counts since process start; subtract two snapshots.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct Counts {
        /// Journal `Storage::sync` calls: one per appended record.
        pub record_syncs: u64,
        /// Journal open and directory syncs.
        pub other_syncs: u64,
        /// Acquisitions of `Manager.operations` by create and get.
        pub operations: u64,
        /// Total and longest wait for those acquisitions, in nanoseconds.
        pub operation_wait_ns: u64,
        pub operation_wait_max_ns: u64,
    }

    pub fn counts() -> Counts {
        Counts {
            record_syncs: RECORD_SYNCS.load(Ordering::Relaxed),
            other_syncs: OTHER_SYNCS.load(Ordering::Relaxed),
            operations: OPERATIONS.load(Ordering::Relaxed),
            operation_wait_ns: OPERATION_WAIT.load(Ordering::Relaxed),
            operation_wait_max_ns: OPERATION_WAIT_MAX.load(Ordering::Relaxed),
        }
    }

    /// The counts after `before`; the longest wait is the one since the
    /// last `reset_max`.
    pub fn since(before: Counts) -> Counts {
        let now = counts();
        Counts {
            record_syncs: now.record_syncs - before.record_syncs,
            other_syncs: now.other_syncs - before.other_syncs,
            operations: now.operations - before.operations,
            operation_wait_ns: now.operation_wait_ns - before.operation_wait_ns,
            operation_wait_max_ns: now.operation_wait_max_ns,
        }
    }

    pub fn reset_max() {
        OPERATION_WAIT_MAX.store(0, Ordering::Relaxed);
    }

    pub(crate) fn record_sync() {
        RECORD_SYNCS.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn other_sync() {
        OTHER_SYNCS.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn operation(waited: Duration) {
        let nanos = u64::try_from(waited.as_nanos()).unwrap_or(u64::MAX);
        OPERATIONS.fetch_add(1, Ordering::Relaxed);
        OPERATION_WAIT.fetch_add(nanos, Ordering::Relaxed);
        OPERATION_WAIT_MAX.fetch_max(nanos, Ordering::Relaxed);
    }
}

pub mod process {
    //! This process's resident memory, threads, and open descriptors.
    #![allow(unsafe_code)]

    #[derive(Debug, Clone, Copy, Default)]
    pub struct Usage {
        pub rss: u64,
        pub threads: u64,
        pub fds: u64,
    }

    pub fn usage() -> Usage {
        let (rss, threads) = memory();
        Usage {
            rss,
            threads,
            fds: fds(),
        }
    }

    /// Resident bytes and threads, cheap enough to sample every few ms.
    #[cfg(target_os = "linux")]
    pub fn memory() -> (u64, u64) {
        let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let field = |name: &str| {
            status
                .lines()
                .find_map(|line| line.strip_prefix(name))
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(0)
        };
        (field("VmRSS:") * 1024, field("Threads:"))
    }

    #[cfg(target_os = "macos")]
    pub fn memory() -> (u64, u64) {
        // SAFETY: proc_taskinfo is plain integers; all zeros is valid.
        let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
        let size = i32::try_from(std::mem::size_of::<libc::proc_taskinfo>()).expect("small");
        // SAFETY: the buffer is a proc_taskinfo of the size passed.
        let written = unsafe {
            libc::proc_pidinfo(
                libc::getpid(),
                libc::PROC_PIDTASKINFO,
                0,
                (&raw mut info).cast(),
                size,
            )
        };
        if written != size {
            return (0, 0);
        }
        (
            info.pti_resident_size,
            u64::try_from(info.pti_threadnum).unwrap_or(0),
        )
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub fn memory() -> (u64, u64) {
        (0, 0)
    }

    /// Open descriptors, without the one that lists them.
    pub fn fds() -> u64 {
        let directory = if cfg!(target_os = "linux") {
            "/proc/self/fd"
        } else {
            "/dev/fd"
        };
        std::fs::read_dir(directory).map_or(0, |entries| entries.count() as u64 - 1)
    }

    /// Raise the soft open-file limit to the hard one (at most 65536), as
    /// `ev serve` does at start, so cases measure the server's limit.
    pub fn raise_fd_limit() {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: getrlimit writes one rlimit.
        if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) } != 0 {
            return;
        }
        for wanted in [limit.rlim_max.min(1 << 16), limit.rlim_max.min(10_240)] {
            if wanted <= limit.rlim_cur {
                return;
            }
            let raised = libc::rlimit {
                rlim_cur: wanted,
                rlim_max: limit.rlim_max,
            };
            // SAFETY: setrlimit reads one rlimit.
            if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const raised) } == 0 {
                return;
            }
        }
    }

    /// The soft open-file limit.
    pub fn fd_limit() -> u64 {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: getrlimit writes one rlimit.
        if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) } != 0 {
            return 0;
        }
        limit.rlim_cur
    }
}

pub mod sys {
    //! Load-independent counts of what one operation asks of the system.
    //! They are process wide: other threads of the test process add to
    //! them, so run the perf tests on one test thread.
    //!
    //! They are opt-in: set `EV_PERF_COUNTS=1`. Taking them costs two
    //! system calls next to each sample, which slows short operations by
    //! about a microsecond, so timing runs leave them off.
    #![allow(unsafe_code)]
    use std::sync::OnceLock;

    /// Counts since process start; `since` gives the change.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct Counts {
        /// Every `journal::sync`, from the always-on sync histogram.
        pub syncs: u64,
        /// Read and write system calls (Linux only; 0 elsewhere).
        pub reads: u64,
        pub writes: u64,
        /// Voluntary context switches: times a thread blocked.
        pub switches: u64,
    }

    /// Reads `/proc/self/io` at offset 0 into a stack buffer, so a
    /// snapshot does not allocate. The file opens once per process.
    #[cfg(target_os = "linux")]
    fn io() -> (u64, u64) {
        use std::os::unix::fs::FileExt;
        static FILE: OnceLock<Option<std::fs::File>> = OnceLock::new();
        let Some(file) = FILE.get_or_init(|| std::fs::File::open("/proc/self/io").ok()) else {
            return (0, 0);
        };
        let mut buffer = [0u8; 512];
        let Ok(len) = file.read_at(&mut buffer, 0) else {
            return (0, 0);
        };
        let text = std::str::from_utf8(&buffer[..len]).unwrap_or_default();
        let field = |name: &str| {
            text.lines()
                .find_map(|line| line.strip_prefix(name))
                .and_then(|value| value.trim().parse::<u64>().ok())
                .unwrap_or(0)
        };
        (field("syscr:"), field("syscw:"))
    }

    #[cfg(not(target_os = "linux"))]
    fn io() -> (u64, u64) {
        (0, 0)
    }

    fn switches() -> u64 {
        // SAFETY: rusage is plain integers; all zeros is valid.
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        // SAFETY: getrusage writes one rusage.
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, &raw mut usage) } != 0 {
            return 0;
        }
        u64::try_from(usage.ru_nvcsw).unwrap_or(0)
    }

    /// Whether `EV_PERF_COUNTS=1` asks for counts; read once.
    pub fn enabled() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("EV_PERF_COUNTS").is_some_and(|v| v == "1"))
    }

    pub fn snapshot() -> Counts {
        let (reads, writes) = io();
        Counts {
            syncs: crate::timing::SYNC.count(),
            reads,
            writes,
            switches: switches(),
        }
    }

    /// Reads one snapshot makes, which the next snapshot counts. Measured
    /// once, as the smallest `syscr` change over three back-to-back
    /// pairs, so a read by another thread does not inflate it, and it
    /// stays right if the read path changes.
    fn snapshot_reads() -> u64 {
        static READS: OnceLock<u64> = OnceLock::new();
        *READS.get_or_init(|| {
            (0..3)
                .map(|_| {
                    let first = snapshot();
                    snapshot().reads.saturating_sub(first.reads)
                })
                .min()
                .unwrap_or(0)
        })
    }

    /// The counts after `before`, without the snapshot's own read.
    pub fn since(before: Counts) -> Counts {
        let now = snapshot();
        Counts {
            syncs: now.syncs - before.syncs,
            reads: (now.reads - before.reads).saturating_sub(snapshot_reads()),
            writes: now.writes - before.writes,
            switches: now.switches - before.switches,
        }
    }
}

/// One timed operation, what it allocated, and what it asked of the system.
#[derive(Debug, Clone, Copy)]
pub struct Sample {
    pub elapsed: Duration,
    pub alloc: alloc::Count,
    /// None unless `EV_PERF_COUNTS=1`.
    pub sys: Option<sys::Counts>,
}

pub struct Timer {
    start: Instant,
    count: alloc::Count,
    sys: Option<sys::Counts>,
}
impl Timer {
    pub fn start() -> Self {
        // the snapshot reads a file, so it stays outside the allocation
        // count and the clock; with counts off nothing sits before them.
        let sys = sys::enabled().then(sys::snapshot);
        let count = alloc::counted();
        Self {
            start: Instant::now(),
            count,
            sys,
        }
    }
    pub fn stop(self) -> Sample {
        let elapsed = self.start.elapsed();
        let now = alloc::counted();
        let sys = self.sys.map(sys::since);
        Sample {
            elapsed,
            alloc: alloc::Count {
                allocs: now.allocs - self.count.allocs,
                bytes: now.bytes - self.count.bytes,
            },
            sys,
        }
    }
}

/// Run `warmup` unrecorded operations, then record at least `minimum`
/// and keep going until `budget` passes, up to 10 000 samples.
pub fn repeat(
    warmup: usize,
    minimum: usize,
    budget: Duration,
    mut run: impl FnMut() -> Sample,
) -> Vec<Sample> {
    for _ in 0..warmup {
        std::hint::black_box(run());
    }
    let started = Instant::now();
    let mut samples = Vec::new();
    while samples.len() < minimum || (started.elapsed() < budget && samples.len() < 10_000) {
        samples.push(run());
    }
    samples
}

/// Print the table header once per test.
pub fn header(title: &str) {
    println!("\n== {title}");
    scratch_note();
    println!(
        "{:<34} {:<26} {:>5} {:>7} {:>9} {:>9} {:>9} {:>9} {:>9} {:>9} {:>8} {:>9} {:>8} {:>7} {:>7} {:>7}",
        "workload",
        "case",
        "n",
        "events",
        "bytes",
        "min",
        "median",
        "p90",
        "per-event",
        "MB/s",
        "allocs/ev",
        "allocB/ev",
        "syncs/ev",
        "rd/ev",
        "wr/ev",
        "csw/ev"
    );
    // the four count columns read `-` unless EV_PERF_COUNTS=1: taking
    // them costs two system calls per sample and slows short operations.
}

/// Print one row: `events` and `bytes` describe a single sample. Times
/// per event use the median sample; MB/s uses the mean, so samples of
/// different sizes still add up.
#[expect(
    clippy::cast_precision_loss,
    reason = "counts and sizes are reported, not computed with"
)]
pub fn report(workload: &str, case: &str, events: u64, bytes: u64, samples: &[Sample]) {
    let mut times: Vec<_> = samples.iter().map(|sample| sample.elapsed).collect();
    times.sort_unstable();
    let at = |percent: usize| times[(times.len() - 1) * percent / 100];
    let (min, median, p90) = (times[0], at(50), at(90));
    let events = events.max(1);
    let per_event = median.as_secs_f64() / events as f64;
    let n = samples.len() as f64;
    let mean = times.iter().sum::<Duration>().as_secs_f64() / n;
    let rate = bytes as f64 / mean.max(1e-12) / 1e6;
    let allocs = samples.iter().map(|s| s.alloc.allocs).sum::<u64>() as f64 / n / events as f64;
    let alloc_bytes = samples.iter().map(|s| s.alloc.bytes).sum::<u64>() as f64 / n / events as f64;
    let per = |count: fn(&sys::Counts) -> u64| {
        let counts: Option<Vec<_>> = samples.iter().map(|s| s.sys.as_ref().map(count)).collect();
        counts.map(|c| c.iter().sum::<u64>() as f64 / n / events as f64)
    };
    let columns = [
        per(|c| c.syncs),
        per(|c| c.reads),
        per(|c| c.writes),
        per(|c| c.switches),
    ];
    let [syncs, reads, writes, switches] =
        columns.map(|v| v.map_or_else(|| "-".to_string(), |v| format!("{v:.1}")));
    println!(
        "{workload:<34} {case:<26} {:>5} {events:>7} {:>9} {:>9} {:>9} {:>9} {:>9} {rate:>9.1} {allocs:>8.1} {alloc_bytes:>9.0} {syncs:>8} {reads:>7} {writes:>7} {switches:>7}",
        samples.len(),
        size(bytes),
        duration(min.as_secs_f64()),
        duration(median.as_secs_f64()),
        duration(p90.as_secs_f64()),
        duration(per_event),
    );
    let mut line = json!({"workload": workload, "case": case, "samples": samples.len(),
        "events": events, "bytes": bytes, "ns_min": min.as_nanos(), "ns_median": median.as_nanos(),
        "ns_p90": p90.as_nanos(), "ns_per_event": per_event * 1e9, "mb_per_s": rate,
        "allocs_per_event": allocs, "alloc_bytes_per_event": alloc_bytes});
    // a missing key means "not measured"
    for (key, value) in [
        ("syncs_per_event", columns[0]),
        ("read_calls_per_event", columns[1]),
        ("write_calls_per_event", columns[2]),
        ("switches_per_event", columns[3]),
    ] {
        if let Some(value) = value {
            line[key] = json!(value);
        }
    }
    println!("EV_BENCH {line}");
}

pub fn duration(seconds: f64) -> String {
    match seconds {
        s if s < 1e-6 => format!("{:.0}ns", s * 1e9),
        s if s < 1e-3 => format!("{:.2}us", s * 1e6),
        s if s < 1.0 => format!("{:.2}ms", s * 1e3),
        s => format!("{s:.2}s"),
    }
}

#[expect(clippy::cast_precision_loss, reason = "a displayed size")]
pub fn size(bytes: u64) -> String {
    match bytes {
        b if b < 10 << 10 => format!("{b}B"),
        b if b < 10 << 20 => format!("{:.1}K", b as f64 / 1024.0),
        b => format!("{:.1}M", b as f64 / f64::from(1 << 20)),
    }
}

/// Where [`scratch`] directories go: `EV_PERF_DIR` when set, so durable
/// writes can target a chosen disk, else the system temporary directory.
fn scratch_base() -> std::path::PathBuf {
    std::env::var_os("EV_PERF_DIR").map_or_else(std::env::temp_dir, Into::into)
}

/// A private scratch directory under [`scratch_base`].
pub fn scratch(name: &str) -> std::path::PathBuf {
    let dir = scratch_base().join(format!("ev-perf-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("perf scratch directory");
    dir
}

/// Print where scratch journals go and on what file system: fsync is
/// free on tmpfs, so durable-write timings there understate a disk.
pub fn scratch_note() {
    let base = scratch_base();
    let kind = file_system(&base);
    println!("   scratch {} ({kind})", base.display());
    if matches!(kind, "tmpfs" | "ramfs") {
        println!(
            "   WARNING: fsync costs nothing on {kind}; set EV_PERF_DIR to a directory on disk"
        );
    }
}

/// The file system type holding `path`, by its statfs magic number.
#[cfg(target_os = "linux")]
fn file_system(path: &std::path::Path) -> &'static str {
    let Ok(stat) = rustix::fs::statfs(path) else {
        return "unknown";
    };
    // the field's integer type varies by architecture.
    #[allow(clippy::useless_conversion)]
    match i128::from(stat.f_type) {
        0x0102_1994 => "tmpfs",
        0x8584_58f6 => "ramfs",
        0xef53 => "ext2/3/4",
        0x9123_683e => "btrfs",
        0x5846_5342 => "xfs",
        0x794c_7630 => "overlayfs",
        0x2fc1_2fc1 => "zfs",
        _ => "other",
    }
}

#[cfg(not(target_os = "linux"))]
fn file_system(_path: &std::path::Path) -> &'static str {
    "unknown"
}

/// The event mix of generated journals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mix {
    /// Sizes after local journals: a 25 KB prompt record per turn, assistant
    /// tool calls with encrypted reasoning, tool results from 200 B to 70 KB
    /// (about 5 KB on average) carrying facts, and a companion observation
    /// for about 8% of records. About 4.5 KB per record; the 64 MiB journal
    /// limit allows about 14 000 of them.
    Real,
    /// The same record kinds with short texts and no tool facts, about
    /// 600 B per record, so 100 000 records fit in one journal.
    Small,
}

/// A deterministic session journal of about `events` records (it ends at
/// a turn boundary, so a load has nothing to recover).
pub fn journal(id: &str, cwd: &str, events: usize, mix: Mix) -> Vec<Value> {
    journal_with_rounds(id, cwd, events, mix, 25)
}

pub(crate) fn journal_with_rounds(
    id: &str,
    cwd: &str,
    events: usize,
    mix: Mix,
    max_rounds: usize,
) -> Vec<Value> {
    let mut g = Generator {
        rng: Rng(0x9e37_79b9_7f4a_7c15),
        mix,
        records: Vec::with_capacity(events + 8),
        clock: 0,
        companion: ev_protocol::companion_id(id),
        observed: 0,
    };
    let instructions = g.text(if mix == Mix::Real { 20 << 10 } else { 512 }, Style::Prose);
    g.push(
        "session",
        "session",
        json!({"id": id, "cwd": cwd, "instructions": instructions, "instruction_sources": [],
            "skills": [], "parent": null,
            "settings": {"provider": "codex", "model": "gpt-5.5", "permissions": "full-access",
                "effort": "high"}}),
    );
    while g.records.len() < events {
        let remaining = events - g.records.len();
        g.turn((remaining.saturating_sub(7) / 2).clamp(1, max_rounds));
    }
    g.records
}

/// The records as journaled: one `serde_json` line each.
pub fn encode(records: &[Value]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for record in records {
        serde_json::to_writer(&mut bytes, record).expect("encodable record");
        bytes.push(b'\n');
    }
    bytes
}

/// `tail`, records of session `from` as [`encode`] wrote them, as the
/// records of session `to`: each observation names its session's companion.
pub fn retarget(tail: &[u8], from: &str, to: &str) -> Vec<u8> {
    let (from, to) = (
        ev_protocol::companion_id(from),
        ev_protocol::companion_id(to),
    );
    let mut bytes = tail.to_vec();
    for at in memchr::memmem::find_iter(tail, from.as_bytes()) {
        bytes[at..at + to.len()].copy_from_slice(to.as_bytes());
    }
    bytes
}

/// Write `records` as the journal of session `id` under `directory`.
pub fn write(directory: &std::path::Path, id: &str, bytes: &[u8]) {
    use std::os::unix::fs::OpenOptionsExt as _;
    let path = directory.join(format!("{id}.jsonl"));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .expect("fixture journal");
    std::io::Write::write_all(&mut file, bytes).expect("fixture journal");
}

/// A 32 hex digit identifier derived from `n`.
pub fn id(n: u64) -> String {
    format!("{:016x}{:016x}", n.wrapping_mul(0x9e37_79b9_7f4a_7c15), n)
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n as u64).expect("bounded")
    }
    /// One of `choices`, weighted.
    fn weighted(&mut self, choices: &[(usize, usize)]) -> usize {
        let total: usize = choices.iter().map(|(weight, _)| weight).sum();
        let mut at = self.below(total);
        for &(weight, value) in choices {
            if at < weight {
                return value;
            }
            at -= weight;
        }
        unreachable!("weights cover the range")
    }
}

#[derive(Clone, Copy)]
enum Style {
    /// Words, punctuation, quotes, some non-ASCII text and newlines.
    Prose,
    /// Shell and grep output: paths, code, tabs, quotes, backslashes.
    Shell,
    /// Base64 text, as encrypted reasoning is.
    Opaque,
}

const WORDS: &[&str] = &[
    "the",
    "session",
    "journal",
    "record",
    "server",
    "stream",
    "replay",
    "subscriber",
    "encode",
    "bytes",
    "durable",
    "append",
    "sync",
    "state",
    "turn",
    "tool",
    "result",
    "message",
    "with",
    "and",
    "a",
    "is",
    "to",
    "of",
    "when",
    "caf\u{e9}",
    "\u{754c}\u{9762}",
    "`cargo test`",
    "\"quoted\"",
    "it's",
    "(see",
    "notes)",
    "e.g.",
    "--release",
];
const CODE: &[&str] = &[
    "crates/ev-session/src/lib.rs:1134:    fn broadcast(&self, owner: &mut Inner, event: impl Into<Arc<Value>>) {",
    "\tlet bytes = serde_json::to_vec(&event)?;",
    "    assert_eq!(journal.records.len(), 3, \"records\");",
    "warning: unused variable: `x` --> src\\main.rs:12:9",
    "test journal::tests::writer_lock_excludes_another_session ... ok",
    "-rw-------  1 user  staff  3555310 Oct 25 16:08 e55d41e8.jsonl",
    "{\"seq\":12,\"type\":\"message\",\"message\":{\"role\":\"tool\"}}",
    "   Compiling ev-session v0.1.0 (/work/crates/ev-session)",
    "+    let replay = owner.journal.replay_bytes(after)?;",
    "error[E0502]: cannot borrow `owner` as mutable because it is also borrowed as immutable",
];

struct Generator {
    rng: Rng,
    mix: Mix,
    records: Vec<Value>,
    clock: u64,
    /// The session's companion, which publishes observations of it.
    companion: String,
    /// The sequence number the last observation covered.
    observed: u64,
}
impl Generator {
    /// A server-shaped timestamp `clock` milliseconds into the month.
    fn time(clock: u64) -> String {
        let (s, ms) = (clock / 1000, clock % 1000);
        format!(
            "2026-10-{:02}T{:02}:{:02}:{:02}.{ms:03}417+02:00",
            1 + (s / 86400) % 28,
            (s / 3600) % 24,
            (s / 60) % 60,
            s % 60
        )
    }
    fn push(&mut self, kind: &str, key: &str, payload: Value) {
        let seq = self.records.len() as u64 + 1;
        // a monotonic timestamp, 1.7 s apart.
        self.clock += 1700;
        let time = Self::time(self.clock);
        let mut record = json!({"seq": seq, "time": time, "type": kind});
        record[key] = payload;
        self.records.push(record);
    }
    fn hex(&mut self) -> String {
        format!("{:016x}{:016x}", self.rng.next(), self.rng.next())
    }
    fn text(&mut self, bytes: usize, style: Style) -> String {
        let mut text = String::with_capacity(bytes + 128);
        while text.len() < bytes {
            match style {
                Style::Prose => {
                    text.push_str(WORDS[self.rng.below(WORDS.len())]);
                    text.push(match self.rng.below(24) {
                        0 => '\n',
                        1 => ',',
                        2 => '.',
                        _ => ' ',
                    });
                }
                Style::Shell => {
                    text.push_str(CODE[self.rng.below(CODE.len())]);
                    text.push('\n');
                }
                Style::Opaque => {
                    const ALPHABET: &[u8] =
                        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
                    let n = self.rng.next();
                    for shift in 0..10 {
                        text.push(char::from(ALPHABET[((n >> (shift * 6)) & 63) as usize]));
                    }
                }
            }
        }
        text.truncate(text.floor_char_boundary(bytes));
        text
    }
    /// Text of `base` bytes plus up to `spread` more.
    fn sized(&mut self, base: usize, spread: usize, style: Style) -> String {
        let bytes = base + self.rng.below(spread);
        self.text(bytes, style)
    }
    fn call(&mut self) -> Value {
        json!({"model": "gpt-5.5", "start": "2026-10-25T16:08:00.123417+02:00",
            "duration_ms": 900 + self.rng.below(9000),
            "usage": {"input_tokens": 40_000 + self.rng.below(60_000),
                "cached_input_tokens": 30_000 + self.rng.below(30_000),
                "output_tokens": 50 + self.rng.below(900)}})
    }
    fn turn(&mut self, rounds: usize) {
        let real = self.mix == Mix::Real;
        let (input, turn) = (self.hex(), self.hex());
        let ask = self.rng.weighted(&[(5, 80), (4, 400), (1, 1500)]);
        let ask = self.text(ask, Style::Prose);
        self.push(
            "input",
            "input",
            json!({"id": input, "mode": "queue", "text": ask}),
        );
        self.push("turn.start", "turn_start", json!({"id": turn}));
        let tools: Vec<_> = (0..if real { 24 } else { 4 })
            .map(|n| {
                let description = self.sized(80, 300, Style::Prose);
                json!({"name": format!("tool_{n}"), "description": description,
                    "parameters": {"type": "object", "required": ["command"],
                        "properties": {"command": {"type": "string"}, "cwd": {"type": "string"},
                            "yield_ms": {"type": "integer", "minimum": 0, "maximum": 600_000}}}})
            })
            .collect();
        let instructions = self.text(if real { 18 << 10 } else { 256 }, Style::Prose);
        self.push(
            "prompt",
            "prompt",
            json!({"instructions": instructions, "scope": "system", "tools": tools, "turn": turn}),
        );
        self.push(
            "message",
            "message",
            json!({"role": "user", "text": ask, "input": input}),
        );
        for _ in 0..rounds {
            let id = format!("call_{}", &self.hex()[..24]);
            let command = self.sized(40, if real { 400 } else { 80 }, Style::Shell);
            let mut items = vec![
                json!({"type": "function_call", "id": format!("fc_{}", self.hex()),
                "call_id": id, "name": "shell", "status": "completed"}),
            ];
            if real {
                let reasoning = 600 + self.rng.below(3000);
                let reasoning = self.text(reasoning, Style::Opaque);
                items.insert(
                    0,
                    json!({"type": "reasoning", "id": format!("rs_{}", self.hex()),
                        "encrypted_content": reasoning, "summary": []}),
                );
            }
            let mut assistant = json!({"role": "assistant", "call": self.call(),
                "tool_calls": [{"id": id, "name": "shell", "arguments": {"command": command}}],
                "replay": {"provider": "codex", "model": "gpt-5.5", "items": items}});
            if self.rng.below(3) == 0 {
                assistant["text"] = json!(self.sized(60, 300, Style::Prose));
            }
            self.push("message", "message", assistant);
            let output = if real {
                self.rng.weighted(&[
                    (10, 200),
                    (18, 600),
                    (15, 1500),
                    (20, 3000),
                    (20, 6000),
                    (12, 12_000),
                    (4, 30_000),
                    (1, 70_000),
                ])
            } else {
                64 + self.rng.below(448)
            };
            let output = self.text(output, Style::Shell);
            let tool = if real {
                self.tool_result(&id, &output)
            } else {
                json!({"role": "tool", "tool_call_id": id, "text": output})
            };
            self.push("message", "message", tool);
            if self.rng.below(5) == 0 {
                self.observe();
            }
        }
        let answer = if real {
            self.sized(500, 3500, Style::Prose)
        } else {
            self.text(120, Style::Prose)
        };
        let call = self.call();
        self.push(
            "message",
            "message",
            json!({"role": "assistant", "text": answer, "call": call,
                "replay": {"provider": "codex", "model": "gpt-5.5", "items": []}}),
        );
        self.push(
            "turn.end",
            "turn_end",
            json!({"id": turn, "status": "done", "error": "", "reason": "",
                "usage": {"input_tokens": 1_200_000, "cached_input_tokens": 1_000_000,
                    "output_tokens": 9000, "reasoning_tokens": 4000}}),
        );
    }
    /// A tool result as tools report it: every fact kind named, one of
    /// them set, and when the call ran for about a third of them.
    fn tool_result(&mut self, id: &str, output: &str) -> Value {
        let duration = self.rng.below(20_000);
        let mut facts = json!({"diff": null, "edit": null, "plan": null,
            "read": null, "search": null, "shell": null, "subagent": null, "tests": null});
        facts["shell"] = json!({"id": format!("{}", self.rng.below(100)), "exit_code": 0,
            "duration_ms": duration, "output_bytes": output.len(),
            "output_lines": output.lines().count()});
        let mut tool = json!({"role": "tool", "tool_call_id": id, "text": output,
            "failed": false, "attachments": [], "facts": facts});
        if self.rng.below(3) == 0 {
            tool["run"] = json!({"start": Self::time(self.clock), "duration_ms": duration});
        }
        tool
    }
    /// A companion's observation of the records since the last one.
    fn observe(&mut self) {
        let through = self.records.len() as u64;
        let (exchange, summary) = (self.hex(), self.sized(60, 120, Style::Prose));
        let observation = json!({"companion": self.companion, "exchange": exchange,
            "base": self.observed, "through": through,
            "label": {"title": "journal load study", "description": "measure the journal load",
                "summary": summary, "state": "working", "next": "compare the scans",
                "through": 0, "timeline": []},
            "milestones": []});
        self.observed = through;
        self.push("observation", "observation", observation);
    }
}

/// Kinds and sizes in `records`, for the report.
pub fn describe(records: &[Value]) -> String {
    let bytes = encode(records).len();
    let mut out = String::new();
    let _ = write!(
        out,
        "{} records, {} bytes, {} bytes/record",
        records.len(),
        bytes,
        bytes / records.len().max(1)
    );
    out
}
