//! One integration test binary for ev-desk: every module here is a former
//! test file. A test binary links the whole application, so one per
//! file cost gigabytes of disk and most of the link time.
//!
//! Add a test as a new module: one `mod name;` line below, in alphabetical
//! order. Run one module with `cargo test -p ev-desk --all-features --test
//! desk module::`.
//!
//! Stays apart: `desk_no_alloc.rs`, which installs a global allocator and
//! arms a process-wide allocation trap.

// support modules
mod common;
mod inbox_rig;
mod terminal_support;

// tests, alphabetical
mod approval;
mod attachments;
mod calls_panel;
mod calls_watch;
mod changes;
mod chrome;
mod cli;
mod commands;
mod compact;
mod composer;
mod composer_attach;
mod composer_attach_restore;
mod desk;
mod details;
mod feed;
mod feed_above;
mod file_close_button;
mod file_conflict_notice;
mod file_control;
mod file_open_line;
mod file_races;
mod file_restore;
mod file_save;
mod file_tabs;
mod file_uncertain;
mod file_unsupported;
mod fold;
mod golden;
mod header;
mod inbox;
mod inline;
mod links;
mod messages;
mod paint;
mod palette;
mod per_second;
mod projects;
mod prompt;
mod real_server;
mod reveal;
mod row_lookup;
mod search;
mod sidebar;
mod slash;
mod start;
mod tabs;
mod terminal_grid;
mod turns;
mod visuals;
mod wire;
