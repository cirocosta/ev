//! One integration test binary for ev-live: every module here is a former
//! test file. A test binary links the data plane and the client, so one per
//! file cost disk and most of the link time.
//!
//! Add a test as a new module: one `mod name;` line below, in alphabetical
//! order. Run one module with `cargo test -p ev-live --all-features --test
//! live module::`.
//!
//! Stay apart, each with its own reason:
//! - `client.rs` and `hub.rs`: their load tests bound a lag and run alone
//!   in their process, because a lag bound means nothing while another
//!   test takes the cores.
//! - `client_scale.rs`: it counts the process's threads and descriptors.
//! - `terminal.rs`: its burst test samples snapshots while 100,000 lines
//!   stream and asserts how many lines changed between two samples, so
//!   it fails when other tests starve the sampling thread (seen: 23 lines
//!   rebuilt, 1 run in 10 on a loaded machine).
//! - `derive_allocs.rs`, `reader_no_alloc.rs`, `stream_bytes.rs`: each
//!   installs a global allocator that counts allocations.

// support modules (shared with the targets above, which include them by path)
#[path = "../support/fake_server.rs"]
mod fake_server;
#[path = "../support/fake_terminal.rs"]
mod fake_terminal;

// tests, alphabetical
mod approval_labels;
mod approval_relays;
mod archive_ops;
mod archive_peers;
mod archives;
mod archives_quiet;
mod blob;
mod calls;
mod calls_watch;
mod changes;
mod changeset;
mod create_session;
mod credential_origin;
mod derive;
mod details;
mod document_preview_regressions;
mod duplicate_text;
mod facts;
mod feed;
mod file_requests;
mod files;
mod firehose;
mod golden;
mod guarded_fixture;
mod inline;
mod inline_hub;
mod latest_user;
mod machine_refresh_route;
mod machine_watch;
mod markdown;
mod memory;
mod memory_list;
mod missing_reason;
mod notifications;
mod pending;
mod pickers;
mod planning;
mod process;
mod process_approval;
mod providers;
mod queries;
mod requests;
mod retire;
mod rows;
mod server_defaults;
mod session;
mod setup;
mod shell_preview;
mod sidebar;
mod slot_race;
mod snapshot;
mod stream_cut;
mod summary;
mod tables;
mod terminal_wire;
mod timeline;
mod uploads;
mod wait_rows;
