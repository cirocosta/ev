//! Test-only backend injection for tool-level tests. Compiled only with
//! `test-support` (or in this crate's own tests), so production paths
//! cannot reach the constructor: no caller exists outside test builds.
use super::{Backend, Computer, Context, Failure, Node, Request, Result};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Shared knobs and counters a downstream test observes while the fake
/// backend runs.
#[derive(Default)]
pub struct World {
    /// when set, a press runs the real ledger and parks on its second
    /// post until the outer context is cancelled: an in-flight execute
    /// that `close()` must wait for.
    pub chord_block: bool,
    /// posts attempted: the first lands, the second parks.
    pub posts: usize,
    /// set once the second post parks.
    pub blocked: bool,
    /// keys the cleanup released, in order.
    pub released: Vec<u16>,
    /// backend drops observed.
    pub dropped: usize,
}
struct Fake(Arc<Mutex<World>>);
impl Drop for Fake {
    fn drop(&mut self) {
        self.0.lock().unwrap().dropped += 1;
    }
}
impl Backend for Fake {
    fn diagnostics(&mut self, _: &Context<'_>) -> Result<Value> {
        Ok(json!({"fake":true}))
    }
    fn windows(&mut self, _: &Context<'_>) -> Result<Vec<Node>> {
        Ok(Vec::new())
    }
    fn read(&mut self, _: &Node, _: &Node, _: &Context<'_>) -> Result<Node> {
        Err(Failure::new("STALE_REF", "the fake exposes no nodes"))
    }
    fn child(&mut self, _: &Node, _: usize, _: &Context<'_>) -> Result<Node> {
        Err(Failure::new("STALE_REF", "the fake exposes no nodes"))
    }
    fn act(&mut self, request: &Request, _: Option<&Node>, cx: &Context<'_>) -> Result<Value> {
        if request.action() == "press" {
            // like the crate's own fixture: the second chord post parks
            // until the outer turn is cancelled, so an in-flight execute
            // is observable while another thread calls close().
            let world = Arc::clone(&self.0);
            let events = crate::input::key_inputs(&request.chord()).unwrap();
            return super::sequence::deliver(events, cx, move |input, cleanup, post_cx| {
                let mut world = world.lock().unwrap();
                if cleanup {
                    world.released.push(input.key);
                    return Ok(());
                }
                world.posts += 1;
                let parked = world.posts > 1;
                world.blocked |= parked;
                drop(world);
                if !parked {
                    return Ok(());
                }
                while !post_cx.cancelled.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(Failure::new("CANCELLED", "interrupted mid-chord"))
            });
        }
        Ok(json!({"delivery":"delivered_unverified","retry_safe":false}))
    }
    fn screenshot(&mut self, _: Option<&Node>, _: &Context<'_>) -> Result<(Value, Vec<u8>)> {
        Err(Failure::new("UNSUPPORTED", "the fake captures nothing"))
    }
}

/// A computer whose backend is the fake, for tests that must observe the
/// real ledger and backend lifetime without a native desktop.
pub fn computer(world: Arc<Mutex<World>>) -> Computer {
    Computer {
        backend: Some(Box::new(Fake(world))),
        ..Default::default()
    }
}
