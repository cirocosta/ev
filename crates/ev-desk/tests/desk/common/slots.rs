//! Waits on what the data plane publishes, off the UI thread.

use std::sync::Arc;
use std::time::Duration;

/// Waits until `slot` holds a value that is `ready`, without a frame.
pub fn wait<T>(slot: &ev_live::Slot<T>, ready: impl Fn(&T) -> bool) -> (Arc<T>, u64) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("test runtime");
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let (snap, generation) = slot.load_with_generation();
                if ready(&snap) {
                    return (snap, generation);
                }
                slot.changed(generation).await;
            }
        })
        .await
        .expect("the snapshot was published")
    })
}
