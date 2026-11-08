//! The raw FFI. Off macOS the same names exist as inert stubs, so the
//! coordinator, the typist and their tests compile without `AppKit`.
#![allow(dead_code)]

use std::ffi::c_void;

pub type CFTypeRef = *const c_void;
pub type CGEventRef = *mut c_void;
pub type CGEventSourceRef = *mut c_void;
pub type CFMachPortRef = *mut c_void;
pub type AXUIElementRef = *const c_void;
pub type TapCallback = extern "C" fn(
    proxy: *mut c_void,
    kind: u32,
    event: CGEventRef,
    info: *mut c_void,
) -> CGEventRef;

pub const kCGHIDEventTap: u32 = 0;
pub const kCGSessionEventTap: u32 = 1;
pub const kCGHeadInsertEventTap: u32 = 0;
pub const kCGEventTapOptionDefault: u32 = 0;
pub const kCGEventSourceStatePrivate: i32 = -1;

pub const kCGEventKeyDown: u32 = 10;
pub const kCGEventKeyUp: u32 = 11;
pub const kCGEventFlagsChanged: u32 = 12;
pub const kCGEventTapDisabledByTimeout: u32 = 0xFFFF_FFFE;
pub const kCGEventTapDisabledByUserInput: u32 = 0xFFFF_FFFF;

pub const kCGKeyboardEventAutorepeat: u32 = 8;
pub const kCGKeyboardEventKeycode: u32 = 9;
pub const kCGEventSourceUserData: u32 = 42;

pub const kCGEventFlagMaskShift: u64 = 0x0002_0000;
pub const kCGEventFlagMaskControl: u64 = 0x0004_0000;
pub const kCGEventFlagMaskAlternate: u64 = 0x0008_0000;
pub const kCGEventFlagMaskCommand: u64 = 0x0010_0000;
pub const kCGEventFlagMaskSecondaryFn: u64 = 0x0080_0000;
/// Device-dependent bits: only events tell left Option from right.
pub const NX_DEVICELALTKEYMASK: u64 = 0x20;
pub const NX_DEVICERALTKEYMASK: u64 = 0x40;

// virtual keycodes (CGKeyCode) from HIToolbox's Events.h.
pub const KEY_SPACE: u16 = 49;
pub const KEY_ESCAPE: u16 = 53;
pub const KEY_DELETE: u16 = 51;

/// A private event source carries no modifier state, so a held Option key
/// cannot turn typed text or backspaces into shortcuts.
pub fn private_source() -> CGEventSourceRef {
    std::ptr::null_mut()
}

pub fn release_source(_source: CGEventSourceRef) {}

pub fn post_key(
    _source: CGEventSourceRef,
    _target_pid: i32,
    _keycode: u16,
    _text: &[u16],
    _mark: i64,
) {
}

/// Whether keyboard events may be tapped and posted. Always false here.
pub fn accessibility_trusted(_prompt: bool) -> bool {
    false
}

/// The process that owns keyboard focus, when the platform can tell.
pub fn focused_pid() -> Option<i32> {
    None
}

/// Nothing to drive: no tap was installed.
pub fn run_current_loop() {}

/// Nanoseconds since boot, in the unit `CGEvent` timestamps use.
pub fn uptime_nanos() -> u64 {
    0
}

/// The timestamp CoreGraphics recorded when the event entered the system.
pub fn event_timestamp(_event: CGEventRef) -> u64 {
    0
}
