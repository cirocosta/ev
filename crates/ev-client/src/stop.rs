//! Ends a blocking follow from another thread at once.

use std::io;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

use crate::http::Conn;

/// Ends a [`Client::follow_until`](crate::Client::follow_until) from any
/// thread: a stop ends its connection, so that a read in progress
/// returns, and its wait to connect or to reconnect. A TCP connect in
/// progress ends first, within its 3 s timeout. Clones share one stop,
/// which stays set.
#[derive(Clone, Default)]
pub struct Stop(Arc<Shared>);

#[derive(Default)]
struct Shared {
    stopped: AtomicBool,
    /// What a stop ends of the request in use.
    held: Mutex<Option<Held>>,
    /// Wakes a wait to connect or to reconnect; it waits under `held`'s
    /// lock.
    wake: Condvar,
}

/// The connection of a request, as a stop ends it.
enum Held {
    /// A clone of a local or TCP connection, to shut down.
    Conn(Conn),
    /// The token that a remote request's waits select on.
    Remote(CancellationToken),
}

impl Held {
    fn end(self) {
        match self {
            Self::Conn(conn) => conn.shutdown(),
            Self::Remote(token) => token.cancel(),
        }
    }
}

impl Stop {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stop(&self) {
        // set before the lock is taken, so a waiter that holds it either
        // sees the flag or is woken.
        self.0.stopped.store(true, Ordering::Release);
        let held = self.lock().take();
        self.0.wake.notify_all();
        if let Some(held) = held {
            held.end();
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.0.stopped.load(Ordering::Acquire)
    }

    /// Waits `wait`, or less once stopped, and reports whether it stopped.
    pub(crate) fn sleep(&self, wait: Duration) -> bool {
        let held = self.lock();
        let _held = self
            .0
            .wake
            .wait_timeout_while(held, wait, |_| !self.is_stopped())
            .unwrap_or_else(PoisonError::into_inner);
        self.is_stopped()
    }

    /// Connects to the socket at `path` on a thread of its own, waiting
    /// at most `wait` or until the stop: a listener whose backlog is full
    /// holds a connect until it accepts, and no std call bounds that.
    pub(crate) fn connect(&self, path: &Path, wait: Duration) -> io::Result<UnixStream> {
        let (tx, rx) = mpsc::sync_channel(1);
        let (owned, stop) = (path.to_path_buf(), self.clone());
        std::thread::Builder::new()
            .name("ev-follow-connect".into())
            .spawn(move || {
                // a connection nobody waits for any more closes with the
                // channel.
                let _ = tx.send(crate::http::connect_socket(&owned));
                // under the lock, so a waiter that saw no answer is waiting.
                drop(stop.lock());
                stop.0.wake.notify_all();
            })?;
        let until = Instant::now() + wait;
        let mut held = self.lock();
        loop {
            match rx.try_recv() {
                Ok(answer) => return answer,
                Err(TryRecvError::Disconnected) => {
                    return Err(io::Error::other("the connect ended without an answer"));
                }
                Err(TryRecvError::Empty) => {}
            }
            if self.is_stopped() {
                return Err(stopped());
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("{}: the server accepts no connection", path.display()),
                ));
            }
            held = match self.0.wake.wait_timeout(held, left) {
                Ok((held, _)) => held,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
    }

    /// Lets a stop shut `conn` down, in place of the connection before;
    /// shuts it down at once if the stop came first.
    pub(crate) fn hold(&self, conn: &Conn) -> io::Result<()> {
        self.keep(Held::Conn(conn.try_clone()?))
    }

    /// The token for a remote request's waits, which a stop or the end
    /// of the follow cancels, in place of the request before.
    pub(crate) fn hold_remote(&self) -> io::Result<CancellationToken> {
        let token = CancellationToken::new();
        self.keep(Held::Remote(token.clone()))?;
        Ok(token)
    }

    fn keep(&self, held: Held) -> io::Result<()> {
        let mut kept = self.lock();
        if self.is_stopped() {
            drop(kept);
            held.end();
            return Err(stopped());
        }
        let before = kept.replace(held);
        drop(kept);
        if let Some(before) = before {
            before.end();
        }
        Ok(())
    }

    /// Ends the last connection, whose follow ended: the thread that
    /// reads it ends too, where it would wait for the server's next line.
    pub(crate) fn release(&self) {
        if let Some(held) = self.lock().take() {
            held.end();
        }
    }

    fn lock(&self) -> MutexGuard<'_, Option<Held>> {
        self.0.held.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The error of a request that a stop ended: not `Interrupted`, which
/// std's reads retry, as a read to a line's end would at once and forever.
pub(crate) fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, "the follow was stopped")
}
