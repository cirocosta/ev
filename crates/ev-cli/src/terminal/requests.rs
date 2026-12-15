//! Two bounded lanes keep interruption independent of a slow ordinary request.
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc,
};

use ev_client::SessionInfo;
use ev_protocol::{Answer, Input};

use super::{Envelope, Update};
use crate::Result;

/// The original final spelling is available until a failure returns it to the composer.
pub(super) struct PendingReply {
    pub answer: Arc<Answer>,
    pub draft: Option<String>,
}
pub(super) enum Failure {
    Report,
    Shell(std::sync::Weak<()>),
    QueueEdit(std::sync::Weak<str>),
    Implementation,
    Planning,
    Transition,
    Goal(super::history::Entry),
    Decision(ev_protocol::Decision),
    Input(Box<Input>),
    PlanInput(Box<Input>, String, bool),
    Reply(Arc<Answer>),
    /// A fork attempt; set when the server refused the fork itself, so
    /// no fork has the attempt's identity.
    Fork(Arc<AtomicBool>),
}
/// The end of a request that switches to no session.
pub(super) fn no_session<T>(
    result: std::result::Result<T, ev_client::Error>,
) -> Result<Option<SessionInfo>> {
    result?;
    Ok(None)
}
pub(super) struct Completion {
    pub result: Result<Option<Box<SessionInfo>>>,
    pub failure: Failure,
}
/// Which queue a request waits in.
#[derive(Clone, Copy)]
pub(super) enum Lane {
    Normal,
    /// Interruptions and answers, which a slow ordinary request must not hold up.
    Urgent,
}
struct Job {
    generation: u64,
    action: Box<dyn FnOnce() -> Result<Option<SessionInfo>> + Send>,
    failure: Failure,
}
pub(super) struct Requests {
    normal: mpsc::SyncSender<Job>,
    urgent: mpsc::SyncSender<Job>,
    stopped: Arc<AtomicBool>,
}
impl Requests {
    pub fn new(updates: mpsc::SyncSender<Envelope>, generation: Arc<AtomicU64>) -> Self {
        let stopped = Arc::new(AtomicBool::new(false));
        let normal = lane(32, updates.clone(), generation.clone(), stopped.clone());
        let urgent = lane(8, updates, generation, stopped.clone());
        Self {
            normal,
            urgent,
            stopped,
        }
    }
    pub fn enqueue(
        &self,
        generation: u64,
        lane: Lane,
        failure: Failure,
        action: impl FnOnce() -> Result<Option<SessionInfo>> + Send + 'static,
    ) -> std::result::Result<(), Failure> {
        let job = Job {
            generation,
            action: Box::new(action),
            failure,
        };
        match lane {
            Lane::Normal => &self.normal,
            Lane::Urgent => &self.urgent,
        }
        .try_send(job)
        .map_err(|error| match error {
            mpsc::TrySendError::Full(job) | mpsc::TrySendError::Disconnected(job) => job.failure,
        })
    }
}
impl Drop for Requests {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
    }
}
fn lane(
    capacity: usize,
    updates: mpsc::SyncSender<Envelope>,
    generation: Arc<AtomicU64>,
    stopped: Arc<AtomicBool>,
) -> mpsc::SyncSender<Job> {
    let (sender, receiver) = mpsc::sync_channel::<Job>(capacity);
    std::thread::spawn(move || {
        while let Ok(job) = receiver.recv() {
            if stopped.load(Ordering::Acquire) {
                break;
            }
            if job.generation != generation.load(Ordering::Acquire) {
                continue;
            }
            let result = (job.action)().map(|session| session.map(Box::new));
            if updates
                .send(Envelope {
                    generation: job.generation,
                    update: Update::Finished(Completion {
                        result,
                        failure: job.failure,
                    }),
                })
                .is_err()
            {
                break;
            }
        }
    });
    sender
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn urgent_actions_bypass_blocked_normal_lane_and_stale_actions_never_run() {
        let (updates, receive) = mpsc::sync_channel(8);
        let generation = Arc::new(AtomicU64::new(0));
        let requests = Requests::new(updates, generation.clone());
        let (started, wait_started) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        assert!(
            requests
                .enqueue(0, Lane::Normal, Failure::Report, move || {
                    started.send(()).unwrap();
                    blocked.recv().unwrap();
                    Ok(None)
                })
                .is_ok()
        );
        wait_started.recv_timeout(Duration::from_secs(2)).unwrap();
        let executed = Arc::new(AtomicBool::new(false));
        let queued = executed.clone();
        assert!(
            requests
                .enqueue(0, Lane::Normal, Failure::Report, move || {
                    queued.store(true, Ordering::Release);
                    Ok(None)
                })
                .is_ok()
        );
        generation.store(1, Ordering::Release);
        assert!(
            requests
                .enqueue(1, Lane::Urgent, Failure::Report, || Ok(None))
                .is_ok()
        );
        let urgent = receive.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(urgent.generation, 1);
        release.send(()).unwrap();
        assert_eq!(
            receive
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .generation,
            0
        );
        let (barrier, barrier_wait) = mpsc::channel();
        assert!(
            requests
                .enqueue(1, Lane::Normal, Failure::Report, move || {
                    barrier.send(()).unwrap();
                    Ok(None)
                })
                .is_ok()
        );
        barrier_wait.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(!executed.load(Ordering::Acquire));
    }

    #[test]
    fn saturated_queue_returns_the_original_failed_input() {
        let (updates, _receive) = mpsc::sync_channel(64);
        let requests = Requests::new(updates, Arc::new(AtomicU64::new(0)));
        let (started, wait_started) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        assert!(
            requests
                .enqueue(0, Lane::Normal, Failure::Report, move || {
                    started.send(()).unwrap();
                    blocked.recv().unwrap();
                    Ok(None)
                })
                .is_ok()
        );
        wait_started.recv_timeout(Duration::from_secs(2)).unwrap();
        for _ in 0..32 {
            assert!(
                requests
                    .enqueue(0, Lane::Normal, Failure::Report, || Ok(None))
                    .is_ok()
            );
        }
        let input = Input {
            id: "stable".into(),
            text: "draft".into(),
            ..Input::default()
        };
        let failure = requests.enqueue(0, Lane::Normal, Failure::Input(Box::new(input)), || {
            Ok(None)
        });
        assert!(
            matches!(failure, Err(Failure::Input(input)) if input.id == "stable" && input.text == "draft")
        );
        drop(requests);
        release.send(()).unwrap();
    }
}
