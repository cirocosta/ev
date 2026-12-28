//! `ev top`: each busy session's regime shares and worst sync, with the
//! server's totals, sync and lock-wait tails, slow routes and fanout
//! losses, all from the difference between two readings of
//! `GET /v1/server/timing`.
use std::fmt::Write as _;
use std::io::{IsTerminal, Write};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::{cursor, queue, terminal};
use ev_protocol::Jitter;
use ev_protocol::timing::{Fanout, Histogram, Regimes, RequestTiming, Timing};

use crate::app::{App, no_words};
use crate::{Error, Result, args::Args};

/// The default time between readings.
const INTERVAL: Duration = Duration::from_secs(1);
/// A route is slow when its p99 bucket starts at this, about 67 ms, or
/// later: a wait a person notices.
const SLOW_NS: u64 = 1 << 26;
/// Slow routes listed at most.
const SLOW_ROUTES: usize = 3;
/// The characters of a session id shown: a prefix `ev show` and
/// `ev resume` take, short enough that a row fits 80 columns.
const ID: usize = 12;

impl App {
    pub fn top(input: &[String]) -> Result<()> {
        let args = Args::plain(input, &["remote", "interval"], &["once"])?;
        let app = Self::find()?;
        no_words(&args)?;
        let interval = if args.has("interval") {
            interval(args.get("interval"))?
        } else {
            INTERVAL
        };
        let client = app.connect_for_read(args.get("remote"))?;
        let mut jitter = Jitter::new();
        let (mut before, mut at) = read(&client)?;
        let mut stdout = std::io::stdout();
        if args.flag("once") || !stdout.is_terminal() {
            std::thread::sleep(period(&mut jitter, interval));
            let (after, now) = read(&client)?;
            stdout.write_all(render(&before, &after, now - at).as_bytes())?;
            return Ok(());
        }
        let _screen = Screen::enter()?;
        let mut frame = "ev top: waiting for a second reading".to_owned();
        redraw(&mut stdout, &frame)?;
        // readings and keys each wait on their own thread, so a reading
        // the server holds does not hold q or Ctrl-C. Quitting returns
        // with a request still out; the process exits, which closes it.
        let mailbox = Arc::new(Mailbox::default());
        let readings = mailbox.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(period(&mut jitter, interval));
                let reading = read(&client)
                    .map(Box::new)
                    .map_err(|error| error.to_string());
                readings.post(|pending| pending.reading = Some(reading));
            }
        });
        let keys = mailbox.clone();
        std::thread::spawn(move || {
            loop {
                match event::read() {
                    Ok(Event::Key(key)) if quits(&key) => {
                        return keys.post(|pending| pending.quit = true);
                    }
                    Ok(Event::Resize(..)) => keys.post(|pending| pending.resize = true),
                    Ok(_) => {}
                    Err(error) => return keys.post(|pending| pending.failed = Some(error)),
                }
            }
        });
        loop {
            let pending = mailbox.take();
            // before any frame: a stalled terminal draws nothing stale
            // once it reads again.
            if pending.quit {
                return Ok(());
            }
            if let Some(error) = pending.failed {
                return Err(error.into());
            }
            match pending.reading {
                Some(Ok(reading)) => {
                    let (after, now) = *reading;
                    frame = render(&before, &after, now - at);
                    (before, at) = (after, now);
                }
                // a server that restarts or refuses for a while is shown,
                // and the next reading compares with the last good one.
                Some(Err(error)) => frame = format!("ev top: {error}; trying again"),
                // a resize alone draws the last frame again.
                None => {}
            }
            redraw(&mut stdout, &frame)?;
        }
    }
}

/// What the live view has yet to act on. A reading replaces the one
/// before it, so a terminal that stops reading leaves one snapshot here,
/// not one per period; readings skipped meanwhile only widen the next
/// interval, which `render` measures from the last drawn reading.
#[derive(Default)]
struct Mailbox {
    pending: Mutex<Pending>,
    changed: Condvar,
}

#[derive(Default)]
struct Pending {
    reading: Option<std::result::Result<Box<(Timing, Instant)>, String>>,
    resize: bool,
    quit: bool,
    failed: Option<std::io::Error>,
}

impl Pending {
    fn is_empty(&self) -> bool {
        self.reading.is_none() && !self.resize && !self.quit && self.failed.is_none()
    }
}

impl Mailbox {
    fn post(&self, change: impl FnOnce(&mut Pending)) {
        change(&mut self.pending.lock().unwrap_or_else(PoisonError::into_inner));
        self.changed.notify_one();
    }

    /// Wait until something is pending, and take all of it. Every change
    /// is posted under the lock, so no wake is lost.
    fn take(&self) -> Pending {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        while pending.is_empty() {
            pending = self
                .changed
                .wait(pending)
                .unwrap_or_else(PoisonError::into_inner);
        }
        std::mem::take(&mut *pending)
    }
}

/// One reading, its sessions by id, and when it came.
fn read(client: &ev_client::Client) -> Result<(Timing, Instant)> {
    let mut timing = client.timing()?;
    timing.sessions.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    Ok((timing, Instant::now()))
}

/// Whether `key` is q or Ctrl-C, which raw mode delivers as a key.
fn quits(key: &event::KeyEvent) -> bool {
    key.kind == KeyEventKind::Press
        && (matches!(key.code, KeyCode::Char('q' | 'Q'))
            || key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
}

/// `--interval` in seconds, such as `2` or `0.5`.
fn interval(text: &str) -> Result<Duration> {
    text.parse::<f64>()
        .ok()
        .filter(|seconds| (0.01..=3600.0).contains(seconds))
        .map(Duration::from_secs_f64)
        .ok_or_else(|| {
            Error::Usage(format!(
                "--interval takes seconds from 0.01 to 3600; got {text:?}"
            ))
        })
}

/// The wait before the next reading: in `[3/4, 5/4)` of `interval`, so
/// views started together do not poll the server in step.
fn period(jitter: &mut Jitter, interval: Duration) -> Duration {
    interval / 4 + jitter.at_most(interval)
}

/// The alternate screen in raw mode, so q and Ctrl-C arrive as keys,
/// until dropped.
struct Screen;
impl Screen {
    fn enter() -> std::io::Result<Self> {
        terminal::enable_raw_mode()?;
        let screen = Self;
        let mut stdout = std::io::stdout();
        crossterm::execute!(stdout, terminal::EnterAlternateScreen, cursor::Hide)?;
        Ok(screen)
    }
}
impl Drop for Screen {
    fn drop(&mut self) {
        let _ = crossterm::execute!(
            std::io::stdout(),
            cursor::Show,
            terminal::LeaveAlternateScreen
        );
        let _ = terminal::disable_raw_mode();
    }
}

/// Draw `text` over the last frame, cut to the terminal's size.
fn redraw(out: &mut impl Write, text: &str) -> std::io::Result<()> {
    draw(out, text, terminal::size().unwrap_or((u16::MAX, u16::MAX)))
}

/// Draw `text` from the top left of a `(columns, rows)` screen. A line
/// past the last row would scroll the frame up, so the last row stays
/// empty and the lines below it are left out.
fn draw(out: &mut impl Write, text: &str, (columns, rows): (u16, u16)) -> std::io::Result<()> {
    let width = usize::from(columns);
    queue!(out, cursor::MoveTo(0, 0))?;
    for line in text.lines().take(usize::from(rows.saturating_sub(1))) {
        let end = line
            .char_indices()
            .nth(width)
            .map_or(line.len(), |(at, _)| at);
        out.write_all(&line.as_bytes()[..end])?;
        queue!(out, terminal::Clear(terminal::ClearType::UntilNewLine))?;
        // raw mode does not return the carriage on a newline.
        out.write_all(b"\r\n")?;
    }
    queue!(out, terminal::Clear(terminal::ClearType::FromCursorDown))?;
    out.flush()
}

/// The sum of `values`, which a malformed reading must not overflow.
fn sum(values: &[u64]) -> u64 {
    values.iter().fold(0, |total, n| total.saturating_add(*n))
}

/// What changed from `old` to `new` in a count that only grows while its
/// owner lives: a smaller `new` means a new owner, as after a restart or
/// a reload, whose whole count is new.
fn grew(old: u64, new: u64) -> u64 {
    new.checked_sub(old).unwrap_or(new)
}

/// The regime time spent between two readings, in the order shown.
fn spent(old: Option<&Regimes>, new: &Regimes) -> [u64; 6] {
    let regimes = |r: &Regimes| {
        [
            r.model_ns,
            r.tools_ns,
            r.human_ns,
            r.journal_ns,
            r.lock_ns,
            r.other_ns,
        ]
    };
    let new = regimes(new);
    let Some(old) = old.map(regimes) else {
        return new;
    };
    // a session's whole time that went back means its counts started
    // again. One regime alone can read a few ns back, when a reading
    // met a switch between the open regime and the next.
    if sum(&new) < sum(&old) {
        return new;
    }
    std::array::from_fn(|at| new[at].saturating_sub(old[at]))
}

/// Each regime's share of `spent`, in percent with one decimal.
fn shares(spent: &[u64; 6]) -> String {
    let total = sum(spent);
    let mut out = String::new();
    for ns in spent {
        // u64 to f64 loses nothing a percentage shows.
        #[allow(clippy::cast_precision_loss)]
        let share = *ns as f64 * 100.0 / total as f64;
        let _ = write!(out, "{share:>7.1}%");
    }
    out
}

/// The counts recorded between two readings of one histogram. Other
/// edges, or a bucket that went back, mean the counts started again.
fn recorded(old: Option<&Histogram>, new: &Histogram) -> Vec<u64> {
    match old {
        Some(old)
            if old.upper_ns == new.upper_ns
                && old.counts.len() == new.counts.len()
                && old
                    .counts
                    .iter()
                    .zip(&new.counts)
                    .all(|(old, new)| old <= new) =>
        {
            old.counts
                .iter()
                .zip(&new.counts)
                .map(|(old, new)| new - old)
                .collect()
        }
        _ => new.counts.clone(),
    }
}

/// The bucket that holds percentile `p` of `counts`, if any were counted.
fn percentile(counts: &[u64], p: u64) -> Option<usize> {
    // the rank of the p-th percentile, from 1.
    let rank = sum(counts).saturating_mul(p).div_ceil(100).max(1);
    let mut seen = 0_u64;
    counts.iter().position(|n| {
        seen = seen.saturating_add(*n);
        seen >= rank
    })
}

/// A bucket as its bounds read: under its upper edge, or at least the
/// last edge for the last bucket.
fn bucket(upper_ns: &[u64], at: usize) -> String {
    match upper_ns.get(at) {
        Some(upper) => format!("<{}", duration(*upper)),
        None => format!(">={}", duration(upper_ns.last().copied().unwrap_or(0))),
    }
}

/// `name p50 <x p99 <y (n)` for the counts recorded between readings.
fn tail(name: &str, old: Option<&Histogram>, new: &Histogram) -> String {
    let counts = recorded(old, new);
    let (Some(p50), Some(p99)) = (percentile(&counts, 50), percentile(&counts, 99)) else {
        return format!("{name} -");
    };
    format!(
        "{name} p50 {} p99 {} ({})",
        bucket(&new.upper_ns, p50),
        bucket(&new.upper_ns, p99),
        sum(&counts)
    )
}

/// A duration in at most three digits and its unit.
fn duration(ns: u64) -> String {
    let (scale, unit) = match ns {
        0..1_000 => (1_u32, "ns"),
        1_000..1_000_000 => (1_000, "us"),
        1_000_000..1_000_000_000 => (1_000_000, "ms"),
        _ => (1_000_000_000, "s"),
    };
    // u64 to f64 loses nothing three digits show.
    #[allow(clippy::cast_precision_loss)]
    let value = ns as f64 / f64::from(scale);
    if value < 10.0 && scale > 1 {
        format!("{value:.1}{unit}")
    } else {
        format!("{value:.0}{unit}")
    }
}

/// The view of the time between two readings, `elapsed` apart.
fn render(old: &Timing, new: &Timing, elapsed: Duration) -> String {
    let mut out = String::new();
    let mut busy: Vec<(&str, [u64; 6], Option<u64>)> = new
        .sessions
        .iter()
        .map(|session| {
            let before = old
                .sessions
                .binary_search_by(|old| old.id.as_str().cmp(&session.id))
                .ok()
                .map(|at| &old.sessions[at].turn);
            (
                session.id.as_str(),
                spent(before, &session.turn),
                session.worst_sync_ns,
            )
        })
        .filter(|(_, spent, _)| spent.iter().any(|ns| *ns > 0))
        .collect();
    // the busiest first.
    busy.sort_by(|a, b| sum(&b.1).cmp(&sum(&a.1)).then(a.0.cmp(b.0)));
    // keep the default one-second interval in seconds despite jitter.
    let elapsed = if elapsed < Duration::from_millis(100) {
        duration(u64::from(elapsed.subsec_nanos()))
    } else {
        format!("{:.1}s", elapsed.as_secs_f64())
    };
    let _ = writeln!(
        out,
        "ev top: {} busy {} over {elapsed}",
        busy.len(),
        if busy.len() == 1 {
            "session"
        } else {
            "sessions"
        },
    );
    // from the rows, not `turn`: the server-wide total leaves out each
    // session's open regime.
    let total: [u64; 6] = std::array::from_fn(|at| {
        busy.iter().fold(0, |total: u64, (_, spent, _)| {
            total.saturating_add(spent[at])
        })
    });
    if total.iter().any(|ns| *ns > 0) {
        let _ = writeln!(
            out,
            "{:<width$}  {}",
            "all sessions",
            shares(&total),
            width = ID
        );
    }
    server(&mut out, old, new);
    let _ = writeln!(
        out,
        "\n{:<width$}  {:>8}{:>8}{:>8}{:>8}{:>8}{:>8}  WORST SYNC",
        "SESSION",
        "MODEL",
        "TOOLS",
        "PERSON",
        "JOURNAL",
        "LOCK",
        "REST",
        width = ID
    );
    for (id, spent, worst) in busy {
        // since the session loaded; 0 until its first record's sync, and
        // none from a server that predates it.
        let worst = match worst {
            Some(0) => "-".to_owned(),
            Some(ns) => duration(ns),
            None => String::new(),
        };
        let id = id.char_indices().nth(ID).map_or(id, |(end, _)| &id[..end]);
        let _ = writeln!(out, "{id:<width$}  {}  {worst}", shares(&spent), width = ID);
    }
    out
}

/// The server's lines: sync and lock-wait tails, slow routes, and
/// subscriber losses, of the time between two readings.
fn server(out: &mut String, old: &Timing, new: &Timing) {
    for (name, old, new) in [
        ("journal_sync", &old.journal_sync, &new.journal_sync),
        ("lock_wait", &old.lock_wait, &new.lock_wait),
    ] {
        let _ = writeln!(out, "{}", tail(name, Some(old), new));
    }
    // each route's p99 bucket and count this interval, if slow.
    let mut slow: Vec<(usize, u64, &RequestTiming)> = new
        .requests
        .iter()
        .filter_map(|route| {
            let before = old.requests.iter().find(|old| old.route == route.route);
            let counts = recorded(before.map(|old| &old.time), &route.time);
            let p99 = percentile(&counts, 99)?;
            let starts = p99
                .checked_sub(1)
                .and_then(|at| route.time.upper_ns.get(at).copied())
                .unwrap_or(0);
            (starts >= SLOW_NS).then(|| (p99, sum(&counts), route))
        })
        .collect();
    slow.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    if slow.is_empty() {
        let _ = writeln!(out, "slow requests: none");
    }
    for (p99, count, route) in slow.iter().take(SLOW_ROUTES) {
        let p99 = bucket(&route.time.upper_ns, *p99);
        let _ = writeln!(out, "slow {} p99 {p99} ({count})", route.route);
    }
    let fanout = |f: &Fanout| [f.dropped, f.removed, f.reattached];
    let [dropped, removed, reattached] = {
        let (old, new) = (fanout(&old.fanout), fanout(&new.fanout));
        std::array::from_fn(|at| grew(old[at], new[at]))
    };
    let _ = writeln!(
        out,
        "fanout: {dropped} dropped, {removed} removed, {reattached} reattached"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::timing::SessionTiming;

    fn regimes(model: u64, tools: u64, journal: u64, other: u64) -> Regimes {
        Regimes {
            model_ns: model,
            tools_ns: tools,
            journal_ns: journal,
            other_ns: other,
            ..Regimes::default()
        }
    }

    fn session(id: &str, turn: Regimes, worst: Option<u64>) -> SessionTiming {
        SessionTiming {
            id: id.into(),
            turn,
            worst_sync_ns: worst,
            ..SessionTiming::default()
        }
    }

    /// A histogram with the server's edges and `counts` in its buckets.
    fn histogram(counts: &[(usize, u64)]) -> Histogram {
        let mut out = Histogram {
            upper_ns: (10..=32).map(|bits| 1_u64 << bits).collect(),
            counts: vec![0; 24],
            ..Histogram::default()
        };
        for (at, n) in counts {
            out.counts[*at] = *n;
            out.count += n;
        }
        out
    }

    /// The share columns of `id`'s row, and its worst sync column.
    fn row<'a>(view: &'a str, id: &str) -> Option<(Vec<f64>, &'a str)> {
        let line = view.lines().find(|line| line.starts_with(id))?;
        let shares = line[ID + 2..ID + 2 + 6 * 8]
            .split('%')
            .filter(|cell| !cell.trim().is_empty())
            .map(|cell| cell.trim().parse().unwrap())
            .collect();
        Some((shares, line[ID + 2 + 6 * 8..].trim()))
    }

    #[test]
    fn a_short_sample_does_not_round_down_to_zero_seconds() {
        let timing = Timing::default();
        let view = render(&timing, &timing, Duration::from_millis(12));
        assert_eq!(
            view.lines().next(),
            Some("ev top: 0 busy sessions over 12ms")
        );
    }

    #[test]
    fn jitter_around_one_second_keeps_the_header_in_seconds() {
        let timing = Timing::default();
        for (ms, display) in [(810, "0.8s"), (999, "1.0s"), (1_100, "1.1s")] {
            let view = render(&timing, &timing, Duration::from_millis(ms));
            assert!(
                view.starts_with(&format!("ev top: 0 busy sessions over {display}\n")),
                "{view}"
            );
        }
    }

    #[test]
    fn a_busy_session_shows_its_shares_of_the_interval_and_an_idle_one_none() {
        let old = Timing {
            turn: regimes(1_000, 0, 0, 0),
            sessions: vec![
                session("busy", regimes(1_000, 0, 0, 0), Some(3_000_000)),
                session("idle", regimes(5_000, 5_000, 10, 10), Some(1_000)),
            ],
            ..Timing::default()
        };
        let new = Timing {
            turn: regimes(601_000, 300_000, 66_000, 33_000),
            sessions: vec![
                session(
                    "busy",
                    regimes(601_000, 300_000, 66_000, 33_000),
                    Some(4_200_000),
                ),
                session("idle", regimes(5_000, 5_000, 10, 10), Some(1_000)),
            ],
            ..Timing::default()
        };
        let view = render(&old, &new, Duration::from_secs(1));
        let (shares, worst) = row(&view, "busy").expect(&view);
        // from the difference, not the cumulative totals: 600 of 999 us.
        assert_eq!(shares, [60.1, 30.0, 0.0, 6.6, 0.0, 3.3], "{view}");
        let sum: f64 = shares.iter().sum();
        assert!((sum - 100.0).abs() <= 0.3, "{sum}");
        assert_eq!(worst, "4.2ms");
        assert!(row(&view, "idle").is_none(), "{view}");
        assert!(
            view.starts_with("ev top: 1 busy session over 1.0s\n"),
            "{view}"
        );
        assert!(view.contains("\nall sessions "), "{view}");
    }

    #[test]
    fn a_server_without_worst_sync_leaves_its_column_empty() {
        let old = Timing {
            sessions: vec![session("older", regimes(10, 0, 0, 0), None)],
            ..Timing::default()
        };
        let new = Timing {
            sessions: vec![session("older", regimes(20, 0, 0, 10), None)],
            ..Timing::default()
        };
        let view = render(&old, &new, Duration::from_secs(1));
        let (shares, worst) = row(&view, "older").expect(&view);
        assert_eq!(shares, [50.0, 0.0, 0.0, 0.0, 0.0, 50.0]);
        assert_eq!(worst, "");
    }

    #[test]
    fn a_session_whose_counts_went_back_counts_from_zero() {
        // unloaded and loaded again between the readings.
        let old = Timing {
            sessions: vec![session("again", regimes(900, 0, 0, 0), Some(9))],
            ..Timing::default()
        };
        let new = Timing {
            sessions: vec![session("again", regimes(0, 30, 0, 10), Some(2))],
            ..Timing::default()
        };
        let view = render(&old, &new, Duration::from_secs(1));
        assert_eq!(
            row(&view, "again").unwrap().0,
            [0.0, 75.0, 0.0, 0.0, 0.0, 25.0]
        );
    }

    #[test]
    fn the_server_lines_show_tails_slow_routes_and_fanout_of_the_interval() {
        let route = |name: &str, time: Histogram| RequestTiming {
            route: name.into(),
            time,
        };
        let old = Timing {
            journal_sync: histogram(&[(11, 1_000)]),
            requests: vec![
                route("GET /v1/info", histogram(&[(1, 50)])),
                route("POST /v1/sessions", histogram(&[(17, 1)])),
            ],
            fanout: Fanout {
                dropped: 3,
                removed: 1,
                reattached: 0,
            },
            ..Timing::default()
        };
        let new = Timing {
            // 98 syncs under 2 ms and two in [4.2 s, ...) this interval
            journal_sync: histogram(&[(11, 1_098), (23, 2)]),
            requests: vec![
                route("GET /v1/info", histogram(&[(1, 60)])),
                // [67 ms, 134 ms): slow
                route("POST /v1/sessions", histogram(&[(17, 3)])),
            ],
            fanout: Fanout {
                dropped: 10,
                removed: 1,
                reattached: 2,
            },
            ..Timing::default()
        };
        let view = render(&old, &new, Duration::from_secs(1));
        assert!(
            view.contains("\njournal_sync p50 <2.1ms p99 >=4.3s (100)\nlock_wait -\n"),
            "{view}"
        );
        assert!(
            view.contains("\nslow POST /v1/sessions p99 <134ms (2)\n"),
            "{view}"
        );
        assert!(
            view.contains("fanout: 7 dropped, 0 removed, 2 reattached\n"),
            "{view}"
        );
        // no turn time: no total row and no session rows.
        assert!(!view.contains("all sessions"), "{view}");
        assert!(view.trim_end().ends_with("WORST SYNC"), "{view}");
    }

    #[test]
    fn a_histogram_that_went_back_or_changed_edges_counts_from_zero() {
        let old = histogram(&[(1, 5), (2, 5)]);
        assert_eq!(
            recorded(Some(&old), &histogram(&[(1, 7), (2, 9)]))[1..3],
            [2, 4]
        );
        // a restarted server that has counted more in all, but less in one
        // bucket, still started again.
        let again = histogram(&[(1, 2), (2, 40)]);
        assert_eq!(recorded(Some(&old), &again), again.counts);
        let mut other = histogram(&[(1, 9), (2, 9)]);
        other.upper_ns[0] = 512;
        assert_eq!(recorded(Some(&old), &other), other.counts);
    }

    #[test]
    fn a_session_before_its_first_record_sync_shows_a_dash() {
        let new = Timing {
            sessions: vec![session("fresh", regimes(10, 0, 0, 0), Some(0))],
            ..Timing::default()
        };
        let view = render(&Timing::default(), &new, Duration::from_secs(1));
        assert_eq!(row(&view, "fresh").expect(&view).1, "-");
    }

    #[test]
    fn a_frame_fits_the_screen_without_scrolling() {
        let text = (0..10)
            .map(|n| format!("line {n} is long"))
            .collect::<Vec<_>>();
        let mut out = Vec::new();
        draw(&mut out, &text.join("\n"), (6, 4)).unwrap();
        let out = String::from_utf8(out).unwrap();
        // three rows of text, cut to six columns; the fourth stays empty.
        assert_eq!(out.matches("\r\n").count(), 3, "{out:?}");
        assert!(out.contains("line 2") && !out.contains("line 3"), "{out:?}");
        assert!(!out.contains("line 0 "), "{out:?}");
    }

    #[test]
    fn the_total_row_adds_the_session_rows_and_a_tiny_dip_is_no_restart() {
        // the server-wide total counts a regime only once it ends, so a
        // model call still open shows in its session's row alone.
        let old = Timing {
            sessions: vec![
                session("s1", regimes(1_000, 500, 0, 0), None),
                session("s2", regimes(0, 0, 0, 0), None),
            ],
            ..Timing::default()
        };
        let new = Timing {
            sessions: vec![
                // tools read a few ns back as a reading met a switch, while
                // the session's whole time grew.
                session("s1", regimes(31_000, 497, 0, 0), None),
                session("s2", regimes(0, 10_000, 0, 0), None),
            ],
            ..Timing::default()
        };
        let view = render(&old, &new, Duration::from_secs(1));
        assert_eq!(
            row(&view, "s1").expect(&view).0,
            [100.0, 0.0, 0.0, 0.0, 0.0, 0.0]
        );
        // 30 us of model and 10 us of tools between them.
        assert_eq!(
            row(&view, "all sessions").expect(&view).0,
            [75.0, 25.0, 0.0, 0.0, 0.0, 0.0]
        );
    }

    #[test]
    fn a_frame_fits_eighty_columns() {
        let id = "0123456789abcdef0123456789abcdef";
        let route = |name: &str, time: Histogram| RequestTiming {
            route: name.into(),
            time,
        };
        let slow = histogram(&[(23, 3)]);
        let new = Timing {
            journal_sync: histogram(&[(23, 99_999)]),
            lock_wait: histogram(&[(23, 99_999)]),
            sessions: vec![session(id, regimes(1, 1, 1, 1), Some(4_294_967_296))],
            requests: vec![
                route("POST /v1/sessions/{}/terminals/{}/input", slow.clone()),
                route("GET /v1/sessions/{}/events", slow.clone()),
                route("POST /v1/sessions/{}/commands", slow),
            ],
            fanout: Fanout {
                dropped: 99_999,
                removed: 99_999,
                reattached: 99_999,
            },
            ..Timing::default()
        };
        let view = render(&Timing::default(), &new, Duration::from_secs(1));
        for line in view.lines() {
            assert!(
                line.chars().count() <= 80,
                "{} columns: {line}",
                line.chars().count()
            );
        }
        let (shares, worst) = row(&view, &id[..ID]).expect(&view);
        assert_eq!((shares.len(), worst), (6, "4.3s"), "{view}");
        assert_eq!(view.matches("\nslow ").count(), 3, "{view}");
    }

    #[test]
    fn a_mailbox_keeps_the_newest_reading_and_quit_comes_first() {
        let mailbox = Mailbox::default();
        for n in 0..1_000 {
            mailbox.post(|pending| pending.reading = Some(Err(n.to_string())));
        }
        mailbox.post(|pending| pending.quit = true);
        let pending = mailbox.take();
        assert!(pending.quit);
        assert!(matches!(pending.reading, Some(Err(ref n)) if n == "999"));
        assert!(mailbox.pending.lock().unwrap().is_empty());
        // a taker already waiting wakes for a post from another thread.
        std::thread::scope(|scope| {
            let taken = scope.spawn(|| mailbox.take());
            mailbox.post(|pending| pending.resize = true);
            assert!(taken.join().unwrap().resize);
        });
    }

    #[test]
    fn the_period_is_jittered_within_a_quarter_of_the_interval() {
        let interval = Duration::from_secs(1);
        let periods: Vec<Duration> = (0..1_000)
            .map(|seed| period(&mut Jitter::seeded(seed), interval))
            .collect();
        let (low, high) = (interval * 3 / 4, interval * 5 / 4);
        assert!(
            periods.iter().all(|p| (low..high).contains(p)),
            "{periods:?}"
        );
        // spread over the window, not bunched at one end.
        assert!(periods.iter().any(|p| *p < interval * 4 / 5));
        assert!(periods.iter().any(|p| *p > interval * 6 / 5));
        assert_eq!(
            period(&mut Jitter::seeded(1), Duration::ZERO),
            Duration::ZERO
        );
    }

    #[test]
    fn the_interval_takes_seconds_within_bounds() {
        assert_eq!(interval("2").unwrap(), Duration::from_secs(2));
        assert_eq!(interval("0.5").unwrap(), Duration::from_millis(500));
        for bad in ["0", "-1", "1s", "", "NaN", "inf", "3601"] {
            assert!(matches!(interval(bad), Err(Error::Usage(_))), "{bad}");
        }
    }

    #[test]
    fn durations_read_in_three_digits() {
        for (ns, text) in [
            (0, "0ns"),
            (999, "999ns"),
            (1_500, "1.5us"),
            (42_000, "42us"),
            (4_200_000, "4.2ms"),
            (134_217_728, "134ms"),
            (4_294_967_296, "4.3s"),
        ] {
            assert_eq!(duration(ns), text);
        }
    }
}
