//! Process-local RED metrics; never retains requests, errors, or credentials.
use crate::{Error, Message, Progress, Provider, Request, Response};
use ev_protocol::provider_metrics::{ProviderMetricPoint, ProviderMetricRow, ProviderMetrics};
use std::{
    collections::BTreeMap,
    sync::{Mutex, OnceLock, atomic::AtomicBool},
    time::Instant,
};

const SERIES: usize = 128;
// two hours support a one-hour chart of rolling one-hour windows.
const RETENTION: i64 = 7200;
const DURATIONS: usize = 8192;
type Key = (String, String, String);
#[derive(Clone, Default)]
struct Bucket {
    calls: u64,
    errors: u64,
    cancelled: u64,
    retries: u64,
    successes: u64,
    durations: Vec<u64>,
}
impl Bucket {
    fn add(&mut self, other: &Self) {
        self.calls += other.calls;
        self.errors += other.errors;
        self.cancelled += other.cancelled;
        self.retries += other.retries;
        self.successes += other.successes;
        self.durations.extend_from_slice(&other.durations);
    }
    fn complete(&self) -> bool {
        self.successes == self.durations.len() as u64
    }
    fn percentile(&mut self, percent: usize, floor: u64) -> Option<u64> {
        if !self.complete() || self.successes < floor {
            return None;
        }
        // nearest rank is always an observed integer-millisecond duration;
        // selecting it needs no sort of the whole window.
        let rank = (self.durations.len() * percent).div_ceil(100) - 1;
        Some(*self.durations.select_nth_unstable(rank).1)
    }
}
#[derive(Clone, Default)]
struct Series {
    buckets: BTreeMap<i64, Bucket>,
    stored: usize,
    in_flight: u64,
}
impl Series {
    fn prune(&mut self, at: i64) {
        while self
            .buckets
            .first_key_value()
            .is_some_and(|(t, _)| *t <= at - RETENTION)
        {
            let (_, expired) = self.buckets.pop_first().expect("expired bucket");
            self.stored -= expired.durations.len();
        }
    }
    /// Makes room for a newer duration: the oldest retained one goes, so
    /// only windows that reach back to it lose their percentiles.
    fn evict_oldest(&mut self) {
        if let Some(bucket) = self.buckets.values_mut().find(|b| !b.durations.is_empty()) {
            bucket.durations.pop();
            self.stored -= 1;
        }
    }
    fn interval(&self, at: i64, window: i64) -> Bucket {
        use std::ops::Bound::{Excluded, Included};
        let mut total = Bucket::default();
        for (_, bucket) in self.buckets.range((Excluded(at - window), Included(at))) {
            total.add(bucket);
        }
        total
    }
}
#[derive(Clone)]
pub struct Collector {
    started: i64,
    watermark: i64,
    rows: BTreeMap<Key, Series>,
    dropped: u64,
    duration_capacity: usize,
}
fn now() -> i64 {
    // anchor wall timestamps once; rolling exposure must not follow clock corrections.
    static CLOCK: OnceLock<(i64, Instant)> = OnceLock::new();
    let (epoch, start) = CLOCK.get_or_init(|| (chrono::Utc::now().timestamp(), Instant::now()));
    epoch.saturating_add(i64::try_from(start.elapsed().as_secs()).unwrap_or(i64::MAX))
}
fn stamp(seconds: i64) -> String {
    chrono::DateTime::from_timestamp(seconds, 0)
        .unwrap_or_default()
        .to_rfc3339()
}
fn label(value: &str) -> String {
    if value.len() <= 96
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
    {
        value.into()
    } else {
        "other".into()
    }
}
impl Collector {
    fn new(at: i64) -> Self {
        Self {
            started: at,
            watermark: at,
            duration_capacity: DURATIONS,
            rows: BTreeMap::new(),
            dropped: 0,
        }
    }
    fn prune(&mut self, at: i64) {
        self.watermark = self.watermark.max(at);
        self.rows.retain(|_, row| {
            row.prune(self.watermark);
            row.in_flight > 0 || !row.buckets.is_empty()
        });
    }
    fn begin(&mut self, key: &Key, at: i64) -> bool {
        if !self.rows.contains_key(key) {
            self.prune(at);
        }
        if !self.rows.contains_key(key) && self.rows.len() >= SERIES {
            self.dropped += 1;
            return false;
        }
        self.rows.entry(key.clone()).or_default().in_flight += 1;
        true
    }
    fn finish(&mut self, key: &Key, at: i64, result: &Result<Response, Error>, ms: u64) {
        self.watermark = self.watermark.max(at);
        let Some(row) = self.rows.get_mut(key) else {
            return;
        };
        row.in_flight = row.in_flight.saturating_sub(1);
        row.prune(self.watermark);
        if at <= self.watermark - RETENTION
            || matches!(result, Err(e) if matches!(e.cause(), Error::CompactionUnsupported))
        {
            return;
        }
        let bucket = row.buckets.entry(at).or_default();
        bucket.calls += 1;
        match result {
            Ok(response) => {
                bucket.retries += response.stats.retries as u64;
                bucket.successes += 1;
                bucket.durations.push(ms);
                row.stored += 1;
                // at capacity the newest windows keep their percentiles.
                if row.stored > self.duration_capacity {
                    row.evict_oldest();
                }
            }
            Err(e) if matches!(e.cause(), Error::Cancelled) => bucket.cancelled += 1,
            Err(_) => bucket.errors += 1,
        }
    }
    fn snapshot(&self, at: i64, window: u64) -> ProviderMetrics {
        let width = i64::try_from(window).expect("bounded metrics window");
        let exposure = |t: i64| u64::try_from(t - self.started.max(t - width)).unwrap_or(0);
        let mut rows = Vec::new();
        for ((provider, model, effort), series) in &self.rows {
            let mut total = series.interval(at, width);
            if total.calls == 0 && series.in_flight == 0 {
                continue;
            }
            let points = (0..=window / 60)
                .map(|i| {
                    let t = at - width + i64::try_from(i * 60).expect("bounded chart");
                    let mut interval = series.interval(t, width);
                    ProviderMetricPoint {
                        at: stamp(t),
                        observed_seconds: exposure(t),
                        successes: interval.successes,
                        latency_complete: interval.complete(),
                        p99_ms: interval.percentile(99, 100),
                    }
                })
                .collect();
            rows.push(ProviderMetricRow {
                provider: provider.clone(),
                model: model.clone(),
                effort: effort.clone(),
                calls: total.calls,
                errors: total.errors,
                cancelled: total.cancelled,
                retries: total.retries,
                in_flight: series.in_flight,
                successes: total.successes,
                latency_complete: total.complete(),
                p50_ms: total.percentile(50, 1),
                p95_ms: total.percentile(95, 20),
                p99_ms: total.percentile(99, 100),
                points,
            });
        }
        ProviderMetrics {
            started_at: stamp(self.started),
            window_seconds: window,
            observed_seconds: exposure(at),
            point_seconds: 60,
            coverage: "native-provider-calls".into(),
            rows,
            dropped_series_calls: self.dropped,
        }
    }
}

fn global() -> &'static Mutex<Collector> {
    static METRICS: OnceLock<Mutex<Collector>> = OnceLock::new();
    METRICS.get_or_init(|| Mutex::new(Collector::new(now())))
}
pub fn initialize() {
    let _ = global();
}
pub fn snapshot(window: u64) -> ProviderMetrics {
    // clone only bounded retained state under the lock; sorting stays outside it.
    let (collector, at) = {
        let mut collector = crate::lock(global());
        let at = now();
        collector.prune(at);
        (collector.clone(), at)
    };
    collector.snapshot(at, window)
}

pub(crate) fn wrap(inner: Box<dyn Provider>, provider: &str, effort: &str) -> Box<dyn Provider> {
    let key = (label(provider), label(inner.model()), label(effort));
    Box::new(Measured { inner, key })
}
struct Measured {
    inner: Box<dyn Provider>,
    key: Key,
}
struct Flight<'a> {
    key: &'a Key,
    tracked: bool,
}
impl Drop for Flight<'_> {
    fn drop(&mut self) {
        if self.tracked {
            let mut c = crate::lock(global());
            if let Some(row) = c.rows.get_mut(self.key) {
                row.in_flight = row.in_flight.saturating_sub(1);
            }
        }
    }
}
impl Measured {
    fn call(&self, call: impl FnOnce() -> Result<Response, Error>) -> Result<Response, Error> {
        let tracked = crate::lock(global()).begin(&self.key, now());
        let mut flight = Flight {
            key: &self.key,
            tracked,
        };
        let start = Instant::now();
        let result = call();
        let elapsed = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        let completed = now();
        if tracked {
            crate::lock(global()).finish(&self.key, completed, &result, elapsed);
            flight.tracked = false;
        }
        result
    }
}
impl Provider for Measured {
    fn model(&self) -> &str {
        self.inner.model()
    }
    fn supports_commentary_phase(&self) -> bool {
        self.inner.supports_commentary_phase()
    }
    fn history_effort(&self) -> Option<crate::ReasoningEffort> {
        self.inner.history_effort()
    }
    fn complete(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Response, Error> {
        self.call(|| self.inner.complete(request, cancel, progress))
    }
    fn compact(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Response, Error> {
        self.call(|| self.inner.compact(request, cancel, progress))
    }
    fn supports_native_replay(&self) -> bool {
        self.inner.supports_native_replay()
    }
    fn context_budget(&self) -> Option<(usize, usize)> {
        self.inner.context_budget()
    }
    fn replay_size(&self, message: &Message) -> usize {
        self.inner.replay_size(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key() -> Key {
        ("p".into(), "m".into(), "e".into())
    }
    fn success(c: &mut Collector, at: i64, ms: u64) {
        assert!(c.begin(&key(), at));
        c.finish(&key(), at, &Ok(Response::default()), ms);
    }
    #[test]
    fn observed_nearest_rank_and_success_floors() {
        let mut c = Collector::new(0);
        for _ in 0..19 {
            success(&mut c, 123, 10);
        }
        assert_eq!(c.snapshot(123, 900).rows[0].p95_ms, None);
        success(&mut c, 123, 10);
        assert_eq!(c.snapshot(123, 900).rows[0].p95_ms, Some(10));
        for _ in 20..98 {
            success(&mut c, 123, 10);
        }
        success(&mut c, 123, 39);
        for error in [
            Error::Cancelled,
            Error::Transport("secret".into()),
            Error::CompactionUnsupported,
        ] {
            assert!(c.begin(&key(), 123));
            c.finish(&key(), 123, &Err(error), 999);
        }
        assert_eq!(c.snapshot(123, 900).rows[0].p99_ms, None);
        success(&mut c, 123, 8000);
        let s = c.snapshot(123, 900);
        let r = &s.rows[0];
        assert_eq!(
            (r.calls, r.errors, r.cancelled, r.in_flight),
            (102, 1, 1, 0)
        );
        assert_eq!(
            (r.p50_ms, r.p95_ms, r.p99_ms),
            (Some(10), Some(10), Some(39))
        );
        assert_eq!(r.points.len(), 16);
        assert_eq!(r.points.last().unwrap().p99_ms, r.p99_ms);
    }
    #[test]
    fn exact_second_boundaries_exposure_and_stale_window() {
        let mut c = Collector::new(62);
        for at in [63_u64, 64, 963, 964] {
            success(&mut c, at.cast_signed(), at);
        }
        let s = c.snapshot(963, 900);
        assert_eq!(s.observed_seconds, 900);
        assert_eq!(s.rows[0].calls, 2);
        assert_eq!(s.rows[0].p50_ms, Some(64));
        assert_eq!(c.snapshot(67, 900).observed_seconds, 5);
        assert_eq!(c.snapshot(4564, 3600).rows, []);
    }
    #[test]
    fn historical_windows_need_predecessor_hour_and_idle_is_not_a_gap() {
        let mut c = Collector::new(0);
        for _ in 0..100 {
            success(&mut c, 61, 8000);
        }
        for _ in 0..100 {
            success(&mut c, 3601, 39);
        }
        let s = c.snapshot(7200, 3600);
        let r = &s.rows[0];
        assert_eq!(r.points.len(), 61);
        assert_eq!(r.points[0].p99_ms, Some(8000));
        assert_eq!(r.points[1].p99_ms, Some(8000));
        assert_eq!(r.points[2].p99_ms, Some(39));
        assert_eq!(r.points.last().unwrap().p99_ms, r.p99_ms);
        assert_eq!(r.p99_ms, Some(39));
        assert_eq!(c.snapshot(60, 3600).rows, []);
    }
    #[test]
    fn capacity_keeps_counts_and_recovers_without_biased_quantiles() {
        let mut c = Collector::new(0);
        c.duration_capacity = 1;
        success(&mut c, 1, 10);
        success(&mut c, 2, 39);
        let r = &c.snapshot(2, 900).rows[0];
        assert_eq!((r.calls, r.successes), (2, 2));
        assert!(!r.latency_complete);
        assert_eq!((r.p50_ms, r.p95_ms, r.p99_ms), (None, None, None));
        // the older duration made room for the newer one.
        assert_eq!(c.snapshot(1, 900).rows[0].p50_ms, None);
        success(&mut c, 7203, 55);
        let s = c.snapshot(7203, 900);
        assert!(s.rows[0].latency_complete);
        assert_eq!(s.rows[0].p50_ms, Some(55));
    }
    #[test]
    fn delayed_completion_does_not_rewind_pruning_or_drop_newer_data() {
        let mut c = Collector::new(0);
        assert!(c.begin(&key(), 0));
        success(&mut c, 8000, 39);
        c.finish(&key(), 7999, &Ok(Response::default()), 10);
        assert_eq!(c.watermark, 8000);
        assert_eq!(c.snapshot(8000, 900).rows[0].calls, 2);
        assert!(c.begin(&key(), 8000));
        c.finish(&key(), 1, &Ok(Response::default()), 1);
        assert_eq!(c.snapshot(8000, 900).rows[0].calls, 2);
    }
    #[test]
    fn retries_in_flight_and_missing_samples_remain_independent() {
        let mut c = Collector::new(62);
        assert!(c.begin(&key(), 63));
        let s = c.snapshot(67, 900);
        assert_eq!(s.observed_seconds, 5);
        assert_eq!(s.rows[0].in_flight, 1);
        assert_eq!(s.rows[0].p50_ms, None);
        assert!(s.rows[0].points.iter().all(|p| p.p99_ms.is_none()));
        assert!(
            s.rows[0].points[..15]
                .iter()
                .all(|p| p.observed_seconds == 0)
        );
        let mut response = Response::default();
        response.stats.retries = 3;
        c.finish(&key(), 68, &Ok(response), 39);
        let s = c.snapshot(68, 900);
        assert_eq!((s.rows[0].in_flight, s.rows[0].retries), (0, 3));
        assert_eq!(s.rows[0].p50_ms, Some(39));
    }
    #[test]
    fn cap_omissions_only_invalidate_affected_windows_and_points() {
        let mut c = Collector::new(0);
        c.duration_capacity = 100;
        for _ in 0..100 {
            success(&mut c, 1, 39);
        }
        success(&mut c, 61, 8000);
        let s = c.snapshot(901, 900);
        let r = &s.rows[0];
        // the current window kept the newest duration...
        assert!(r.latency_complete);
        assert_eq!(r.p50_ms, Some(8000));
        // ...which the oldest minute gave up a duration for.
        assert!(!r.points[0].latency_complete);
        assert_eq!(r.points[0].p99_ms, None);
        assert!(!r.points[1].latency_complete);
        assert_eq!(r.points[1].p99_ms, None);
        // missing duration expired from the queried window, even before retention.
        assert!(c.begin(&key(), 962));
        c.finish(&key(), 962, &Err(Error::Cancelled), 0);
        let s = c.snapshot(962, 900);
        assert!(s.rows[0].latency_complete);
        assert_eq!(s.rows[0].successes, 0);
        assert_eq!(s.rows[0].calls, 1);
    }
    /// Sustained calls past the capacity give up the oldest durations,
    /// so the current window keeps its percentiles while it fits.
    #[test]
    fn sustained_load_keeps_the_current_window() {
        let mut c = Collector::new(0);
        c.duration_capacity = 100;
        for i in 1..=150 {
            success(&mut c, i * 10, 39);
        }
        let r = &c.snapshot(1500, 900).rows[0];
        assert_eq!(r.successes, 90);
        assert!(r.latency_complete);
        assert_eq!(r.p50_ms, Some(39));
        assert!(!c.snapshot(500, 900).rows[0].latency_complete);
    }
    #[test]
    fn cardinality_and_labels_are_bounded() {
        let mut c = Collector::new(0);
        for i in 0..SERIES {
            assert!(c.begin(&(i.to_string(), "m".into(), "e".into()), 0));
        }
        assert!(!c.begin(&("overflow".into(), "m".into(), "e".into()), 0));
        assert_eq!(c.rows.len(), SERIES);
        assert_eq!(c.dropped, 1);
        assert_eq!(label("https://secret?key=x"), "other");
    }
    struct Fake;
    impl Provider for Fake {
        fn supports_native_replay(&self) -> bool {
            true
        }
        fn model(&self) -> &'static str {
            "metrics-test-model"
        }
        fn complete(
            &self,
            _: &Request,
            _: &AtomicBool,
            _: &mut dyn FnMut(Progress),
        ) -> Result<Response, Error> {
            Ok(Response::default())
        }
        fn context_budget(&self) -> Option<(usize, usize)> {
            Some((10, 8))
        }
        fn replay_size(&self, _: &Message) -> usize {
            7
        }
    }
    #[test]
    fn wrapper_forwards_and_does_not_count_construction_or_unsupported_compaction() {
        let p = wrap(Box::new(Fake), "metrics-test", "low");
        assert!(p.supports_native_replay());
        assert_eq!(p.context_budget(), Some((10, 8)));
        assert_eq!(p.replay_size(&Message::default()), 7);
        let cancel = AtomicBool::new(false);
        let request = Request::default();
        assert!(p.compact(&request, &cancel, &mut |_| {}).is_err());
        assert!(p.complete(&request, &cancel, &mut |_| {}).is_ok());
        let s = snapshot(900);
        let row = s
            .rows
            .iter()
            .find(|r| r.provider == "metrics-test")
            .unwrap();
        assert_eq!(row.calls, 1);
        assert_eq!(row.errors, 0);
        assert_eq!(row.in_flight, 0);
    }
}
