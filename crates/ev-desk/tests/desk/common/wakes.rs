//! waits for named window state through its real cross-thread wakes.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use ev_host::Waker;

use super::Rig;

pub struct Notifications {
    sent: Sender<()>,
    received: Receiver<()>,
}

impl Notifications {
    pub fn new() -> Self {
        let (sent, received) = channel();
        Self { sent, received }
    }

    pub fn observe(&self, forward: Waker) -> Waker {
        let sent = self.sent.clone();
        let pending = Arc::new(AtomicBool::new(false));
        let rearm = Arc::clone(&pending);
        Waker::new(
            pending,
            Arc::new(move || {
                // the original waker owns coalescing. rearm the observer
                // even when a different rig helper pumps the window
                rearm.store(false, Ordering::Release);
                forward.wake();
                let _ = sent.send(());
            }),
        )
    }

    pub fn until(
        &self,
        rig: &mut Rig,
        what: &str,
        mut done: impl FnMut(&mut ev_desk::app::Desk) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let drawn = rig.pump();
            if done(rig.desk()) {
                return;
            }
            if let Err(error) = self
                .received
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                super::wait_failure::report(rig, drawn);
                panic!("waiting for {what}: {error}");
            }
        }
    }
}
