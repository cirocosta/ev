//! Optional diagnostic drawable. SDL owns the window and GL context;
//! the exact same retained renderer owns resources created inside it.
//! ABI definitions are from SDL2's SDL_video.h and SDL_error.h.

use core::ffi::{c_char, c_void};
use std::ffi::{CStr, CString};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};

type Handle = *mut c_void;

// One owner at a time: SDL's video subsystem is process-global. The raw
// pointers make the owner !Send and !Sync (all video calls stay on one
// thread). External SDL users must not coexist with this diagnostic.
static VIDEO: AtomicBool = AtomicBool::new(false);
const INIT_VIDEO: u32 = 0x20;
const WINDOW_OPENGL: u32 = 0x2;
const WINDOW_SHOWN: u32 = 0x4;
const WINDOW_RESIZABLE: u32 = 0x20;
const WINDOWPOS_CENTERED: i32 = 0x2fff_0000;
const GL_DOUBLEBUFFER: i32 = 5;
const GL_CONTEXT_MAJOR_VERSION: i32 = 17;
const GL_CONTEXT_MINOR_VERSION: i32 = 18;
const GL_CONTEXT_PROFILE_MASK: i32 = 21;
const GL_CONTEXT_PROFILE_CORE: i32 = 1;

#[link(name = "libSDL2-2.0.so.0", kind = "dylib", modifiers = "+verbatim")]
unsafe extern "C" {
    fn SDL_InitSubSystem(flags: u32) -> i32;
    fn SDL_QuitSubSystem(flags: u32);
    fn SDL_GetError() -> *const c_char;
    fn SDL_ClearError();
    fn SDL_GetCurrentVideoDriver() -> *const c_char;
    fn SDL_GL_SetAttribute(attr: i32, value: i32) -> i32;
    fn SDL_CreateWindow(title: *const c_char, x: i32, y: i32, w: i32, h: i32, flags: u32)
    -> Handle;
    fn SDL_DestroyWindow(window: Handle);
    fn SDL_GL_CreateContext(window: Handle) -> Handle;
    fn SDL_GL_DeleteContext(ctx: Handle);
    fn SDL_GL_MakeCurrent(window: Handle, ctx: Handle) -> i32;
    fn SDL_GL_GetDrawableSize(window: Handle, w: *mut i32, h: *mut i32);
    fn SDL_GL_GetProcAddress(procname: *const c_char) -> *const c_void;
    fn SDL_GL_SwapWindow(window: Handle);
    fn SDL_GetWindowID(window: Handle) -> u32;
    fn SDL_GetWindowSize(window: Handle, w: *mut i32, h: *mut i32);
    fn SDL_SetWindowMinimumSize(window: Handle, w: i32, h: i32);
    fn SDL_SetWindowMaximumSize(window: Handle, w: i32, h: i32);
    fn SDL_GetMouseState(x: *mut i32, y: *mut i32) -> u32;
    fn SDL_GL_SetSwapInterval(interval: i32) -> i32;
    fn SDL_RegisterEvents(num: i32) -> u32;
    fn SDL_PushEvent(event: *mut RawEvent) -> i32;
    fn SDL_PollEvent(event: *mut RawEvent) -> i32;
    fn SDL_WaitEventTimeout(event: *mut RawEvent, timeout_ms: i32) -> i32;
    fn SDL_free(data: Handle);
}

#[link(name = "libX11.so.6", kind = "dylib", modifiers = "+verbatim")]
unsafe extern "C" {
    fn XInitThreads() -> i32;
}

// An exclusive GL checkout. Not an owner of either handle. It cannot be
// constructed outside this module or returned from GraphicsWorker.
pub(super) struct DetachedGl {
    window: Handle,
    context: Handle,
    bound: bool,
}

// SAFETY: creation detaches on the window thread, then moves this
// exclusive access to one thread. GraphicsWorker joins it before the
// window/context owner is destroyed, even on construction failure.
unsafe impl Send for DetachedGl {}

impl DetachedGl {
    pub(super) fn bind(&mut self) -> Result<glow::Context, String> {
        self.make_current()?;
        self.bound = true;
        // SAFETY: current context exclusively belongs to this worker.
        unsafe {
            SDL_GL_SetSwapInterval(0);
        }
        Ok(load_gl())
    }

    pub(super) fn make_current(&self) -> Result<(), String> {
        // SAFETY: valid borrowed handles, no competing GL owner.
        if unsafe { SDL_GL_MakeCurrent(self.window, self.context) } != 0 {
            return Err(error());
        }
        Ok(())
    }

    pub(super) fn swap(&self) -> Result<(), String> {
        swap(self.window)
    }
}

impl Drop for DetachedGl {
    fn drop(&mut self) {
        if self.bound {
            // SAFETY: release only this thread's current binding. The
            // window thread still owns destruction after it joins us.
            unsafe {
                SDL_GL_MakeCurrent(self.window, null_mut());
            }
        }
    }
}

pub(super) struct Sdl {
    window: Handle,
    context: Handle,
    initialized: bool,
    detached: bool,
    wake: Option<SdlWake>,
}

impl Sdl {
    pub(super) fn new(w: i32, h: i32) -> Result<(Self, glow::Context, String), String> {
        Self::with_flags(w, h, 0)
    }

    fn with_flags(w: i32, h: i32, flags: u32) -> Result<(Self, glow::Context, String), String> {
        if VIDEO.swap(true, Ordering::AcqRel) {
            return Err("the SDL diagnostic only owns one video target".into());
        }
        let mut out = Self {
            window: null_mut(),
            context: null_mut(),
            initialized: false,
            detached: false,
            wake: None,
        };
        // SAFETY: atomic claim owns the subsystem. Output pointers and
        // strings are valid for each call. Drop handles partial setup.
        unsafe {
            if SDL_InitSubSystem(INIT_VIDEO) != 0 {
                return Err(error());
            }
            out.initialized = true;
            for (attr, value) in [
                (GL_CONTEXT_MAJOR_VERSION, 4),
                (GL_CONTEXT_MINOR_VERSION, 3),
                (GL_CONTEXT_PROFILE_MASK, GL_CONTEXT_PROFILE_CORE),
                (GL_DOUBLEBUFFER, 1),
            ] {
                if SDL_GL_SetAttribute(attr, value) != 0 {
                    return Err(error());
                }
            }
            out.window = SDL_CreateWindow(
                c"EV Desk Linux renderer diagnostic".as_ptr(),
                WINDOWPOS_CENTERED,
                WINDOWPOS_CENTERED,
                w,
                h,
                WINDOW_OPENGL | WINDOW_SHOWN | flags,
            );
            if out.window.is_null() {
                return Err(error());
            }
            out.context = SDL_GL_CreateContext(out.window);
            if out.context.is_null() {
                return Err(error());
            }
            out.make_current()?;
            let (mut real_w, mut real_h) = (0, 0);
            SDL_GL_GetDrawableSize(out.window, &mut real_w, &mut real_h);
            if (real_w, real_h) != (w, h) {
                return Err(format!(
                    "SDL drawable size: wanted {w}×{h}, got {real_w}×{real_h}"
                ));
            }
            let name = SDL_GetCurrentVideoDriver();
            if name.is_null() {
                return Err(error());
            }
            let driver = CStr::from_ptr(name).to_string_lossy().into_owned();
            Ok((out, load_gl(), driver))
        }
    }

    // Lab only: this constructor must be the process's first Xlib use.
    // Reject other SDL backends rather than assuming the X11 handoff is
    // valid on Wayland or a future platform.
    pub(super) unsafe fn new_x11_checkout(w: i32, h: i32) -> Result<(Self, DetachedGl), String> {
        if std::env::var_os("SDL_VIDEODRIVER").as_deref() != Some(std::ffi::OsStr::new("x11")) {
            return Err("explicit SDL_VIDEODRIVER=x11 required for GL handoff".into());
        }
        // SAFETY: requested before the SDL video subsystem initializes.
        if unsafe { XInitThreads() } == 0 {
            return Err("X11 did not enable threaded use".into());
        }
        let (mut owner, _, driver) = Self::with_flags(w, h, WINDOW_RESIZABLE)?;
        // SAFETY: frontend owns the shown SDL window and its event pump.
        unsafe {
            SDL_SetWindowMinimumSize(owner.window, 420, 360);
            SDL_SetWindowMaximumSize(owner.window, 4096, 4096);
        }
        if driver != "x11" {
            return Err("SDL context checkout requires x11".into());
        }
        if unsafe { SDL_GL_MakeCurrent(owner.window, null_mut()) } != 0 {
            return Err(error());
        }
        owner.detached = true;
        let checkout = DetachedGl {
            window: owner.window,
            context: owner.context,
            bound: false,
        };
        Ok((owner, checkout))
    }

    pub(super) fn make_current(&self) -> Result<(), String> {
        // SAFETY: handles belong to the owner, on the current OS thread.
        if unsafe { SDL_GL_MakeCurrent(self.window, self.context) } == 0 {
            Ok(())
        } else {
            Err(error())
        }
    }

    pub(super) fn enable_events(&mut self) -> Result<SdlWake, String> {
        if let Some(wake) = &self.wake {
            return Ok(wake.clone());
        }
        // SAFETY: owns the video and event subsystem; register once.
        let (kind, id) = unsafe { (SDL_RegisterEvents(1), SDL_GetWindowID(self.window)) };
        if kind == u32::MAX || id == 0 {
            return Err(error());
        }
        // For the lab, pace demand explicitly rather than asking SwapWindow
        // for a second pacing policy. Some offscreen drivers reject this.
        if !self.detached {
            unsafe {
                SDL_GL_SetSwapInterval(0);
            }
        }
        let wake = SdlWake {
            kind,
            window: id,
            active: std::sync::Arc::new(AtomicBool::new(true)),
        };
        self.wake = Some(wake.clone());
        Ok(wake)
    }

    pub(super) fn dimensions(&self) -> SdlSize {
        // SAFETY: queries initialized scalar output parameters; no GL call.
        unsafe {
            let (mut w, mut h, mut dw, mut dh) = (0, 0, 0, 0);
            SDL_GetWindowSize(self.window, &mut w, &mut h);
            SDL_GL_GetDrawableSize(self.window, &mut dw, &mut dh);
            SdlSize {
                logical: (w, h),
                pixels: (dw, dh),
            }
        }
    }

    pub(super) fn event(&self, timeout_ms: i32) -> Result<Option<SdlEvent>, String> {
        let wake = self.wake.as_ref().ok_or("SDL events not enabled")?;
        // SAFETY: owned video thread. RawEvent matches SDL2's 56-byte
        // ABI on Linux 32-/64-bit. SDL owns any reported drop data.
        unsafe {
            let mut raw = RawEvent::default();
            SDL_ClearError();
            let n = if timeout_ms == 0 {
                SDL_PollEvent(&mut raw)
            } else {
                SDL_WaitEventTimeout(&mut raw, timeout_ms)
            };
            if n == 0 {
                let msg = SDL_GetError();
                if !msg.is_null() && *msg != 0 {
                    return Err(error());
                }
                return Ok(None);
            }
            let kind = raw.u32(0);
            if matches!(kind, 0x1000 | 0x1001) {
                let at = 8;
                let mut address = [0; size_of::<usize>()];
                address.copy_from_slice(&raw.bytes[at..at + size_of::<usize>()]);
                let address = usize::from_ne_bytes(address);
                if address != 0 {
                    SDL_free(address as Handle);
                }
                return Ok(Some(SdlEvent::Other));
            }
            if kind == 0x100 {
                return Ok(Some(SdlEvent::Close));
            }
            if raw.u32(8) != wake.window {
                return Ok(Some(SdlEvent::Other));
            }
            let on = match kind {
                kind if kind == wake.kind => SdlEvent::Wake,
                0x200 => match raw.bytes[12] {
                    1 | 3 | 9 => SdlEvent::Reveal,
                    2 | 7 => SdlEvent::Hide,
                    6 => SdlEvent::Resize(self.dimensions()),
                    12 => SdlEvent::Focus(true),
                    13 => SdlEvent::Focus(false),
                    14 => SdlEvent::Close,
                    _ => SdlEvent::Other,
                },
                0x300 if raw.i32(20) == 27 => SdlEvent::Close,
                0x300 if raw.i32(20) == (1 << 30) | 69 => SdlEvent::Capture,
                0x400 => SdlEvent::Motion(raw.i32(20), raw.i32(24)),
                0x401 | 0x402 => SdlEvent::Button {
                    down: kind == 0x401,
                    button: raw.bytes[16],
                    clicks: raw.bytes[18],
                    at: (raw.i32(20), raw.i32(24)),
                },
                0x403 => {
                    let (mut x, mut y) = (0, 0);
                    SDL_GetMouseState(&mut x, &mut y);
                    let sign = if raw.u32(24) == 1 { -1.0 } else { 1.0 };
                    let delta = |offset, fallback| {
                        let n = f32::from_bits(raw.u32(offset));
                        if n.is_finite() && n != 0.0 {
                            n
                        } else {
                            raw.i32(fallback) as f32
                        }
                    };
                    SdlEvent::Wheel {
                        delta: (delta(28, 16) * sign, delta(32, 20) * sign),
                        at: (x, y),
                    }
                }
                _ => SdlEvent::Other,
            };
            Ok(Some(on))
        }
    }

    pub(super) fn swap(&self) -> Result<(), String> {
        swap(self.window)
    }
}

fn load_gl() -> glow::Context {
    // SAFETY: the caller bound a context on this thread and the SDL video
    // subsystem stays initialized for the returned context's lifetime.
    unsafe {
        glow::Context::from_loader_function(|symbol| {
            let symbol = CString::new(symbol).expect("GL symbol");
            SDL_GL_GetProcAddress(symbol.as_ptr())
        })
    }
}

fn swap(window: Handle) -> Result<(), String> {
    // SAFETY: caller made the window's checked-out GL context current.
    unsafe {
        SDL_ClearError();
        SDL_GL_SwapWindow(window);
        let msg = SDL_GetError();
        if !msg.is_null() && *msg != 0 {
            return Err(error());
        }
    }
    Ok(())
}

impl Drop for Sdl {
    fn drop(&mut self) {
        if let Some(wake) = &self.wake {
            wake.active.store(false, Ordering::Release);
        }
        // SAFETY: only releases what this owner successfully created.
        unsafe {
            if !self.context.is_null() {
                SDL_GL_DeleteContext(self.context);
            }
            if !self.window.is_null() {
                SDL_DestroyWindow(self.window);
            }
            if self.initialized {
                SDL_QuitSubSystem(INIT_VIDEO);
            }
        }
        VIDEO.store(false, Ordering::Release);
    }
}

fn error() -> String {
    // SAFETY: SDL's per-thread error string is read immediately.
    unsafe {
        let p = SDL_GetError();
        if p.is_null() {
            "SDL video error".into()
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

/// One supported SDL window event. The diagnostic does not route text
/// input, system clipboard, IME or other native window services.
#[derive(Debug, Clone, Copy)]
pub enum SdlEvent {
    Other,
    Wake,
    Close,
    Capture,
    Reveal,
    Hide,
    Resize(SdlSize),
    Focus(bool),
    Motion(i32, i32),
    Button {
        down: bool,
        button: u8,
        clicks: u8,
        at: (i32, i32),
    },
    Wheel {
        delta: (f32, f32),
        at: (i32, i32),
    },
}

#[derive(Debug, Clone, Copy)]
pub struct SdlSize {
    pub logical: (i32, i32),
    pub pixels: (i32, i32),
}

/// Cloneable wake signal with no window or context handle. SDL documents
/// PushEvent as safe from other threads; Script coalesces calls to this.
#[derive(Clone)]
pub struct SdlWake {
    kind: u32,
    window: u32,
    active: std::sync::Arc<AtomicBool>,
}

impl SdlWake {
    pub fn signal(&self) {
        if self.active.load(Ordering::Acquire) {
            let mut raw = RawEvent::default();
            raw.bytes[..4].copy_from_slice(&self.kind.to_ne_bytes());
            raw.bytes[8..12].copy_from_slice(&self.window.to_ne_bytes());
            // SAFETY: SDL copies this initialized event before returning.
            // A full queue already contains events that wake the reader.
            unsafe {
                SDL_PushEvent(&mut raw);
            }
        }
    }
}

#[repr(C, align(8))]
struct RawEvent {
    bytes: [u8; 56],
}

impl Default for RawEvent {
    fn default() -> Self {
        Self { bytes: [0; 56] }
    }
}

impl RawEvent {
    fn u32(&self, at: usize) -> u32 {
        u32::from_ne_bytes(self.bytes[at..at + 4].try_into().unwrap())
    }

    fn i32(&self, at: usize) -> i32 {
        i32::from_ne_bytes(self.bytes[at..at + 4].try_into().unwrap())
    }
}
