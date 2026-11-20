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
}

pub(super) struct Sdl {
    window: Handle,
    context: Handle,
    initialized: bool,
}

impl Sdl {
    pub(super) fn new(w: i32, h: i32) -> Result<(Self, glow::Context, String), String> {
        if VIDEO.swap(true, Ordering::AcqRel) {
            return Err("the SDL diagnostic only owns one video target".into());
        }
        let mut out = Self {
            window: null_mut(),
            context: null_mut(),
            initialized: false,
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
                WINDOW_OPENGL | WINDOW_SHOWN,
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
            let gl = glow::Context::from_loader_function(|symbol| {
                let symbol = CString::new(symbol).expect("GL symbol");
                SDL_GL_GetProcAddress(symbol.as_ptr())
            });
            Ok((out, gl, driver))
        }
    }

    pub(super) fn make_current(&self) -> Result<(), String> {
        // SAFETY: handles belong to the owner, on the current OS thread.
        if unsafe { SDL_GL_MakeCurrent(self.window, self.context) } == 0 {
            Ok(())
        } else {
            Err(error())
        }
    }

    pub(super) fn swap(&self) -> Result<(), String> {
        // SAFETY: caller made our owned GL context current on this thread.
        unsafe {
            SDL_ClearError();
            SDL_GL_SwapWindow(self.window);
            let msg = SDL_GetError();
            if !msg.is_null() && *msg != 0 {
                return Err(error());
            }
        }
        Ok(())
    }
}

impl Drop for Sdl {
    fn drop(&mut self) {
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
