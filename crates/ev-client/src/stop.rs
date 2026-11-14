//! Ends a blocking follow from another thread at once.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::http::Conn;

/// Ends a [`Client::follow_until`](crate::Client::follow_until) from any
/// thread: a stop shuts its connection down, so that a read in progress
/// returns, and ends its wait to reconnect. A TCP connect in progress
/// ends first, within its 3 s timeout. Clones share one stop, which stays
/// set.
#[derive(Clone, Default)]
pub struct Stop(Arc<Shared>);

#[derive(Default)]
struct Shared {
    stopped: AtomicBool,
    /// A clone of the connection in use, which a stop shuts down.
    conn: Mutex<Option<Conn>>,
    /// Wakes a wait to reconnect; it waits under `conn`'s lock.
    wake: Condvar,
    /// Ends the waits of a remote request, which run on a runtime.
    remote: CancellationToken,
}

impl Stop {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stop(&self) {
        // set before the lock is taken, so a waiter that holds it either
        // sees the flag or is woken.
        self.0.stopped.store(true, Ordering::Release);
        self.0.remote.cancel();
        let conn = self.lock().take();
        self.0.wake.notify_all();
        if let Some(conn) = conn {
            conn.shutdown();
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

    /// Lets a stop shut `conn` down, in place of the connection before;
    /// shuts it down at once if the stop came first.
    pub(crate) fn hold(&self, conn: &Conn) -> io::Result<()> {
        let clone = conn.try_clone()?;
        let mut held = self.lock();
        if self.is_stopped() {
            drop(held);
            clone.shutdown();
            return Err(stopped());
        }
        let before = held.replace(clone);
        drop(held);
        drop(before);
        Ok(())
    }

    /// Ends the last connection, whose follow ended: the thread that
    /// reads it ends too, where it would wait for the server's next line.
    pub(crate) fn release(&self) {
        if let Some(conn) = self.lock().take() {
            conn.shutdown();
        }
    }

    pub(crate) fn remote(&self) -> &CancellationToken {
        &self.0.remote
    }

    fn lock(&self) -> MutexGuard<'_, Option<Conn>> {
        self.0.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The error of a request that a stop ended: not `Interrupted`, which
/// std's reads retry, as a read to a line's end would at once and forever.
pub(crate) fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, "the follow was stopped")
}
