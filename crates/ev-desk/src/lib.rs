//! ev-desk, the desktop viewer: the window and the services under it.
//!
//! The services do not draw and do not depend on a window crate, so they
//! test on Linux: command line, paths, single instance, presentation
//! records, shortcuts, panic log, and the `sessions` and `dump` commands.
//! The window (`app`, `page`, `sidebar`, `feed`, `chrome`) is built on
//! `ev-ui` and `ev-live`; its headless tests run on the scripted host and
//! the null presenter, also on Linux. The native `window` module is
//! macOS-only; Linux has a separate preview path.
//!
//! See `docs/architecture.md` for where this crate sits.

pub mod app;
mod archives;
mod archives_ops;
mod assistant_ops;
mod attach_ops;
pub use attach_ops::Step;
#[cfg(feature = "probe")]
pub use attach_ops::checked_on;
#[cfg(target_os = "macos")]
pub mod auto;
pub mod bootstrap;
pub mod browser;
#[cfg(all(target_os = "macos", feature = "perf"))]
mod browser_run;
mod canvas;
mod canvas_ops;
pub mod chrome;
pub mod cli;
mod details_ops;
mod diagram;
pub mod dictation;
mod directory_picker;
pub mod document;
pub mod draft_doc;
pub mod draft_editor;
pub mod dump;
pub mod entry;
mod expand_ops;
pub mod feed;
mod feed_ops;
mod feed_pan_ops;
pub mod file_doc;
pub mod file_tabs;
mod files_ops;
mod fork_ops;
mod history;
mod home_ops;
pub mod home_semantics;
pub mod icons;
pub mod inbox;
pub mod instance;
mod json_preview;
pub mod keys;
mod local;
pub mod log;
mod machine_ops;
pub mod md_preview;
mod md_preview_disk;
mod md_preview_ops;
pub mod mention;
pub mod meter;
pub mod monitor;
mod named_assistants;
pub mod ops;
mod page;
pub mod pages;
pub mod palette;
mod palette_ops;
mod pane_drag;
mod pane_ops;
mod pane_record;
// only the macOS shell shows it; the rest build it to keep it checked.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod panel;
pub mod panes;
pub mod paths;
#[cfg(feature = "perf")]
pub mod perf;
pub mod persist;
pub mod pictures;
mod plan_ops;
pub mod preview;
mod question_ops;
#[cfg(target_os = "macos")]
mod shell;
#[cfg(feature = "probe")]
pub use question_ops::card_rows_visited;
pub mod record;
pub mod ref_card;
#[cfg(all(target_os = "macos", feature = "perf"))]
mod resize_run;
mod review;
mod row_ops;
#[cfg(all(target_os = "macos", feature = "perf"))]
mod scroll_run;
#[cfg(all(target_os = "macos", feature = "perf"))]
mod selection_run;
pub mod sessions;
pub mod settings;
mod settings_ops;
pub mod shortcuts;
pub mod showcase;
pub mod sidebar;
pub mod slash;
mod slash_ops;
mod start;
mod term_ops;
pub mod term_tabs;
mod view_ops;
pub mod views;
mod voice;
#[cfg(feature = "probe")]
pub use voice::{Phase as VoicePhase, State as VoiceState};
#[cfg(target_os = "macos")]
mod voice_menu;
mod voice_ops;
mod workbench;
/// The words of the pages that start a session.
pub mod start_words {
    pub use crate::start::{BAD_PATH, LOST};
}
/// The words of archiving a session.
pub mod archives_words {
    pub use crate::archives_ops::{CONTROL, QUIT_DELETING};
}
/// The Archives page's rows, for a test that measures them.
pub mod archives_rows {
    pub use crate::archives::{ArchivePrepare, ArchiveRow, CHECK};
}
#[cfg(target_os = "macos")]
mod feed_gallery;
pub mod staged;
pub mod staged_feed;
mod table_preview;
pub mod tabs;
pub mod term_lines;
pub mod text;
pub mod theme;
pub mod timeline;
mod timeline_ops;
mod transcript_ops;
#[cfg(target_os = "macos")]
pub mod window;
pub mod wiring;
pub mod zone;

#[cfg(all(target_os = "linux", feature = "linux-preview"))]
#[doc(hidden)]
pub mod linux_desk;
