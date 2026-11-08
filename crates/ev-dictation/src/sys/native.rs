//! The CoreGraphics, CoreFoundation and Accessibility calls dictation needs.
#![allow(dead_code, unsafe_code)]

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

/// `CLOCK_UPTIME_RAW` ticks in nanoseconds since boot, like an event timestamp.
const CLOCK_UPTIME_RAW: u32 = 8;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    pub fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events: u64,
        callback: TapCallback,
        info: *mut c_void,
    ) -> CFMachPortRef;
    pub fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
    pub fn CGEventGetFlags(event: CGEventRef) -> u64;
    pub fn CGEventGetTimestamp(event: CGEventRef) -> u64;
    pub fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
    fn CGEventSetFlags(event: CGEventRef, flags: u64);
    fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
    fn CGEventCreateKeyboardEvent(source: CGEventSourceRef, key: u16, down: bool) -> CGEventRef;
    fn CGEventKeyboardSetUnicodeString(event: CGEventRef, length: usize, text: *const u16);
    fn CGEventPostToPid(pid: i32, event: CGEventRef);
    fn CGEventSourceCreate(state: i32) -> CGEventSourceRef;

    // these return `Boolean` (unsigned char), which is not Rust's `bool`.
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: CFTypeRef) -> u8;
    fn AXUIElementCreateSystemWide() -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFTypeRef,
        value: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementGetPid(element: AXUIElementRef, pid: *mut i32) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub static kCFRunLoopCommonModes: CFTypeRef;
    pub fn CFMachPortCreateRunLoopSource(
        allocator: CFTypeRef,
        port: CFMachPortRef,
        order: isize,
    ) -> *mut c_void;
    pub fn CFMachPortInvalidate(port: CFMachPortRef);
    pub fn CFRunLoopGetCurrent() -> *mut c_void;
    pub fn CFRunLoopAddSource(run_loop: *mut c_void, source: *mut c_void, mode: CFTypeRef);
    fn CFRunLoopRun();
    pub fn CFRelease(object: CFTypeRef);
}

#[link(name = "System")]
unsafe extern "C" {
    fn clock_gettime_nsec_np(clock_id: u32) -> u64;
}

/// Runs the calling thread's run loop. The tap source lives on it, so this
/// call does not return while the process lives.
pub fn run_current_loop() {
    // SAFETY: drives the loop this thread already added its source to, and
    // returns only if something stops the loop.
    unsafe { CFRunLoopRun() };
}

/// A private event source carries no modifier state, so a held Option key
/// cannot turn typed text or backspaces into shortcuts.
pub fn private_source() -> CGEventSourceRef {
    // SAFETY: plain constructor; a null source is accepted by
    // CGEventCreateKeyboardEvent and by release_source.
    unsafe { CGEventSourceCreate(kCGEventSourceStatePrivate) }
}

pub fn release_source(source: CGEventSourceRef) {
    if !source.is_null() {
        // SAFETY: the source was created by private_source and is released once.
        unsafe { CFRelease(source.cast_const()) };
    }
}

/// Posts one keystroke carrying `text`, marked so the hotkey tap ignores it.
pub fn post_key(source: CGEventSourceRef, target_pid: i32, keycode: u16, text: &[u16], mark: i64) {
    for key_down in [true, false] {
        // SAFETY: the event is created, configured, posted and released here;
        // `text` outlives the call that copies it.
        unsafe {
            let event = CGEventCreateKeyboardEvent(source, keycode, key_down);
            if event.is_null() {
                return;
            }
            if !text.is_empty() {
                CGEventKeyboardSetUnicodeString(event, text.len(), text.as_ptr());
            }
            CGEventSetFlags(event, 0);
            CGEventSetIntegerValueField(event, kCGEventSourceUserData, mark);
            // a focus change between the guard and post must not redirect
            // this event to a different application.
            CGEventPostToPid(target_pid, event);
            CFRelease(event.cast_const());
        }
    }
}

/// Nanoseconds since boot, in the unit `CGEvent` timestamps use.
pub fn uptime_nanos() -> u64 {
    // SAFETY: a side-effect-free clock read.
    unsafe { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }
}

/// The timestamp CoreGraphics recorded when the event entered the system.
pub fn event_timestamp(event: CGEventRef) -> u64 {
    // SAFETY: the caller holds a live event from a tap callback.
    unsafe { CGEventGetTimestamp(event) }
}

/// Whether this process may tap and post keyboard events. With `prompt`,
/// macOS shows its Accessibility dialog if access is missing.
pub fn accessibility_trusted(prompt: bool) -> bool {
    use objc2_foundation::{NSDictionary, NSNumber, ns_string};
    if !prompt {
        // SAFETY: a side-effect-free query.
        return unsafe { AXIsProcessTrusted() } != 0;
    }
    let options = NSDictionary::from_slices(
        &[ns_string!("AXTrustedCheckOptionPrompt")],
        &[&*NSNumber::new_bool(true)],
    );
    // SAFETY: NSDictionary is toll-free bridged to CFDictionary, and the
    // call does not retain it past return.
    unsafe { AXIsProcessTrustedWithOptions(objc2::rc::Retained::as_ptr(&options).cast()) != 0 }
}

/// The process that owns keyboard focus, when Accessibility can tell.
pub fn focused_pid() -> Option<i32> {
    use objc2_foundation::ns_string;
    // SAFETY: Accessibility calls take and return CoreFoundation objects
    // whose ownership follows the create/copy rule, released below.
    unsafe {
        let system = AXUIElementCreateSystemWide();
        if system.is_null() {
            return None;
        }
        let mut app: CFTypeRef = std::ptr::null();
        let attribute = ns_string!("AXFocusedApplication");
        let status = AXUIElementCopyAttributeValue(
            system,
            std::ptr::from_ref(attribute).cast(),
            &raw mut app,
        );
        CFRelease(system);
        if status != 0 || app.is_null() {
            return None;
        }
        let mut pid = 0;
        let status = AXUIElementGetPid(app, &raw mut pid);
        CFRelease(app);
        (status == 0).then_some(pid)
    }
}
