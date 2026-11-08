//! Append-only state log at `~/Library/Logs/ev-dictation.log`; never transcripts.
use std::{io::Write, sync::OnceLock};

pub fn write(message: &str) {
    let Some(path) = path() else {
        return;
    };
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    else {
        return;
    };
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let _ = writeln!(file, "{seconds} {message}");
}

fn path() -> Option<std::path::PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(std::path::Path::new(&home).join("Library/Logs/ev-dictation.log"))
}

/// `EV_DICTATION_DEBUG` adds gestures, update kinds and delivery delays.
pub fn debug_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("EV_DICTATION_DEBUG").is_some())
}
