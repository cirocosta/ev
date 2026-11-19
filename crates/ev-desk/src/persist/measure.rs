//! Completed workbench writer passes from the native measurement fixture.

use std::sync::Mutex;

use ev_host::Time;

use super::lock;

const LIMIT: usize = 64;

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct WritePass {
    pub requested: Time,
    pub locked: Time,
    pub before_unlock: Time,
    pub enqueued: Time,
    pub bytes: usize,
}

pub(crate) struct Trace {
    passes: Mutex<(Vec<WritePass>, bool)>,
}

impl Trace {
    pub(crate) fn new() -> Self {
        Self {
            passes: Mutex::new((Vec::with_capacity(LIMIT), false)),
        }
    }

    pub(super) fn record(&self, pass: WritePass) {
        let mut trace = lock(&self.passes);
        if trace.0.len() == LIMIT {
            trace.1 = true;
        } else {
            trace.0.push(pass);
        }
    }

    pub(crate) fn snapshot(&self) -> (Vec<WritePass>, bool) {
        lock(&self.passes).clone()
    }
}
