//! The general pasteboard's plain text.

use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
use objc2_foundation::NSString;

use super::guard::try_appkit;

/// The pasteboard's string, if it holds one.
pub(super) fn text() -> Option<String> {
    let board = NSPasteboard::generalPasteboard();
    // SAFETY: reads a constant that AppKit defines and never changes.
    let kind = unsafe { NSPasteboardTypeString };
    try_appkit("pasteboard read", || {
        board.stringForType(kind).map(|s| s.to_string())
    })
    .flatten()
}

/// Replaces the pasteboard's contents with `text`.
pub(super) fn set_text(text: &str) {
    let board = NSPasteboard::generalPasteboard();
    let string = NSString::from_str(text);
    // SAFETY: reads a constant that AppKit defines and never changes.
    let kind = unsafe { NSPasteboardTypeString };
    try_appkit("pasteboard write", || {
        board.clearContents();
        board.setString_forType(&string, kind);
    });
}
