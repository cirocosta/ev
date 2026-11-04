//! Test support for ev-gui.
//!
//! ev-gui provides first-class support for testing, which includes a macro to run test that rely on having a context,
//! and a test implementation of the `ForegroundExecutor` and `BackgroundExecutor` which ensure that your tests run
//! deterministically even in the face of arbitrary parallelism.
//!
//! The output of the `ev_gui::test` macro is understood by other rust test runners, so you can use it with `cargo test`
//! or `cargo-nextest`, or another runner of your choice.
//!
//! To make it possible to test collaborative user interfaces you can ask for as many different contexts
//! as you need.
use crate::{Entity, Subscription, TestAppContext, TestDispatcher};
use futures::StreamExt as _;
use rand::prelude::*;
use smol::channel;
use std::{
    env,
    panic::{self, RefUnwindSafe},
    pin::Pin,
};

/// Run the given test function once per seed: `ITERATIONS` of them, from `SEED`.
/// This is intended for use with the `ev_gui::test` macro
/// and generally should not be used directly.
pub fn run_test(test_fn: &mut (dyn RefUnwindSafe + Fn(TestDispatcher))) {
    let iterations: u64 = env::var("ITERATIONS")
        .map(|var| var.parse().expect("invalid ITERATIONS variable"))
        .unwrap_or(1);
    let first: u64 = env::var("SEED")
        .map(|seed| seed.parse().expect("invalid SEED variable as integer"))
        .unwrap_or(0);

    for seed in first..first + iterations {
        if iterations > 1 {
            eprintln!("seed = {seed}");
        }
        let result = panic::catch_unwind(|| {
            test_fn(TestDispatcher::new(StdRng::seed_from_u64(seed)));
        });
        if let Err(error) = result {
            if iterations > 1 {
                eprintln!("failing seed: {seed}");
            }
            panic::resume_unwind(error);
        }
    }
}

/// A test struct for converting an observation callback into a stream.
pub struct Observation<T> {
    rx: Pin<Box<channel::Receiver<T>>>,
    _subscription: Subscription,
}

impl<T: 'static> futures::Stream for Observation<T> {
    type Item = T;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.rx.poll_next_unpin(cx)
    }
}

/// observe returns a stream of the change events from the given `Entity`
pub fn observe<T: 'static>(entity: &Entity<T>, cx: &mut TestAppContext) -> Observation<()> {
    let (tx, rx) = smol::channel::unbounded();
    let _subscription = cx.update(|cx| {
        cx.observe(entity, move |_, _| {
            let _ = smol::block_on(tx.send(()));
        })
    });
    let rx = Box::pin(rx);

    Observation { rx, _subscription }
}
