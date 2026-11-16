//! One integration test binary for ev-desk: every module here is a former
//! test file. A test binary links the whole application, so one per
//! file cost gigabytes of disk and most of the link time.
//!
//! Add a test as a new module: one `mod name;` line below, in alphabetical
//! order. Run one module with `cargo test -p ev-desk --all-features --test
//! desk module::`.
//!
//! Stay apart: `desk_no_alloc.rs` and `data_frame_allocs.rs` (global
//! allocators with a process-wide allocation trap or trace) and
//! `terminal_real_server.rs` (it re-runs the test binary by test name).

// support modules
mod archive_rig;
mod common;
mod inbox_rig;
mod memory_rig;
mod terminal_support;

// tests, alphabetical
mod approval;
mod archives_checks;
mod archives_page;
mod archives_running;
mod attachments;
mod bubble_inset;
mod button_states;
mod buttons;
mod calls_panel;
mod calls_watch;
mod child_machine;
mod chrome;
mod cli;
mod commands;
mod compact;
mod composer;
mod composer_attach;
mod composer_attach_check;
mod composer_attach_restore;
mod composer_focus;
mod composer_mode_footer;
mod composer_modes;
mod composer_scale;
mod desk;
mod details;
mod draft_edit_flow;
mod draft_failure;
mod draft_open_close;
mod draft_resize;
mod draft_review;
mod feed;
mod feed_above;
mod feed_catch_up;
mod feed_follow;
mod feed_place_replay;
mod feed_scale;
mod file_close_button;
mod file_conflict_keeps;
mod file_conflict_notice;
mod file_control;
mod file_final_newline;
mod file_open_line;
mod file_owner;
mod file_races;
mod file_restore;
mod file_save;
mod file_tabs;
mod file_uncertain;
mod file_unsupported;
mod find_bar_buttons;
mod fold;
mod fold_plan_still;
mod goal_buttons;
mod golden;
mod header;
mod home_button;
mod idle_window;
mod inbox;
mod inbox_buttons;
mod inbox_escape;
mod inline;
mod links;
mod list_focus;
mod machine_page;
mod memory_panel;
mod menu_focus;
mod message_chip;
mod messages;
mod mode_separators;
mod open_lookup;
mod paint;
mod palette;
mod palette_first_row;
mod palette_marks_cut;
mod per_second;
mod placeholders;
mod plan_attempt;
mod plan_beside_draft;
mod plan_control;
mod plan_guards;
mod plan_line;
mod plan_slash;
mod popup_metrics;
mod projects;
mod prompt;
mod real_server;
mod reopen_draft;
mod reopen_draft_editor;
mod reveal;
mod row_lookup;
mod search;
mod search_paint;
mod search_place;
mod settings_buttons;
mod settings_files;
mod settings_general;
mod settings_menus;
mod settings_page;
mod settings_providers;
mod settings_providers_guard;
mod settings_providers_key;
mod settings_quit;
mod settings_recording;
mod settings_shortcuts;
mod shortcut_catalog;
mod sidebar;
mod sidebar_moved_row;
mod sidebar_scale;
mod slash;
mod slash_chips;
mod start;
mod start_mentions;
mod start_settings;
mod strip_overflow;
mod strip_resize;
mod table_cut;
mod tabs;
mod tabs_mixed;
mod terminal_cost;
mod terminal_grid;
mod terminal_queue;
mod terminal_restore;
mod terminal_rows;
mod terminal_tab;
mod trigger_rest;
mod turns;
mod uncertain_commands;
mod views_close;
mod views_conversation;
mod views_details;
mod views_files;
mod views_focus;
mod views_menu;
mod views_order;
mod views_restore;
mod views_review;
mod visuals;
mod wire;
