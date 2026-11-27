//! Exclusive microphone ownership within the viewer process.

use crate::Error;
use std::sync::atomic::{AtomicU8, Ordering};

const FREE: u8 = 0;
const DICTATION: u8 = 1;
const ROOM: u8 = 2;
static OWNER: AtomicU8 = AtomicU8::new(FREE);

/// Keep the lease until the audio worker has released its devices.
#[must_use]
pub struct MicrophoneLease(());

impl MicrophoneLease {
    pub fn for_room() -> Result<Self, Error> {
        Self::acquire(ROOM)
    }

    pub(crate) fn for_dictation() -> Result<Self, Error> {
        Self::acquire(DICTATION)
    }

    fn acquire(owner: u8) -> Result<Self, Error> {
        match OWNER.compare_exchange(FREE, owner, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => Ok(Self(())),
            Err(ROOM) => Err("Live Voice is using the microphone".into()),
            Err(_) => Err("dictation is already active; finish it and try again".into()),
        }
    }
}

impl Drop for MicrophoneLease {
    fn drop(&mut self) {
        OWNER.store(FREE, Ordering::Release);
    }
}

/// Whether the dictation hotkey should pass straight through.
pub fn room_owns_microphone() -> bool {
    OWNER.load(Ordering::Acquire) == ROOM
}
