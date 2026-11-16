//! The supervisor of one follow: it runs the source and keeps it going
//! when the session is not there yet.
//!
//! Contract: batches pass from the source to the folder through here.
//! `Missing` is not terminal. A subagent call can show before its child
//! session exists, so the supervisor swallows `Missing` for [`GRACE`]
//! (about 20 s) from the first one, and starts the source again after a
//! growing delay (250 ms doubling to 2 s) whenever it returns after
//! reporting one. Once the grace has passed `Missing` goes on to the
//! folder, which publishes it, and the source is started again every
//! [`SLOW`] (10 s) for as long as the follow lives. A `Connected` signal
//! ends the wait. A source that returns without reporting `Missing` has
//! ended: the folder's channel closes and it publishes what it holds.
//!
//! Invariant: the cursor a source is started with always equals the
//! last persisted sequence the folder has, or the stream begins with
//! `Reset`. The supervisor keeps the cursor: it moves past a persisted
//! event (or an unreadable one) only after the folder's channel took the
//! batch that carried it, and back to zero at a `Reset`. Every start of
//! the source, after `Missing` included, passes it as `after`; a server
//! that no longer has that cursor makes the source say `Reset`, which
//! empties the folder before the replay from zero. Starting from zero
//! against a folder that holds events would fold the replay twice.
//! Inside the source the same holds for a reconnect (see
//! `source::client::follow`, whose cursor counts what `out` took).

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::{self, Sender};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::directory::SessionKey;
use crate::source::{Batch, BoxFuture, Signal, Source};

/// Batches in flight between a source and its folder: the back-pressure.
pub(crate) const CHANNEL: usize = 8;
/// How long `Missing` is held back from the folder.
pub(crate) const GRACE: Duration = Duration::from_secs(20);
/// The first delay before the source is started again.
const FAST: Duration = Duration::from_millis(250);
/// The longest delay inside the grace.
const FAST_MAX: Duration = Duration::from_secs(2);
/// The delay between attempts once `Missing` is published.
pub(crate) const SLOW: Duration = Duration::from_secs(10);

/// What the supervisor knows of a session that was not there.
#[derive(Default)]
struct Missing {
    /// When the first `Missing` of this wait arrived.
    since: Option<Instant>,
    attempts: u32,
    /// The source reported `Missing` and a retry is owed.
    owed: bool,
}

impl Missing {
    /// Holds back the `Missing` signals of `batch` that arrive inside the
    /// grace, and ends the wait at a `Connected`.
    fn filter(&mut self, batch: &mut Batch, now: Instant) {
        batch.signals.retain(|signal| match signal {
            Signal::Connected => {
                *self = Self::default();
                true
            }
            Signal::Missing | Signal::MissingReason(_) => {
                self.owed = true;
                let since = *self.since.get_or_insert(now);
                now.duration_since(since) >= GRACE
            }
            _ => true,
        });
    }

    /// How long to wait before starting the source again; `None` when the
    /// source ended without reporting a missing session.
    fn retry_delay(&mut self, now: Instant) -> Option<Duration> {
        if !std::mem::take(&mut self.owed) {
            return None;
        }
        let since = self.since.unwrap_or(now);
        if now.duration_since(since) >= GRACE {
            return Some(SLOW);
        }
        let delay = FAST
            .saturating_mul(1u32.checked_shl(self.attempts).unwrap_or(u32::MAX))
            .min(FAST_MAX);
        self.attempts = self.attempts.saturating_add(1);
        Some(delay)
    }
}

/// The cursor after the folder took `signals`.
fn cursor_after(mut cursor: u64, signals: &[Signal]) -> u64 {
    for signal in signals {
        match signal {
            Signal::Event(event) if event.persisted() => cursor = event.seq,
            Signal::Unreadable(seq, _) => cursor = *seq,
            Signal::Reset => cursor = 0,
            _ => {}
        }
    }
    cursor
}

/// Resolves when the source's future ends, and never after.
async fn ended(run: &mut Option<BoxFuture<'static, ()>>) {
    match run {
        Some(future) => {
            future.await;
            *run = None;
        }
        None => std::future::pending().await,
    }
}

/// Runs `source` for `session` and forwards its batches to `out` until
/// `cancel` fires, the folder goes away, or the source ends.
pub(crate) async fn supervise(
    source: Arc<dyn Source>,
    session: SessionKey,
    cancel: CancellationToken,
    out: Sender<Batch>,
) {
    let mut missing = Missing::default();
    // the last persisted sequence the folder has: see the module doc.
    let mut cursor = 0;
    loop {
        let attempt = cancel.child_token();
        let (tx, mut rx) = mpsc::channel(CHANNEL);
        let mut run = Some(source.follow(session.clone(), cursor, attempt.clone(), tx));
        loop {
            let batch = tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                batch = rx.recv() => batch,
                () = ended(&mut run) => continue,
            };
            // the source's sender is gone and its batches are drained.
            let Some(mut batch) = batch else { break };
            missing.filter(&mut batch, Instant::now());
            if batch.signals.is_empty() {
                continue;
            }
            let next = cursor_after(cursor, &batch.signals);
            tokio::select! {
                () = cancel.cancelled() => return,
                sent = out.send(batch) => if sent.is_err() { return },
            }
            cursor = next;
        }
        attempt.cancel();
        let Some(delay) = missing.retry_delay(Instant::now()) else {
            return;
        };
        tokio::select! {
            () = cancel.cancelled() => return,
            () = tokio::time::sleep(delay) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use parking_lot::Mutex;

    use super::*;
    use crate::directory::DirectoryUpdate;

    /// A source that reports `Missing` and returns, until `appears`
    /// attempts have passed; then it connects and stays.
    struct Late {
        calls: Arc<Mutex<Vec<Duration>>>,
        started: Instant,
        appears: Option<usize>,
    }

    impl Source for Late {
        fn follow(
            &self,
            _session: SessionKey,
            _after: u64,
            cancel: CancellationToken,
            out: Sender<Batch>,
        ) -> BoxFuture<'static, ()> {
            let calls = Arc::clone(&self.calls);
            let at = self.started.elapsed();
            let attempt = {
                let mut calls = calls.lock();
                calls.push(at);
                calls.len()
            };
            let appears = self.appears.is_some_and(|n| attempt >= n);
            Box::pin(async move {
                if appears {
                    let _ = out.send(Batch::now(vec![Signal::Connected])).await;
                    cancel.cancelled().await;
                } else {
                    let _ = out.send(Batch::now(vec![Signal::Missing])).await;
                }
            })
        }

        fn watch(
            &self,
            _: CancellationToken,
            _: Sender<DirectoryUpdate>,
        ) -> BoxFuture<'static, ()> {
            Box::pin(async {})
        }
    }

    fn late(appears: Option<usize>) -> (Arc<Late>, Arc<Mutex<Vec<Duration>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let source = Arc::new(Late {
            calls: Arc::clone(&calls),
            started: Instant::now(),
            appears,
        });
        (source, calls)
    }

    fn ms(calls: &Mutex<Vec<Duration>>) -> Vec<u64> {
        calls
            .lock()
            .iter()
            .map(|at| u64::try_from(at.as_millis()).unwrap_or(0))
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn missing_is_retried_then_published_then_retried_slowly() {
        let (source, calls) = late(None);
        let cancel = CancellationToken::new();
        let (out, mut folded) = mpsc::channel(8);
        let task = tokio::spawn(supervise(
            source,
            SessionKey::new("m", "s"),
            cancel.clone(),
            out,
        ));
        // inside the grace nothing reaches the folder.
        tokio::time::sleep(Duration::from_millis(19_900)).await;
        assert!(folded.try_recv().is_err(), "Missing is held back");
        let attempts = ms(&calls);
        assert_eq!(
            attempts[..6],
            [0, 250, 750, 1750, 3750, 5750],
            "doubling to 2 s: {attempts:?}"
        );
        assert!(attempts.windows(2).all(|w| w[1] - w[0] <= 2000));
        // the first attempt after the grace is published.
        tokio::time::sleep(Duration::from_millis(2100)).await;
        let batch = folded.try_recv().expect("Missing after the grace");
        assert_eq!(batch.signals, [Signal::Missing]);
        // then one attempt every 10 s.
        let at = ms(&calls).len();
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert_eq!(ms(&calls).len(), at + 1);
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert_eq!(ms(&calls).len(), at + 2);
        assert_eq!(folded.try_recv().expect("again").signals, [Signal::Missing]);
        cancel.cancel();
        task.await.expect("task");
    }

    #[tokio::test(start_paused = true)]
    async fn a_session_that_appears_during_the_grace_never_shows_missing() {
        let (source, calls) = late(Some(4));
        let cancel = CancellationToken::new();
        let (out, mut folded) = mpsc::channel(8);
        let task = tokio::spawn(supervise(
            source,
            SessionKey::new("m", "s"),
            cancel.clone(),
            out,
        ));
        tokio::time::sleep(Duration::from_secs(30)).await;
        let first = folded.recv().await.expect("a batch");
        assert_eq!(first.signals, [Signal::Connected], "Missing never passed");
        assert!(folded.try_recv().is_err());
        assert_eq!(ms(&calls), [0, 250, 750, 1750], "no attempt after it came");
        cancel.cancel();
        task.await.expect("task");
    }

    #[tokio::test(start_paused = true)]
    async fn mixed_missing_forms_share_grace_and_forward_the_original_reasons() {
        let mut policy = Missing::default();
        let first: Arc<str> = "first refusal (404)".into();
        let second: Arc<str> = "second refusal (404)".into();
        let mut batch = Batch::now(vec![Signal::MissingReason(Arc::clone(&first))]);
        policy.filter(&mut batch, Instant::now());
        assert_eq!(batch.signals, []);
        assert_eq!(policy.retry_delay(Instant::now()), Some(FAST));
        tokio::time::advance(Duration::from_secs(19)).await;
        let mut batch = Batch::now(vec![
            Signal::Missing,
            Signal::MissingReason(Arc::clone(&second)),
        ]);
        policy.filter(&mut batch, Instant::now());
        assert!(
            batch.signals.is_empty(),
            "both forms share the first deadline"
        );
        assert_eq!(policy.retry_delay(Instant::now()), Some(FAST * 2));
        tokio::time::advance(Duration::from_secs(1)).await;
        let mut batch = Batch::now(vec![
            Signal::MissingReason(Arc::clone(&second)),
            Signal::Missing,
        ]);
        policy.filter(&mut batch, Instant::now());
        let [Signal::MissingReason(why), Signal::Missing] = batch.signals.as_slice() else {
            panic!("admitted attempt changed: {:?}", batch.signals);
        };
        assert!(
            Arc::ptr_eq(why, &second),
            "forward the admitted reason, not the first one"
        );
        assert_eq!(policy.retry_delay(Instant::now()), Some(SLOW));
        let mut batch = Batch::now(vec![Signal::MissingReason(Arc::clone(&first))]);
        policy.filter(&mut batch, Instant::now());
        let [Signal::MissingReason(why)] = batch.signals.as_slice() else {
            panic!("reason missing");
        };
        assert!(Arc::ptr_eq(why, &first));
        let mut batch = Batch::now(vec![Signal::Connected, Signal::MissingReason(second)]);
        policy.filter(&mut batch, Instant::now());
        assert_eq!(
            batch.signals,
            [Signal::Connected],
            "Connected restarts grace"
        );
        assert_eq!(policy.retry_delay(Instant::now()), Some(FAST));
    }

    #[test]
    fn neither_missing_form_advances_or_resets_the_cursor() {
        assert_eq!(
            cursor_after(
                41,
                &[Signal::Missing, Signal::MissingReason("missing".into())]
            ),
            41
        );
        assert_eq!(
            cursor_after(
                41,
                &[Signal::Reset, Signal::MissingReason("missing".into())]
            ),
            0
        );
    }

    /// A source that plays one script of signals per start, reporting
    /// `Missing` after each but the last, and records its `after`.
    struct Script {
        afters: Arc<Mutex<Vec<u64>>>,
        plays: Mutex<std::collections::VecDeque<Vec<Signal>>>,
    }

    impl Source for Script {
        fn follow(
            &self,
            _: SessionKey,
            after: u64,
            cancel: CancellationToken,
            out: Sender<Batch>,
        ) -> BoxFuture<'static, ()> {
            self.afters.lock().push(after);
            let mut play = self.plays.lock().pop_front().unwrap_or_default();
            let last = self.plays.lock().is_empty();
            if !last {
                play.push(Signal::Missing);
            }
            Box::pin(async move {
                for signal in play {
                    let _ = out.send(Batch::now(vec![signal])).await;
                }
                if last {
                    cancel.cancelled().await;
                }
            })
        }

        fn watch(
            &self,
            _: CancellationToken,
            _: Sender<DirectoryUpdate>,
        ) -> BoxFuture<'static, ()> {
            Box::pin(async {})
        }
    }

    fn event(seq: u64) -> Signal {
        let event = serde_json::from_value(serde_json::json!({
            "seq": seq, "time": "2026-10-18T10:00:00Z",
            "type": "input", "input": {"id": "i", "text": "x", "mode": "queue"}
        }))
        .expect("event");
        Signal::Event(Box::new(event))
    }

    async fn afters_of(plays: Vec<Vec<Signal>>) -> Vec<u64> {
        let afters = Arc::new(Mutex::new(Vec::new()));
        let source = Arc::new(Script {
            afters: Arc::clone(&afters),
            plays: Mutex::new(plays.into()),
        });
        let cancel = CancellationToken::new();
        let (out, mut folded) = mpsc::channel(64);
        let task = tokio::spawn(supervise(
            source,
            SessionKey::new("m", "s"),
            cancel.clone(),
            out,
        ));
        tokio::time::sleep(Duration::from_secs(10)).await;
        while folded.try_recv().is_ok() {}
        cancel.cancel();
        task.await.expect("task");
        afters.lock().clone()
    }

    #[tokio::test(start_paused = true)]
    async fn a_start_after_missing_resumes_from_the_last_forwarded_sequence() {
        let live = vec![Signal::Connected, event(1), event(2), event(3)];
        // the second start brings more events and goes missing again.
        let more = vec![
            Signal::Connected,
            event(4),
            Signal::Unreadable(5, "bad".into()),
        ];
        let afters = afters_of(vec![live, vec![Signal::Missing], more, vec![]]).await;
        assert_eq!(
            afters,
            [0, 3, 3, 5],
            "never zero against a folder with events"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_reset_sends_the_cursor_back_to_zero() {
        let live = vec![Signal::Connected, event(1), event(2)];
        let reset = vec![Signal::Reset, Signal::Connected, event(1)];
        let afters = afters_of(vec![live, reset, vec![]]).await;
        assert_eq!(afters, [0, 2, 1]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_source_that_ends_without_missing_closes_the_channel() {
        struct Done;
        impl Source for Done {
            fn follow(
                &self,
                _: SessionKey,
                _: u64,
                _: CancellationToken,
                out: Sender<Batch>,
            ) -> BoxFuture<'static, ()> {
                Box::pin(async move {
                    let _ = out.send(Batch::now(vec![Signal::Connected])).await;
                })
            }
            fn watch(
                &self,
                _: CancellationToken,
                _: Sender<DirectoryUpdate>,
            ) -> BoxFuture<'static, ()> {
                Box::pin(async {})
            }
        }
        let (out, mut folded) = mpsc::channel(8);
        let task = tokio::spawn(supervise(
            Arc::new(Done),
            SessionKey::new("m", "s"),
            CancellationToken::new(),
            out,
        ));
        assert_eq!(
            folded.recv().await.expect("batch").signals,
            [Signal::Connected]
        );
        assert!(folded.recv().await.is_none(), "the folder sees the end");
        task.await.expect("task");
    }
}
