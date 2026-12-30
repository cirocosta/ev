//! Ends a blocking follow or image upload from another thread.

use std::io;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

use crate::http::Conn;

/// Ends a [`Client::follow_until`](crate::Client::follow_until) or
/// [`Client::upload_guarded_until`](crate::Client::upload_guarded_until)
/// from any thread. A stop ends the connection and any wait to connect
/// or reconnect. Use one stop per operation. A TCP connect in
/// progress ends first, within its 3 s timeout. Clones share one stop,
/// which stays set.
#[derive(Clone, Default)]
pub struct Stop(Arc<Shared>);

#[derive(Default)]
struct Shared {
    stopped: AtomicBool,
    #[cfg(all(test, target_os = "linux"))]
    waiting_on_connect: AtomicBool,
    /// Preserve the last attempt's identity after a timeout.
    #[cfg(all(test, target_os = "linux"))]
    joined_connect: Mutex<std::sync::Weak<Pending>>,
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

    /// Connects to the socket at `path`, waiting at most `wait` or until
    /// the stop. The connect runs on a thread of its own, which the
    /// attempts to the same socket share: a listener whose backlog is full
    /// holds a connect until it accepts or closes, and no std call bounds
    /// or ends that, so one such thread waits for it, not one per attempt.
    pub(crate) fn connect(&self, path: &Path, wait: Duration) -> io::Result<UnixStream> {
        let until = Instant::now() + wait;
        loop {
            let pending = Pending::join(path, self)?;
            #[cfg(all(test, target_os = "linux"))]
            {
                *self.joined_connect() = Arc::downgrade(&pending);
            }
            let answer = self.answer(&pending, until);
            pending.leave(self);
            match answer {
                Wait::Answer(answer) => return answer,
                Wait::Taken => {}
                Wait::Stopped => return Err(stopped()),
                Wait::TimedOut => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("{}: the server accepts no connection", path.display()),
                    ));
                }
            }
        }
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn is_waiting_on_connect(&self) -> bool {
        self.0.waiting_on_connect.load(Ordering::Acquire)
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn joined_same_connect_as(&self, other: &Self) -> bool {
        let pending = self.joined_connect().upgrade();
        let other = other.joined_connect().upgrade();
        let (Some(pending), Some(other)) = (pending, other) else {
            return false;
        };
        if !Arc::ptr_eq(&pending, &other) {
            return false;
        }
        let connects = CONNECTS.lock().unwrap_or_else(PoisonError::into_inner);
        let mut matching = connects.iter().filter(|p| p.path == pending.path);
        matching.next().is_some_and(|p| Arc::ptr_eq(p, &pending)) && matching.next().is_none()
    }

    #[cfg(all(test, target_os = "linux"))]
    fn joined_connect(&self) -> MutexGuard<'_, std::sync::Weak<Pending>> {
        self.0
            .joined_connect
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for `pending` to answer, until the stop or `until`.
    fn answer(&self, pending: &Pending, until: Instant) -> Wait {
        let mut held = self.lock();
        loop {
            {
                let mut state = pending.lock();
                if let Some(answer) = state.answer.take() {
                    return Wait::Answer(answer);
                }
                if state.done {
                    return Wait::Taken;
                }
            }
            if self.is_stopped() {
                return Wait::Stopped;
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Wait::TimedOut;
            }
            #[cfg(all(test, target_os = "linux"))]
            self.0.waiting_on_connect.store(true, Ordering::Release);
            held = match self.0.wake.wait_timeout(held, left) {
                Ok((held, _)) => held,
                Err(poisoned) => poisoned.into_inner().0,
            };
            #[cfg(all(test, target_os = "linux"))]
            self.0.waiting_on_connect.store(false, Ordering::Release);
        }
    }

    /// Wakes a wait of this stop to re-read what it waits for.
    fn wake(&self) {
        // under the lock, so a waiter that saw nothing is waiting.
        drop(self.lock());
        self.0.wake.notify_all();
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

/// How a wait for a shared connect ended.
enum Wait {
    Answer(io::Result<UnixStream>),
    /// Another attempt took the answer; this one starts a connect anew.
    Taken,
    Stopped,
    TimedOut,
}

/// A connect to a local socket in progress on a thread of its own, which
/// every attempt to the same socket waits for until it answers; the first
/// to see the answer takes it.
struct Pending {
    path: PathBuf,
    state: Mutex<PendingState>,
}

#[derive(Default)]
struct PendingState {
    answer: Option<io::Result<UnixStream>>,
    done: bool,
    /// The stops of the attempts that wait, which the answer wakes.
    waiters: Vec<Stop>,
}

/// The connects in progress, at most one per socket.
static CONNECTS: Mutex<Vec<Arc<Pending>>> = Mutex::new(Vec::new());

impl Pending {
    /// The connect in progress to `path`, or a new one, which `stop`
    /// waits for.
    fn join(path: &Path, stop: &Stop) -> io::Result<Arc<Self>> {
        let mut connects = CONNECTS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(pending) = connects.iter().find(|pending| pending.path == path) {
            pending.lock().waiters.push(stop.clone());
            return Ok(Arc::clone(pending));
        }
        let pending = Arc::new(Self {
            path: path.to_path_buf(),
            state: Mutex::new(PendingState {
                waiters: vec![stop.clone()],
                ..PendingState::default()
            }),
        });
        let connecting = Arc::clone(&pending);
        std::thread::Builder::new()
            .name("ev-follow-connect".into())
            .spawn(move || connecting.run())?;
        connects.push(Arc::clone(&pending));
        Ok(pending)
    }

    fn run(self: Arc<Self>) {
        let answer = crate::http::connect_socket(&self.path);
        let waiters = {
            let mut state = self.lock();
            state.answer = Some(answer);
            state.done = true;
            std::mem::take(&mut state.waiters)
        };
        CONNECTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|pending| !Arc::ptr_eq(pending, &self));
        // a connection no attempt waits for any more closes with the last
        // reference.
        for waiter in waiters {
            waiter.wake();
        }
    }

    fn leave(&self, stop: &Stop) {
        self.lock()
            .waiters
            .retain(|waiter| !Arc::ptr_eq(&waiter.0, &stop.0));
    }

    fn lock(&self) -> MutexGuard<'_, PendingState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The error of a request that a stop ended: not `Interrupted`, which
/// std's reads retry, as a read to a line's end would at once and forever.
pub(crate) fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, "the request was stopped")
}
