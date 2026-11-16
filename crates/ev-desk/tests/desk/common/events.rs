//! The journal builder of the staged feeds, for window tests that need
//! rows the plain [`super::journal`] does not make.

// the targets that share this module do not all use it
#![allow(unused_imports)]

pub use ev_desk::staged_feed::Journal;
