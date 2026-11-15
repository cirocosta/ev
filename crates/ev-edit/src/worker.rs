//! A worker thread with a one-slot inbox: the newest request replaces one
//! that has not started, and the newest answer replaces one that was not
//! taken. For work whose old results are worthless once a newer request
//! exists (a diff against `HEAD`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use ev_host::Waker;

struct Shared<Req, Res> {
    request: Mutex<Option<Req>>,
    wake: Condvar,
    out: Mutex<Option<Res>>,
    stop: AtomicBool,
}

/// The handle of a worker thread; dropping it stops the thread.
pub(crate) struct Worker<Req, Res> {
    shared: Arc<Shared<Req, Res>>,
}

impl<Req: Send + 'static, Res: Send + 'static> Worker<Req, Res> {
    /// Starts a thread that runs `work` on each request and calls `waker`
    /// after each answer.
    pub fn start(
        name: &str,
        waker: Option<Waker>,
        work: impl Fn(Req) -> Res + Send + 'static,
    ) -> Option<Self> {
        let shared = Arc::new(Shared {
            request: Mutex::new(None),
            wake: Condvar::new(),
            out: Mutex::new(None),
            stop: AtomicBool::new(false),
        });
        let me = Arc::clone(&shared);
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                loop {
                    let request = {
                        let mut slot = me.request.lock().unwrap_or_else(PoisonError::into_inner);
                        loop {
                            if me.stop.load(Ordering::Relaxed) {
                                return;
                            }
                            if let Some(r) = slot.take() {
                                break r;
                            }
                            slot = me.wake.wait(slot).unwrap_or_else(PoisonError::into_inner);
                        }
                    };
                    let answer = work(request);
                    *me.out.lock().unwrap_or_else(PoisonError::into_inner) = Some(answer);
                    if let Some(w) = &waker {
                        w.wake();
                    }
                }
            })
            .ok()?;
        Some(Self { shared })
    }

    /// Asks for `request`, replacing one that has not started.
    pub fn ask(&self, request: Req) {
        *self
            .shared
            .request
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(request);
        self.shared.wake.notify_one();
    }

    /// Whether an answer waits to be taken.
    pub fn has_answer(&self) -> bool {
        self.shared
            .out
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    /// The newest answer, once.
    pub fn take(&self) -> Option<Res> {
        self.shared
            .out
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

impl<Req, Res> Drop for Worker<Req, Res> {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.wake.notify_all();
    }
}
