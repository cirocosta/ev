//! The cross-thread wake. Any thread flips an atomic flag; the one that
//! finds it clear also queues a block on the main dispatch queue, which
//! `AppKit` services in every run loop mode, including menu tracking and
//! live resize. The main thread clears the flag right before it calls the
//! handler, so a wake that lands during the callback runs again.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use dispatch2::DispatchQueue;

use super::app;
use crate::Waker;

/// Builds the waker and the flag the main thread clears.
pub(super) fn waker() -> (Waker, Arc<AtomicBool>) {
    let pending = Arc::new(AtomicBool::new(false));
    let signal: Arc<dyn Fn() + Send + Sync> =
        Arc::new(|| DispatchQueue::main().exec_async(app::deliver_wake));
    (Waker::new(Arc::clone(&pending), signal), pending)
}
