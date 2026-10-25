//! Process-local RED metrics; never retains requests, errors, or credentials.
use crate::{Error, Message, Progress, Provider, Request, Response};
use ev_protocol::provider_metrics::{ProviderMetricBucket, ProviderMetricRow, ProviderMetrics};
use std::{
    collections::BTreeMap,
    sync::{Mutex, OnceLock, atomic::AtomicBool},
    time::Instant,
};

const SERIES: usize = 128;
const BOUNDS: [u64; 24] = [
    10,
    25,
    50,
    100,
    250,
    500,
    1000,
    2000,
    5000,
    10000,
    15000,
    30000,
    45000,
    60000,
    90000,
    120_000,
    180_000,
    300_000,
    600_000,
    900_000,
    1_800_000,
    3_600_000,
    7_200_000,
    u64::MAX,
];
type Key = (String, String, String);
#[derive(Clone, Default)]
struct Bucket {
    calls: u64,
    errors: u64,
    cancelled: u64,
    retries: u64,
    hist: [u64; 24],
}
impl Bucket {
    fn add(&mut self, other: &Self) {
        self.calls += other.calls;
        self.errors += other.errors;
        self.cancelled += other.cancelled;
        self.retries += other.retries;
        for (a, b) in self.hist.iter_mut().zip(other.hist) {
            *a += b;
        }
    }
    fn percentile(&self, percent: u64, floor: u64) -> Option<u64> {
        let count: u64 = self.hist.iter().sum();
        if count < floor {
            return None;
        }
        let rank = (count * percent).div_ceil(100);
        let mut n = 0;
        for (i, v) in self.hist.iter().enumerate() {
            n += v;
            if n >= rank {
                // the overflow sentinel is not a finite latency estimate.
                return (BOUNDS[i] != u64::MAX).then_some(BOUNDS[i]);
            }
        }
        None
    }
}
#[derive(Default)]
struct Series {
    buckets: BTreeMap<i64, Bucket>,
    in_flight: u64,
}
pub struct Collector {
    started: i64,
    rows: BTreeMap<Key, Series>,
    dropped: u64,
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
            rows: BTreeMap::new(),
            dropped: 0,
        }
    }
    fn begin(&mut self, key: &Key, at: i64) -> bool {
        self.rows.retain(|_, row| {
            row.buckets
                .retain(|minute, _| *minute >= at / 60 - 59 && *minute <= at / 60);
            row.in_flight > 0 || !row.buckets.is_empty()
        });
        if !self.rows.contains_key(key) && self.rows.len() >= SERIES {
            self.dropped += 1;
            return false;
        }
        self.rows.entry(key.clone()).or_default().in_flight += 1;
        true
    }
    fn finish(&mut self, key: &Key, at: i64, result: &Result<Response, Error>, ms: u64) {
        let Some(row) = self.rows.get_mut(key) else {
            return;
        };
        row.in_flight = row.in_flight.saturating_sub(1);
        if matches!(result, Err(e) if matches!(e.cause(), Error::CompactionUnsupported)) {
            return;
        }
        row.buckets
            .retain(|minute, _| *minute >= at / 60 - 59 && *minute <= at / 60);
        let bucket = row.buckets.entry(at / 60).or_default();
        bucket.calls += 1;
        match result {
            Ok(response) => {
                bucket.retries += response.stats.retries as u64;
                let i = BOUNDS.iter().position(|bound| ms <= *bound).unwrap_or(23);
                bucket.hist[i] += 1;
            }
            Err(e) if matches!(e.cause(), Error::Cancelled) => bucket.cancelled += 1,
            Err(_) => bucket.errors += 1,
        }
    }
    fn snapshot(&self, at: i64, window: u64) -> ProviderMetrics {
        let first = at / 60 - i64::try_from(window / 60).expect("bounded metrics window") + 1;
        let mut rows = Vec::new();
        for ((provider, model, effort), series) in &self.rows {
            let mut total = Bucket::default();
            let mut buckets = Vec::new();
            for minute in first..=at / 60 {
                let bucket = series.buckets.get(&minute).cloned().unwrap_or_default();
                total.add(&bucket);
                buckets.push(ProviderMetricBucket {
                    start: stamp(minute * 60),
                    observed_seconds: u64::try_from(
                        at.min((minute + 1) * 60) - self.started.max(minute * 60),
                    )
                    .unwrap_or(0),
                    calls: bucket.calls,
                    errors: bucket.errors,
                    cancelled: bucket.cancelled,
                    p50_ms: bucket.percentile(50, 1),
                });
            }
            if total.calls == 0 && series.in_flight == 0 {
                continue;
            }
            rows.push(ProviderMetricRow {
                provider: provider.clone(),
                model: model.clone(),
                effort: effort.clone(),
                calls: total.calls,
                errors: total.errors,
                cancelled: total.cancelled,
                retries: total.retries,
                in_flight: series.in_flight,
                p50_ms: total.percentile(50, 1),
                p95_ms: total.percentile(95, 20),
                p99_ms: total.percentile(99, 100),
                buckets,
            });
        }
        ProviderMetrics {
            started_at: stamp(self.started),
            window_seconds: window,
            observed_seconds: u64::try_from(at - self.started.max(first * 60)).unwrap_or(0),
            bucket_seconds: 60,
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
    global()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .snapshot(now(), window)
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
            let mut c = global()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(row) = c.rows.get_mut(self.key) {
                row.in_flight = row.in_flight.saturating_sub(1);
            }
        }
    }
}
impl Measured {
    fn call(&self, call: impl FnOnce() -> Result<Response, Error>) -> Result<Response, Error> {
        let tracked = global()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .begin(&self.key, now());
        let mut flight = Flight {
            key: &self.key,
            tracked,
        };
        let start = Instant::now();
        let result = call();
        if tracked {
            global()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .finish(
                    &self.key,
                    now(),
                    &result,
                    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
                );
            flight.tracked = false;
        }
        result
    }
}
impl Provider for Measured {
    fn model(&self) -> &str {
        self.inner.model()
    }
    fn complete(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Response, Error> {
        self.call(|| self.inner.complete(request, cancel, progress))
    }
    fn compact(&self, request: &Request, cancel: &AtomicBool) -> Result<Response, Error> {
        self.call(|| self.inner.compact(request, cancel))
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
    #[test]
    fn windows_floors_outcomes_and_expiry() {
        let mut c = Collector::new(0);
        let key = ("codex".into(), "model".into(), "high".into());
        for _ in 0..100 {
            assert!(c.begin(&key, 60));
            c.finish(&key, 60, &Ok(Response::default()), 123);
        }
        assert!(c.begin(&key, 60));
        c.finish(&key, 60, &Err(Error::Cancelled), 999);
        assert!(c.begin(&key, 60));
        c.finish(&key, 60, &Err(Error::Transport("secret".into())), 999);
        assert!(c.begin(&key, 60));
        c.finish(&key, 60, &Err(Error::CompactionUnsupported), 999);
        let s = c.snapshot(60, 900);
        let row = &s.rows[0];
        assert_eq!(
            (row.calls, row.errors, row.cancelled, row.in_flight),
            (102, 1, 1, 0)
        );
        assert_eq!(row.p99_ms, Some(250));
        assert_eq!(row.buckets.len(), 15);
        assert_eq!(c.snapshot(3660, 3600).rows, []);
        assert_eq!(Bucket::default().percentile(50, 1), None);
        let mut b = Bucket::default();
        b.hist[0] = 19;
        assert_eq!(b.percentile(95, 20), None);
        b.hist[0] = 99;
        assert_eq!(b.percentile(99, 100), None);
    }
    #[test]
    fn overflow_is_unavailable_not_a_fabricated_latency() {
        let mut bucket = Bucket::default();
        bucket.hist[0] = 98;
        bucket.hist[BOUNDS.len() - 1] = 2;
        assert_eq!(bucket.percentile(50, 1), Some(10));
        assert_eq!(bucket.percentile(99, 100), None);
    }

    #[test]
    fn exposure_clips_startup_and_partial_minutes() {
        let mut c = Collector::new(62);
        let key = ("p".into(), "m".into(), "e".into());
        assert!(c.begin(&key, 62));
        c.finish(&key, 63, &Ok(Response::default()), 10);
        let early = c.snapshot(67, 900);
        assert_eq!(early.observed_seconds, 5);
        assert_eq!(early.rows[0].buckets.last().unwrap().observed_seconds, 5);
        assert!(
            early.rows[0].buckets[..14]
                .iter()
                .all(|b| b.observed_seconds == 0)
        );
        let later = c.snapshot(125, 900);
        assert_eq!(later.observed_seconds, 63);
        assert_eq!(later.rows[0].buckets[13].observed_seconds, 58);
        assert_eq!(later.rows[0].buckets[14].observed_seconds, 5);
        assert_eq!(c.snapshot(4000, 900).observed_seconds, 880);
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
        assert_eq!(p.context_budget(), Some((10, 8)));
        assert_eq!(p.replay_size(&Message::default()), 7);
        let cancel = AtomicBool::new(false);
        let request = Request::default();
        assert!(p.compact(&request, &cancel).is_err());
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
