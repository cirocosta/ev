//! The general pasteboard's plain text.

use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
use objc2_foundation::NSString;

/// The pasteboard's string, if it holds one.
pub(super) fn text() -> Option<String> {
    let board = NSPasteboard::generalPasteboard();
    // SAFETY: reads a constant that AppKit defines and never changes.
    let kind = unsafe { NSPasteboardTypeString };
    board.stringForType(kind).map(|s| s.to_string())
}

/// Replaces the pasteboard's contents with `text`.
pub(super) fn set_text(text: &str) {
    let board = NSPasteboard::generalPasteboard();
    board.clearContents();
    let string = NSString::from_str(text);
    // SAFETY: reads a constant that AppKit defines and never changes.
    let kind = unsafe { NSPasteboardTypeString };
    board.setString_forType(&string, kind);
}
