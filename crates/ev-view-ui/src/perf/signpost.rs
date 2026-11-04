//! `os_signpost` intervals, which Instruments shows in its Points of
//! Interest track and `log stream --signpost` prints: the frame, its
//! phases and the spans of the viewer and of ev-gui. The C API is a set
//! of macros over one function; this calls that function the way they
//! do, with names that live in the binary, as the logging system reads
//! them from there.
#![allow(unsafe_code)]

use std::ffi::{CStr, c_char, c_void};

/// The subsystem that Instruments and `log` filter on.
const SUBSYSTEM: &CStr = c"dev.ev.view";
/// The category Instruments' Points of Interest track shows.
const CATEGORY: &CStr = c"PointsOfInterest";

const INTERVAL_BEGIN: u8 = 1;
const INTERVAL_END: u8 = 2;

unsafe extern "C" {
    static __dso_handle: u8;
    fn os_log_create(subsystem: *const c_char, category: *const c_char) -> *mut c_void;
    fn _os_signpost_emit_with_name_impl(
        dso: *const c_void,
        log: *mut c_void,
        kind: u8,
        id: u64,
        name: *const c_char,
        format: *const c_char,
        buf: *mut u8,
        size: u32,
    );
}

/// A log handle to emit intervals on, from the main thread.
pub struct Signposts {
    log: *mut c_void,
    /// The id of the last interval; ids 0 and `u64::MAX` mean none.
    last: u64,
}

impl Signposts {
    pub fn new() -> Option<Self> {
        // SAFETY: both strings are NUL-terminated constants; the handle
        // lives for the process.
        let log = unsafe { os_log_create(SUBSYSTEM.as_ptr(), CATEGORY.as_ptr()) };
        (!log.is_null()).then_some(Self { log, last: 0 })
    }

    /// Begins an interval named `name`; [`Signposts::end`] it with the
    /// same name and the id this returns.
    pub fn begin(&mut self, name: &'static CStr) -> u64 {
        self.last += 1;
        self.emit(INTERVAL_BEGIN, self.last, name);
        self.last
    }

    pub fn end(&self, name: &'static CStr, id: u64) {
        self.emit(INTERVAL_END, id, name);
    }

    fn emit(&self, kind: u8, id: u64, name: &'static CStr) {
        // an empty format: no arguments, so the buffer holds only its
        // summary byte and a count of zero.
        let mut buf = [0u8; 2];
        // SAFETY: `name` and the format are constants in this binary,
        // which `__dso_handle` starts; the buffer outlives the call.
        unsafe {
            _os_signpost_emit_with_name_impl(
                (&raw const __dso_handle).cast(),
                self.log,
                kind,
                id,
                name.as_ptr(),
                c"".as_ptr(),
                buf.as_mut_ptr(),
                2,
            );
        }
    }
}
