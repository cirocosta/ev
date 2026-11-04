//! The GPU time the process used, as Activity Monitor shows it: the
//! GPU driver keeps `accumulatedGPUTime` (ns) in the `AppUsage` of each
//! `AGXDeviceUserClient` under the accelerator in the I/O Registry, one
//! per Metal client that the process opened. They are not registered
//! services, so matching does not find them: this walks the
//! accelerator's children. ev-gui encodes its command buffers out of reach,
//! so this is the GPU's cost of drawing that a trace can read.
#![allow(unsafe_code)]

use std::ffi::{CStr, c_char, c_void};
use std::time::{Duration, Instant};

type CFTypeRef = *const c_void;
type IoObject = u32;

const UTF8: u32 = 0x0800_0100;
const SINT64: isize = 4;
/// `kIORegistryIterateRecursively`.
const RECURSIVELY: u32 = 1;
/// How often to look for clients the process opened since.
const RESCAN: Duration = Duration::from_secs(10);

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingServices(port: u32, matching: *mut c_void, it: *mut IoObject) -> i32;
    fn IOIteratorNext(it: IoObject) -> IoObject;
    fn IORegistryEntryCreateIterator(
        entry: IoObject,
        plane: *const c_char,
        options: u32,
        it: *mut IoObject,
    ) -> i32;
    fn IOObjectConformsTo(object: IoObject, class: *const c_char) -> bool;
    fn IOObjectRelease(object: IoObject) -> i32;
    fn IORegistryEntryCreateCFProperty(
        entry: IoObject,
        key: CFTypeRef,
        allocator: CFTypeRef,
        options: u32,
    ) -> CFTypeRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(alloc: CFTypeRef, s: *const c_char, encoding: u32) -> CFTypeRef;
    fn CFStringGetCString(s: CFTypeRef, buf: *mut c_char, len: isize, encoding: u32) -> bool;
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFArrayGetCount(array: CFTypeRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CFTypeRef, i: isize) -> CFTypeRef;
    fn CFDictionaryGetValue(dict: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    fn CFNumberGetValue(number: CFTypeRef, kind: isize, value: *mut c_void) -> bool;
    fn CFRelease(cf: CFTypeRef);
}

/// A CoreFoundation object this code owns.
struct Owned(CFTypeRef);

impl Owned {
    fn new(cf: CFTypeRef) -> Option<Self> {
        (!cf.is_null()).then_some(Self(cf))
    }

    fn string(s: &CStr) -> Option<Self> {
        // SAFETY: `s` is NUL-terminated; a null result is checked.
        Self::new(unsafe { CFStringCreateWithCString(std::ptr::null(), s.as_ptr(), UTF8) })
    }

    fn is(&self, type_id: usize) -> bool {
        // SAFETY: the object is live and non-null.
        unsafe { CFGetTypeID(self.0) == type_id }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: this holds the one reference it releases.
        unsafe { CFRelease(self.0) }
    }
}

/// The process's Metal clients, looked for until found and again every
/// [`RESCAN`].
pub struct Gpu {
    clients: Vec<IoObject>,
    scanned: Option<Instant>,
    creator: Option<Owned>,
    usage: Option<Owned>,
    time: Option<Owned>,
}

impl Gpu {
    pub fn new() -> Self {
        Self {
            clients: Vec::new(),
            scanned: None,
            creator: Owned::string(c"IOUserClientCreator"),
            usage: Owned::string(c"AppUsage"),
            time: Owned::string(c"accumulatedGPUTime"),
        }
    }

    /// Nanoseconds of GPU time the process used so far, if the driver
    /// says.
    pub fn busy_ns(&mut self) -> Option<u64> {
        if self.clients.is_empty() || self.scanned.is_none_or(|at| at.elapsed() > RESCAN) {
            self.scan();
        }
        let (usage, time) = (self.usage.as_ref()?, self.time.as_ref()?);
        let mut total = None;
        for &client in &self.clients {
            if let Some(ns) = accumulated(client, usage, time) {
                total = Some(total.unwrap_or(0) + ns);
            }
        }
        total
    }

    /// Finds the clients whose creator is this process.
    fn scan(&mut self) {
        self.scanned = Some(Instant::now());
        for client in self.clients.drain(..) {
            // SAFETY: each was retained by the iterator that found it.
            unsafe { IOObjectRelease(client) };
        }
        let Some(creator) = &self.creator else { return };
        let ours = format!("pid {},", std::process::id());
        let (mut accelerators, mut it): (IoObject, IoObject) = (0, 0);
        // SAFETY: the matching dictionary is consumed by the call; the
        // iterators and each entry they yield are released below or kept.
        unsafe {
            let matching = IOServiceMatching(c"IOAccelerator".as_ptr());
            if matching.is_null()
                || IOServiceGetMatchingServices(0, matching, &raw mut accelerators) != 0
            {
                return;
            }
            let accelerator = IOIteratorNext(accelerators);
            IOObjectRelease(accelerators);
            if accelerator == 0 {
                return;
            }
            let walked = IORegistryEntryCreateIterator(
                accelerator,
                c"IOService".as_ptr(),
                RECURSIVELY,
                &raw mut it,
            );
            IOObjectRelease(accelerator);
            if walked != 0 {
                return;
            }
            loop {
                let entry = IOIteratorNext(it);
                if entry == 0 {
                    break;
                }
                if !IOObjectConformsTo(entry, c"AGXDeviceUserClient".as_ptr()) {
                    IOObjectRelease(entry);
                    continue;
                }
                let name = Owned::new(IORegistryEntryCreateCFProperty(
                    entry,
                    creator.0,
                    std::ptr::null(),
                    0,
                ));
                let mine = name.is_some_and(|name| {
                    let mut buf = [0 as c_char; 128];
                    name.is(CFStringGetTypeID())
                        && CFStringGetCString(name.0, buf.as_mut_ptr(), 128, UTF8)
                        && CStr::from_ptr(buf.as_ptr())
                            .to_str()
                            .is_ok_and(|s| s.starts_with(&ours))
                });
                if mine {
                    self.clients.push(entry);
                } else {
                    IOObjectRelease(entry);
                }
            }
            IOObjectRelease(it);
        }
    }
}

/// The GPU time in a client's `AppUsage`, summed over its entries.
fn accumulated(client: IoObject, usage: &Owned, time: &Owned) -> Option<u64> {
    // SAFETY: every object is checked for null and for its type before
    // use; values got from the array and dictionaries are borrowed from
    // `array`, which lives until the end.
    unsafe {
        let array = Owned::new(IORegistryEntryCreateCFProperty(
            client,
            usage.0,
            std::ptr::null(),
            0,
        ))?;
        if !array.is(CFArrayGetTypeID()) {
            return None;
        }
        let mut total = 0u64;
        for i in 0..CFArrayGetCount(array.0) {
            let dict = CFArrayGetValueAtIndex(array.0, i);
            if dict.is_null() || CFGetTypeID(dict) != CFDictionaryGetTypeID() {
                continue;
            }
            let number = CFDictionaryGetValue(dict, time.0);
            if number.is_null() || CFGetTypeID(number) != CFNumberGetTypeID() {
                continue;
            }
            let mut ns = 0i64;
            if CFNumberGetValue(number, SINT64, (&raw mut ns).cast()) {
                total += u64::try_from(ns).unwrap_or(0);
            }
        }
        Some(total)
    }
}
