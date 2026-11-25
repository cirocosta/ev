//! Optional diagnostic drawable. SDL owns the window and GL context;
//! the exact same retained renderer owns resources created inside it.
//! ABI definitions are from SDL2's `SDL_video.h`, `SDL_mouse.h` and `SDL_error.h`.

use core::ffi::{c_char, c_void};
use std::cell::Cell;
use std::ffi::{CStr, CString};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

type Handle = *mut c_void;

// One owner at a time: SDL's video subsystem is process-global. The raw
// pointers make the owner !Send and !Sync (all video calls stay on one
// thread). External SDL users must not coexist with this diagnostic.
static VIDEO: AtomicBool = AtomicBool::new(false);
pub(super) const DIAGNOSTIC_TITLE: &CStr = c"EV Desk Linux renderer diagnostic";
const INIT_VIDEO: u32 = 0x20;
const REPLAY_WHEEL: u32 = u32::MAX - 1;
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
    fn SDL_GetVersion(v: *mut u8);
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
    fn SDL_StartTextInput();
    fn SDL_CreateSystemCursor(id: i32) -> Handle;
    fn SDL_GetDefaultCursor() -> Handle;
    fn SDL_SetCursor(cursor: Handle);
    fn SDL_FreeCursor(cursor: Handle);
    fn SDL_ShowCursor(toggle: i32) -> i32;
    fn SDL_SetClipboardText(text: *const c_char) -> i32;
    fn SDL_StopTextInput();
    fn SDL_GetTicks() -> u32;
    fn SDL_GetWindowSize(window: Handle, w: *mut i32, h: *mut i32);
    fn SDL_SetWindowMinimumSize(window: Handle, w: i32, h: i32);
    fn SDL_SetWindowMaximumSize(window: Handle, w: i32, h: i32);
    fn SDL_GL_SetSwapInterval(interval: i32) -> i32;
    fn SDL_GL_GetSwapInterval() -> i32;
    fn SDL_RegisterEvents(num: i32) -> u32;
    fn SDL_PushEvent(event: *mut RawEvent) -> i32;
    fn SDL_PollEvent(event: *mut RawEvent) -> i32;
    fn SDL_PumpEvents();
    fn SDL_PeepEvents(event: *mut RawEvent, count: i32, action: i32, low: u32, high: u32) -> i32;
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
        unsafe { lab_swap_interval() };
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

/// System shapes supported by SDL2, plus a hidden cursor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SdlCursor {
    #[default]
    Arrow,
    IBeam,
    Crosshair,
    Hand,
    ResizeHorizontal,
    ResizeVertical,
    Hidden,
}

// Pair each visible shape with its SDL_SystemCursor ID.
const SYSTEM_CURSORS: [(SdlCursor, i32); 6] = [
    (SdlCursor::Arrow, 0),
    (SdlCursor::IBeam, 1),
    (SdlCursor::Crosshair, 3),
    (SdlCursor::Hand, 11),
    (SdlCursor::ResizeHorizontal, 7),
    (SdlCursor::ResizeVertical, 8),
];

pub(super) struct Sdl {
    window: Handle,
    context: Handle,
    initialized: bool,
    cursors: [(SdlCursor, Handle); SYSTEM_CURSORS.len()],
    cursor: Cell<Option<SdlCursor>>,
    detached: bool,
    wheel: WheelFields,
    input: Cell<QueuedInput>,
    wake: Option<SdlWake>,
    wait: Option<super::x11_wait::Wait>,
}

impl Sdl {
    pub(super) fn new(w: i32, h: i32) -> Result<(Self, glow::Context, String), String> {
        Self::with_flags(w, h, 0, DIAGNOSTIC_TITLE)
    }

    fn with_flags(
        w: i32,
        h: i32,
        flags: u32,
        title: &CStr,
    ) -> Result<(Self, glow::Context, String), String> {
        if VIDEO.swap(true, Ordering::AcqRel) {
            return Err("the SDL diagnostic only owns one video target".into());
        }
        let mut out = Self {
            window: null_mut(),
            context: null_mut(),
            initialized: false,
            cursors: SYSTEM_CURSORS.map(|(shape, _)| (shape, null_mut())),
            cursor: Cell::default(),
            detached: false,
            wheel: WheelFields::from_version(linked_version()),
            input: Cell::default(),
            wake: None,
            wait: None,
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
                title.as_ptr(),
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
            SDL_GL_GetDrawableSize(out.window, &raw mut real_w, &raw mut real_h);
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
    pub(super) unsafe fn new_x11_checkout(
        w: i32,
        h: i32,
        title: &CStr,
    ) -> Result<(Self, DetachedGl), String> {
        if std::env::var_os("SDL_VIDEODRIVER").as_deref() != Some(std::ffi::OsStr::new("x11")) {
            return Err("explicit SDL_VIDEODRIVER=x11 required for GL handoff".into());
        }
        // SAFETY: requested before the SDL video subsystem initializes.
        if unsafe { XInitThreads() } == 0 {
            return Err("X11 did not enable threaded use".into());
        }
        let (mut owner, _, driver) = Self::with_flags(w, h, WINDOW_RESIZABLE, title)?;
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
            // SAFETY: this window owner holds the current SDL context.
            unsafe { lab_swap_interval() };
        }
        let signal = if std::env::var_os("EV_LINUX_X11_FD_WAKE").is_some() {
            // SAFETY: this owner destroys SDL only after the event loop.
            let (wait, signal) = unsafe { super::x11_wait::Wait::new(self.window)? };
            self.wait = Some(wait);
            Some(signal)
        } else {
            None
        };
        let wake = SdlWake {
            kind,
            window: id,
            active: std::sync::Arc::new(AtomicBool::new(true)),
            signal,
        };
        // Keep committed text separate from physical key events. SDL
        // collects XKB/dead-key text on the video owner, not the GL thread.
        unsafe {
            SDL_StartTextInput();
            // Loading a theme cursor may talk to the window server. Do it
            // once before input; a missing shape falls back to the arrow.
            self.cursors = SYSTEM_CURSORS.map(|(shape, id)| (shape, SDL_CreateSystemCursor(id)));
        }
        self.wake = Some(wake.clone());
        Ok(wake)
    }

    pub(super) fn dimensions(&self) -> SdlSize {
        // SAFETY: queries initialized scalar output parameters; no GL call.
        unsafe {
            let (mut w, mut h, mut dw, mut dh) = (0, 0, 0, 0);
            SDL_GetWindowSize(self.window, &raw mut w, &raw mut h);
            SDL_GL_GetDrawableSize(self.window, &raw mut dw, &raw mut dh);
            SdlSize {
                logical: (w, h),
                pixels: (dw, dh),
            }
        }
    }

    #[allow(clippy::too_many_lines)] // keep the native poll, event decoding, and timestamps together
    pub(super) fn event(
        &self,
        timeout_ms: i32,
        measure: bool,
    ) -> Result<Option<SdlStamped>, String> {
        let wake = self.wake.as_ref().ok_or("SDL events not enabled")?;
        // SAFETY: owned video thread. RawEvent matches SDL2's 56-byte
        // ABI on Linux 32-/64-bit. SDL owns any reported drop data.
        unsafe {
            let mut raw = RawEvent::default();
            SDL_ClearError();
            let n = if let Some(wait) = &self.wait {
                // Check already queued SDL events without its polling
                // sentinel. Only this thread pumps the native display.
                let peek = |event: &mut RawEvent| SDL_PeepEvents(event, 1, 2, 0, 0xffff);
                let ready = peek(&mut raw);
                if ready != 0 {
                    ready
                } else if timeout_ms == 0 {
                    SDL_PumpEvents();
                    peek(&mut raw)
                } else {
                    let source = wait.wait(timeout_ms).map_err(|e| e.to_string())?;
                    if !source.any {
                        return Ok(None);
                    }
                    SDL_PumpEvents();
                    let n = peek(&mut raw);
                    if n == 0 && source.x11 {
                        wait.unproductive_x();
                    }
                    n
                }
            } else if timeout_ms == 0 {
                SDL_PollEvent(&raw mut raw)
            } else {
                SDL_WaitEventTimeout(&raw mut raw, timeout_ms)
            };
            if n < 0 {
                return Err(error());
            }
            if n == 0 {
                let msg = SDL_GetError();
                if !msg.is_null() && *msg != 0 {
                    return Err(error());
                }
                return Ok(None);
            }
            let kind = raw.u32(0);
            if matches!(kind, 0x305 | 0x1000 | 0x1001) {
                // Extended text preedit and file drops transfer a heap
                // string to the event consumer, even if we ignore it.
                let at = if kind == 0x305 {
                    12usize.next_multiple_of(std::mem::align_of::<Handle>())
                } else {
                    8
                };
                let mut address = [0; size_of::<usize>()];
                address.copy_from_slice(&raw.bytes[at..at + size_of::<usize>()]);
                let address = usize::from_ne_bytes(address);
                if address != 0 {
                    SDL_free(address as Handle);
                }
                return Ok(Some(SdlStamped::plain(SdlEvent::Other)));
            }
            if kind == 0x100 {
                return Ok(Some(SdlStamped::plain(SdlEvent::Close)));
            }
            if raw.u32(8) != wake.window {
                return Ok(Some(SdlStamped::plain(SdlEvent::Other)));
            }
            let mut input = self.input.get();
            if input.observe(&raw) {
                self.input.set(input);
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
                0x300 if raw.i32(20) == (1 << 30) | 0x45 => SdlEvent::Capture,
                0x300 if raw.i32(20) == (1 << 30) | 0x44 && raw.bytes[13] == 0 => {
                    SdlEvent::HitProbe
                }
                0x300 | 0x301 => SdlEvent::Key {
                    down: kind == 0x300,
                    scancode: raw.i32(16),
                    symbol: raw.i32(20),
                    modifiers: input.modifiers,
                    repeat: raw.bytes[13] != 0,
                },
                0x303 => parse_text(&raw.bytes[12..44]).map_or(SdlEvent::Other, SdlEvent::Text),
                0x400 => SdlEvent::Motion(raw.i32(20), raw.i32(24)),
                0x401 | 0x402 => SdlEvent::Button {
                    down: kind == 0x401,
                    button: raw.bytes[16],
                    clicks: raw.bytes[18],
                    at: (raw.i32(20), raw.i32(24)),
                },
                0x403 => decode_wheel(&raw, self.wheel, input.position),
                _ => SdlEvent::Other,
            };
            // SDL integer ticks are paired with a monotonic reading
            // before the query, not after a possibly preempted return.
            let button_sample =
                (measure && matches!(on, SdlEvent::Button { .. })).then(Instant::now);
            let age_ms = if measure
                && matches!(
                    on,
                    SdlEvent::Wheel { .. }
                        | SdlEvent::Motion(..)
                        | SdlEvent::Button { .. }
                        | SdlEvent::Key { .. }
                        | SdlEvent::Text(_)
                ) {
                queue_age(SDL_GetTicks(), raw.u32(4))
            } else {
                None
            };
            Ok(Some(SdlStamped {
                event: on,
                age_ms,
                modifiers: input.modifiers,
                button_stamp_floor: button_sample.zip(age_ms).and_then(|(at, age)| {
                    // SDL ticks round to milliseconds. This is a
                    // conservative comparison against the swap API,
                    // not a device or compositor timestamp.
                    at.checked_sub(Duration::from_millis(u64::from(age) + 1))
                }),
                replayed: kind == 0x403 && raw.u32(12) == REPLAY_WHEEL,
            }))
        }
    }

    pub(super) fn set_cursor(&self, cursor: SdlCursor) {
        let before = self.cursor.replace(Some(cursor));
        if before == Some(cursor) {
            return;
        }
        // SAFETY: all cursors belong to this video owner; SDL calls only
        // happen on the same thread as its event loop, never the GL worker.
        unsafe {
            if cursor == SdlCursor::Hidden {
                SDL_ShowCursor(0);
            } else {
                let owned = self
                    .cursors
                    .iter()
                    .find_map(|&(shape, handle)| (shape == cursor).then_some(handle))
                    .unwrap_or(null_mut());
                let handle = if owned.is_null() {
                    SDL_GetDefaultCursor()
                } else {
                    owned
                };
                if !handle.is_null() {
                    SDL_SetCursor(handle);
                }
                if before == Some(SdlCursor::Hidden) {
                    SDL_ShowCursor(1);
                }
            }
        }
    }

    #[allow(
        clippy::unused_self,
        reason = "require a borrow of the SDL video owner"
    )]
    pub(super) fn publish_copy(&self, text: &str) -> Result<(), String> {
        let text = CString::new(text).map_err(|_| "clipboard text contains a NUL byte")?;
        // SAFETY: SDL video/event owner thread; SDL copies the UTF-8
        // string before returning. No synchronous clipboard read.
        if unsafe { SDL_SetClipboardText(text.as_ptr()) } == 0 {
            Ok(())
        } else {
            Err(error())
        }
    }

    pub(super) fn swap(&self) -> Result<(), String> {
        swap(self.window)
    }
}

/// These are SDL/driver configuration results, not presentation timing.
unsafe fn lab_swap_interval() {
    // SAFETY: caller owns the current SDL context on this thread.
    let (result, reported) = unsafe { (SDL_GL_SetSwapInterval(0), SDL_GL_GetSwapInterval()) };
    println!(
        "SDL swap interval: requested=0 set_result={result} reported={reported}; not display feedback"
    );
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
            if self.wake.is_some() {
                let default = SDL_GetDefaultCursor();
                if !default.is_null() {
                    SDL_SetCursor(default);
                }
                if self.cursor.get() == Some(SdlCursor::Hidden) {
                    SDL_ShowCursor(1);
                }
                for (_, handle) in self.cursors {
                    if !handle.is_null() {
                        SDL_FreeCursor(handle);
                    }
                }
                SDL_StopTextInput();
            }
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
/// preediting, system clipboard, full IME or other native window services.
#[derive(Debug, Clone, Copy)]
pub enum SdlEvent {
    Other,
    Wake,
    Close,
    Capture,
    HitProbe,
    Text(SdlText),
    Key {
        down: bool,
        scancode: i32,
        symbol: i32,
        modifiers: u16,
        repeat: bool,
    },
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

/// `SDL_TextInputEvent`'s inline, null-terminated UTF-8, without a heap
/// allocation until the EV host takes ownership of the decoded commit.
#[derive(Debug, Clone, Copy)]
pub struct SdlText {
    bytes: [u8; 32],
    len: u8,
}

impl SdlText {
    pub fn as_str(&self) -> &str {
        // Only parse_text constructs this type.
        std::str::from_utf8(&self.bytes[..usize::from(self.len)])
            .expect("text validated during SDL decoding")
    }
}

fn parse_text(input: &[u8]) -> Option<SdlText> {
    let len = input.iter().position(|&b| b == 0)?;
    if len == 0 || len >= 32 || std::str::from_utf8(&input[..len]).is_err() {
        return None;
    }
    let mut bytes = [0; 32];
    bytes[..len].copy_from_slice(&input[..len]);
    Some(SdlText {
        bytes,
        len: u8::try_from(len).ok()?,
    })
}

/// Time since SDL stamped the event, in milliseconds. This is not an
/// OS device or display timestamp.
pub struct SdlStamped {
    pub event: SdlEvent,
    pub age_ms: Option<u32>,
    /// SDL modifier bits at this point in dequeue order.
    pub modifiers: u16,
    pub button_stamp_floor: Option<Instant>,
    pub replayed: bool,
}

impl SdlStamped {
    fn plain(event: SdlEvent) -> Self {
        Self {
            event,
            age_ms: None,
            modifiers: 0,
            button_stamp_floor: None,
            replayed: false,
        }
    }
}

fn queue_age(now: u32, then: u32) -> Option<u32> {
    let delta = now.wrapping_sub(then);
    // Reject unknown/implausibly old stamps and future clocks. A wrap
    // between a recent SDL stamp and receipt is handled modulo u32.
    (then != 0 && delta <= 30_000).then_some(delta)
}

/// SDL appends wheel fields for newer SDL2 library versions. Cache the
/// runtime ABI once, not once per event.
pub(super) fn linked_version() -> [u8; 3] {
    let mut version = [0; 3];
    // SAFETY: SDL_version is three consecutive bytes. No video init needed.
    unsafe { SDL_GetVersion(version.as_mut_ptr()) };
    version
}

/// A wheel event has no key modifiers in the SDL2 ABI. Treat a key event's
/// own snapshot as the modifier state for events that follow it in queue
/// order, not as an instruction to query SDL's already-pumped global state.
#[derive(Clone, Copy, Default)]
struct QueuedInput {
    position: Option<(i32, i32)>,
    modifiers: u16,
}

impl QueuedInput {
    fn observe(&mut self, raw: &RawEvent) -> bool {
        match raw.u32(0) {
            0x300 | 0x301 => {
                self.modifiers = u16::from_ne_bytes([raw.bytes[24], raw.bytes[25]]);
            }
            0x400..=0x402 => {
                self.position = Some((raw.i32(20), raw.i32(24)));
            }
            0x200 if raw.bytes[12] == 13 => {
                *self = Self::default();
            }
            _ => return false,
        }
        true
    }
}

#[derive(Clone, Copy)]
struct WheelFields {
    precise: bool,
    position: bool,
}

impl WheelFields {
    fn from_version(version: [u8; 3]) -> Self {
        Self {
            precise: version >= [2, 0, 18],
            position: version >= [2, 26, 0],
        }
    }
}

fn decode_wheel(
    raw: &RawEvent,
    fields: WheelFields,
    queued_position: Option<(i32, i32)>,
) -> SdlEvent {
    let replay = raw.u32(12) == REPLAY_WHEEL;
    let at = if fields.position || replay {
        (raw.i32(36), raw.i32(40))
    } else if let Some(position) = queued_position {
        position
    } else {
        // Older SDL has no wheel coordinates. After blur or startup a
        // later, already-pumped pointer motion may belong to another pane.
        return SdlEvent::Other;
    };
    let sign = if raw.u32(24) == 1 { -1.0 } else { 1.0 };
    #[allow(clippy::cast_precision_loss)]
    // legacy SDL integer wheel deltas use the same f32 units as precise deltas
    let delta = |precise, integer| {
        if fields.precise || replay {
            let value = f32::from_bits(raw.u32(precise));
            if value.is_finite() && value != 0.0 {
                return value * sign;
            }
        }
        raw.i32(integer) as f32 * sign
    };
    SdlEvent::Wheel {
        delta: (delta(28, 16), delta(32, 20)),
        at,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        QueuedInput, REPLAY_WHEEL, RawEvent, SdlEvent, WheelFields, decode_wheel, parse_text,
        queue_age,
    };

    fn wheel(which: u32, version: [u8; 3], queued_position: Option<(i32, i32)>) {
        let mut raw = RawEvent::default();
        for (at, value) in [
            (12, which),
            (16, 2),
            (20, 3),
            (24, 1),
            (28, 1.5_f32.to_bits()),
            (32, 2.5_f32.to_bits()),
            (36, 0),
            (40, 42),
        ] {
            raw.bytes[at..at + 4].copy_from_slice(&value.to_ne_bytes());
        }
        let replay = which == REPLAY_WHEEL;
        let SdlEvent::Wheel { at, delta } =
            decode_wheel(&raw, WheelFields::from_version(version), queued_position)
        else {
            panic!("wheel event expected");
        };
        assert_eq!(
            at,
            if replay || version >= [2, 26, 0] {
                (0, 42)
            } else {
                (90, 100)
            }
        );
        assert_eq!(
            delta,
            if replay || version >= [2, 0, 18] {
                (-1.5, -2.5)
            } else {
                (-2.0, -3.0)
            }
        );
    }

    #[test]
    fn native_wheel_uses_enqueued_coordinates_even_at_zero() {
        wheel(0, [2, 26, 0], Some((90, 100)));
        wheel(0, [2, 26, 0], None);
    }

    #[test]
    fn older_sdl_uses_queued_position_and_replay_uses_recorded_coordinates() {
        wheel(0, [2, 24, 0], Some((90, 100)));
        wheel(0, [2, 0, 17], Some((90, 100)));
        wheel(REPLAY_WHEEL, [2, 0, 17], None);
    }

    #[test]
    fn queued_shift_wheel_keeps_a_position_and_clears_after_key_up_or_blur() {
        let raw = |kind: u32, x: u32, mods_or_y: u16| {
            let mut evt = RawEvent::default();
            evt.bytes[..4].copy_from_slice(&kind.to_ne_bytes());
            evt.bytes[20..24].copy_from_slice(&x.to_ne_bytes());
            if kind == 0x400 {
                evt.bytes[24..28].copy_from_slice(&u32::from(mods_or_y).to_ne_bytes());
            } else {
                evt.bytes[24..26].copy_from_slice(&mods_or_y.to_ne_bytes());
            }
            evt
        };
        let mut ordered = QueuedInput::default();
        let mut blur = raw(0x200, 0, 0);
        blur.bytes[12] = 13;
        ordered.observe(&raw(0x400, 10, 20)); // pointer over A
        ordered.observe(&raw(0x300, (1 << 30) | 0xe1, 1)); // Shift down
        let wheel = raw(0x403, 1, 0);
        assert!(!ordered.observe(&wheel));
        let fields = WheelFields::from_version([2, 24, 0]);
        let SdlEvent::Wheel { at, .. } = decode_wheel(&wheel, fields, ordered.position) else {
            panic!("expected queued wheel");
        };
        assert_eq!(at, (10, 20));
        assert_eq!(ordered.modifiers, 1);
        ordered.observe(&raw(0x400, 80, 70)); // then pointer moves to B
        ordered.observe(&raw(0x301, (1 << 30) | 0xe1, 0));
        assert_eq!(ordered.position, Some((80, 70)));
        assert_eq!(ordered.modifiers, 0);
        ordered.observe(&raw(0x300, (1 << 30) | 0xe1, 1));
        ordered.observe(&blur);
        assert_eq!(ordered.position, None);
        assert_eq!(ordered.modifiers, 0);
        assert!(matches!(
            decode_wheel(&wheel, fields, ordered.position),
            SdlEvent::Other
        ));
        ordered.observe(&raw(0x400, 0, 40));
        assert!(matches!(
            decode_wheel(&wheel, fields, ordered.position),
            SdlEvent::Wheel { at: (0, 40), .. }
        ));
    }

    #[test]
    fn text_events_preserve_multibyte_utf8_and_reject_invalid_input() {
        assert_eq!(
            parse_text("naïve 🦊\0unused".as_bytes()).unwrap().as_str(),
            "naïve 🦊"
        );
        assert!(parse_text(&[b'a'; 32]).is_none());
        assert!(parse_text(&[0]).is_none());
        assert!(parse_text(&[0xf0, 0x9f, 0]).is_none());
    }

    #[test]
    fn sdl_age_checks_clock_wrap_and_rejects_invalid_stamps() {
        assert_eq!(queue_age(20, 15), Some(5));
        assert_eq!(queue_age(2, u32::MAX - 3), Some(6));
        assert_eq!(queue_age(2, 4), None);
        assert_eq!(queue_age(200, 0), None);
        assert_eq!(queue_age(50_000, 1), None);
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SdlSize {
    pub logical: (i32, i32),
    pub pixels: (i32, i32),
}

/// Cloneable wake signal with no window or context handle. SDL documents
/// `SDL_PushEvent` as safe from other threads; Script coalesces calls to this.
#[derive(Clone)]
pub struct SdlWake {
    kind: u32,
    window: u32,
    active: std::sync::Arc<AtomicBool>,
    signal: Option<std::sync::Arc<super::x11_wait::Signal>>,
}

impl SdlWake {
    /// A diagnostic event travels through SDL's normal input queue. This
    /// is a synthetic benchmark, not a hardware event.
    #[allow(clippy::cast_precision_loss)] // encode the precise SDL wheel field as f32
    pub fn push_replay_wheel(&self, (x, y): (i32, i32), lines: i32) -> bool {
        if !self.active.load(Ordering::Acquire) {
            return false;
        }
        let mut raw = RawEvent::default();
        for (offset, value) in [
            (0, 0x403),
            (8, self.window),
            (12, REPLAY_WHEEL),
            (20, lines.cast_unsigned()),
            (32, (lines as f32).to_bits()),
            (36, x.cast_unsigned()),
            (40, y.cast_unsigned()),
        ] {
            raw.bytes[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
        }
        self.push_replay(raw)
    }

    /// Inject a synthetic left button event into this diagnostic window.
    pub fn push_replay_button(&self, (x, y): (i32, i32), down: bool, clicks: u8) -> bool {
        if !self.active.load(Ordering::Acquire) {
            return false;
        }
        let mut raw = RawEvent::default();
        let kind = if down { 0x401u32 } else { 0x402 };
        raw.bytes[..4].copy_from_slice(&kind.to_ne_bytes());
        raw.bytes[8..12].copy_from_slice(&self.window.to_ne_bytes());
        raw.bytes[16] = 1;
        raw.bytes[17] = u8::from(down);
        raw.bytes[18] = clicks;
        raw.bytes[20..24].copy_from_slice(&x.to_ne_bytes());
        raw.bytes[24..28].copy_from_slice(&y.to_ne_bytes());
        self.push_replay(raw)
    }

    /// Queue the diagnostic Ctrl+C without changing desktop keyboard state.
    pub fn push_replay_copy(&self, down: bool) -> bool {
        if !self.active.load(Ordering::Acquire) {
            return false;
        }
        let mut raw = RawEvent::default();
        let kind = if down { 0x300u32 } else { 0x301 };
        raw.bytes[..4].copy_from_slice(&kind.to_ne_bytes());
        raw.bytes[8..12].copy_from_slice(&self.window.to_ne_bytes());
        raw.bytes[12] = u8::from(down);
        raw.bytes[16..20].copy_from_slice(&6u32.to_ne_bytes()); // SDL_SCANCODE_C
        raw.bytes[20..24].copy_from_slice(&u32::from(b'c').to_ne_bytes());
        raw.bytes[24..26].copy_from_slice(&(if down { 0x0040u16 } else { 0 }).to_ne_bytes());
        self.push_replay(raw)
    }

    fn push_replay(&self, mut raw: RawEvent) -> bool {
        // SAFETY: the event queue copies the initialized SDL2 buffer.
        let queued = unsafe { SDL_PushEvent(&raw mut raw) == 1 };
        if queued && let Some(signal) = &self.signal {
            signal.notify();
        }
        queued
    }

    pub fn signal(&self) {
        if self.active.load(Ordering::Acquire) {
            if let Some(signal) = &self.signal {
                // The UI checks its coalesced pending flag on any wake;
                // there is no need to allocate/enqueue an SDL user event.
                signal.notify();
                return;
            }
            let mut raw = RawEvent::default();
            raw.bytes[..4].copy_from_slice(&self.kind.to_ne_bytes());
            raw.bytes[8..12].copy_from_slice(&self.window.to_ne_bytes());
            // SAFETY: SDL copies this initialized event before returning.
            // A full queue already contains events that wake the reader.
            unsafe {
                SDL_PushEvent(&raw mut raw);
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
