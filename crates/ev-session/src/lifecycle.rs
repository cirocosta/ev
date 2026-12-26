//! Journal-driven creation, independent history branches and resource retirement.

mod archive;
mod branch_stage;
mod cascade;
mod close;
mod creation;
mod deletion;
mod fork;
mod fork_history;
mod reads;
mod workspace;

pub(crate) use reads::{retired_header_may_use, validate_history};
pub(crate) use workspace::run_project;

#[cfg(test)]
use branch_stage::{
    AFTER_BRANCH_BLOB_COPY, BEFORE_BRANCH_BLOB_COPY, BRANCH_BLOB_DIR_SYNCS,
    FAIL_BRANCH_BLOB_DIR_SYNC,
};

#[cfg(test)]
thread_local! {
    static FORK_CAPTURES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static BEFORE_FORK_STAGING: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
    pub(crate) static BEFORE_FORK_STAGING_DRAIN: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
mod tests;
