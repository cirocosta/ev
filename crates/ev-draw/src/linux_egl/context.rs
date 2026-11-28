//! Drawable ownership for the Linux diagnostic. No system objects leak into the renderer.

use core::ffi::{c_char, c_void};
use glow::HasContext;
use std::ffi::CString;
use std::ptr::null_mut;

type Handle = *mut c_void;

#[link(name = "libEGL.so.1", kind = "dylib", modifiers = "+verbatim")]
unsafe extern "C" {
    fn eglGetPlatformDisplay(platform: u32, display: Handle, attrs: *const isize) -> Handle;
    fn eglInitialize(d: Handle, major: *mut i32, minor: *mut i32) -> u32;
    fn eglBindAPI(api: u32) -> u32;
    fn eglChooseConfig(
        d: Handle,
        attrs: *const i32,
        config: *mut Handle,
        n: i32,
        found: *mut i32,
    ) -> u32;
    fn eglCreatePbufferSurface(d: Handle, config: Handle, attrs: *const i32) -> Handle;
    fn eglCreateContext(d: Handle, config: Handle, share: Handle, attrs: *const i32) -> Handle;
    fn eglMakeCurrent(d: Handle, draw: Handle, read: Handle, ctx: Handle) -> u32;
    fn eglDestroyContext(d: Handle, ctx: Handle) -> u32;
    fn eglDestroySurface(d: Handle, surf: Handle) -> u32;
    fn eglTerminate(d: Handle) -> u32;
    fn eglGetCurrentContext() -> Handle;
    fn eglGetProcAddress(name: *const c_char) -> *const c_void;
}

// Display lifetime is process-wide for this one Mesa surfaceless platform
// key. EGL contexts and their current bindings remain thread-local.
struct SharedDisplay {
    handle: Handle,
    owners: usize,
}

// SAFETY: EGLDisplay is a process-wide opaque EGL handle. Initialization
// and termination run under the mutex; no thread-bound context is shared.
unsafe impl Send for SharedDisplay {}

static SURFACELESS: parking_lot::Mutex<SharedDisplay> = parking_lot::Mutex::new(SharedDisplay {
    handle: null_mut(),
    owners: 0,
});

struct DisplayLease(Handle);

impl DisplayLease {
    fn acquire() -> Result<Self, String> {
        let mut shared = SURFACELESS.lock();
        if shared.owners == 0 {
            // SAFETY: no live lease; setup and teardown are serialized.
            let display = unsafe { eglGetPlatformDisplay(0x31dd, null_mut(), std::ptr::null()) };
            if display.is_null() || unsafe { eglInitialize(display, null_mut(), null_mut()) } == 0 {
                return Err("cannot initialize EGL surfaceless display".into());
            }
            shared.handle = display;
        }
        shared.owners += 1;
        Ok(Self(shared.handle))
    }
}

impl Drop for DisplayLease {
    fn drop(&mut self) {
        let mut shared = SURFACELESS.lock();
        debug_assert_eq!(shared.handle, self.0);
        shared.owners -= 1;
        if shared.owners == 0 {
            // SAFETY: the last local owner destroyed its drawable and
            // context before releasing this lease. No new owner can race.
            unsafe { eglTerminate(self.0) };
            shared.handle = null_mut();
        }
    }
}

struct Egl {
    display: DisplayLease,
    context: Handle,
    surface: Handle,
}

impl Drop for Egl {
    fn drop(&mut self) {
        // SAFETY: owned EGL handles are destroyed once, on the owning thread.
        unsafe {
            let display = self.display.0;
            if !self.context.is_null() {
                // A failed setup or a different current context on this
                // thread must not unbind someone else's context.
                if eglGetCurrentContext() == self.context {
                    eglMakeCurrent(display, null_mut(), null_mut(), null_mut());
                }
                eglDestroyContext(display, self.context);
            }
            if !self.surface.is_null() {
                eglDestroySurface(display, self.surface);
            }
        }
    }
}

enum Target {
    Pbuffer(Egl),
    #[cfg(feature = "linux-preview")]
    Sdl(super::sdl::Sdl),
    #[cfg(feature = "linux-preview")]
    X11Worker(super::sdl::DetachedGl),
}

pub(super) struct Gl {
    pub(super) gl: glow::Context,
    target: Target,
}

impl Gl {
    pub(super) fn new(w: i32, h: i32) -> Result<Self, String> {
        let mut egl = Egl {
            display: DisplayLease::acquire()?,
            surface: null_mut(),
            context: null_mut(),
        };
        let display = egl.display.0;
        // SAFETY: EGL attrs are finite EGL_NONE-terminated scalar lists;
        // all pointers point to writable stack variables or owned handles.
        unsafe {
            if eglBindAPI(0x30a2) == 0 {
                return Err("EGL cannot bind desktop GL".into());
            }
            // pbuffer, OpenGL, RGBA8888.
            let attrs = [
                0x3033, 1, 0x3040, 8, 0x3024, 8, 0x3023, 8, 0x3022, 8, 0x3021, 8, 0x3038,
            ];
            let mut config = null_mut();
            let mut n = 0;
            if eglChooseConfig(display, attrs.as_ptr(), &raw mut config, 1, &raw mut n) == 0
                || n != 1
            {
                return Err("EGL has no RGBA pbuffer config".into());
            }
            egl.surface =
                eglCreatePbufferSurface(display, config, [0x3057, w, 0x3056, h, 0x3038].as_ptr());
            egl.context = eglCreateContext(
                display,
                config,
                null_mut(),
                [0x3098, 4, 0x30fb, 3, 0x30fd, 1, 0x3038].as_ptr(),
            );
            if egl.surface.is_null()
                || egl.context.is_null()
                || eglMakeCurrent(display, egl.surface, egl.surface, egl.context) == 0
            {
                return Err("EGL could not create a current desktop GL 4.3 context".into());
            }
            let gl = glow::Context::from_loader_function(|symbol| {
                let symbol = CString::new(symbol).expect("GL symbol");
                eglGetProcAddress(symbol.as_ptr())
            });
            Ok(Self {
                gl,
                target: Target::Pbuffer(egl),
            })
        }
    }

    #[cfg(feature = "linux-preview")]
    pub(super) fn window(w: i32, h: i32) -> Result<(Self, String), String> {
        let (sdl, gl, driver) = super::sdl::Sdl::new(w, h)?;
        Ok((
            Self {
                gl,
                target: Target::Sdl(sdl),
            },
            driver,
        ))
    }

    #[cfg(feature = "linux-preview")]
    pub(super) fn x11_worker(mut checkout: super::sdl::DetachedGl) -> Result<Self, String> {
        let gl = checkout.bind()?;
        if std::env::var_os("EV_LINUX_X11_REPORT_BINDING").is_some() {
            // Queries only this thread's already bound context.
            let (egl, renderer) = unsafe {
                (
                    !eglGetCurrentContext().is_null(),
                    gl.get_parameter_string(glow::RENDERER),
                )
            };
            println!("X11 worker binding: egl={egl}; renderer={renderer}");
        }

        Ok(Self {
            gl,
            target: Target::X11Worker(checkout),
        })
    }

    #[cfg(feature = "linux-preview")]
    pub(super) fn swap_window(&self) -> Result<(), String> {
        match &self.target {
            Target::Sdl(sdl) => sdl.swap(),
            Target::X11Worker(checkout) => checkout.swap(),
            Target::Pbuffer(_) => Err("SDL window swap requested for EGL pbuffer".into()),
        }
    }

    #[cfg(feature = "linux-preview")]
    pub(super) fn enable_events(&mut self) -> Result<super::SdlWake, String> {
        match &mut self.target {
            Target::Sdl(sdl) => sdl.enable_events(),
            _ => Err("SDL events require the window-owning thread".into()),
        }
    }

    #[cfg(feature = "linux-preview")]
    pub(super) fn set_cursor(&self, cursor: super::SdlCursor) {
        if let Target::Sdl(owner) = &self.target {
            owner.set_cursor(cursor);
        }
    }

    #[cfg(feature = "linux-preview")]
    pub(super) fn publish_copy(&self, text: &str) -> Result<(), String> {
        match &self.target {
            Target::Sdl(sdl) => sdl.publish_copy(text),
            _ => Err("clipboard requires the window-owning thread".into()),
        }
    }

    #[cfg(feature = "linux-preview")]
    pub(super) fn event(
        &self,
        timeout_ms: i32,
        measure: bool,
    ) -> Result<Option<super::SdlStamped>, String> {
        match &self.target {
            Target::Sdl(sdl) => sdl.event(timeout_ms, measure),
            _ => Err("SDL events require the window-owning thread".into()),
        }
    }

    pub(super) fn make_current(&self) -> Result<(), String> {
        let e = match &self.target {
            Target::Pbuffer(e) => e,
            #[cfg(feature = "linux-preview")]
            Target::Sdl(sdl) => return sdl.make_current(),
            #[cfg(feature = "linux-preview")]
            Target::X11Worker(checkout) => return checkout.make_current(),
        };
        // SAFETY: this struct owns the valid handle on the context thread.
        if unsafe { eglMakeCurrent(e.display.0, e.surface, e.surface, e.context) } == 0 {
            Err("cannot restore the EGL pbuffer context".into())
        } else {
            Ok(())
        }
    }

    pub(super) fn adapter(&self) -> String {
        // SAFETY: callers make this context current before querying it.
        unsafe { self.gl.get_parameter_string(glow::RENDERER) }
    }
}

#[cfg(test)]
mod tests {
    use super::{Gl, Target, eglMakeCurrent, null_mut};
    use glow::HasContext;

    #[test]
    #[ignore = "requires an EGL surfaceless OpenGL 4.3 adapter"]
    fn one_owner_can_drop_without_invalidating_a_live_second_context() {
        let a = Gl::new(4, 4).unwrap();
        let (ready, alive) = std::sync::mpsc::sync_channel(0);
        let (proceed, dropped) = std::sync::mpsc::sync_channel(0);
        let b = std::thread::spawn(move || {
            let b = Gl::new(4, 4).unwrap();
            let Target::Pbuffer(ref b_handles) = b.target else {
                panic!("expected pbuffer");
            };
            // SAFETY: b is owned and current on this thread. Release the
            // binding, but leave B's context and surface alive.
            assert_ne!(
                unsafe { eglMakeCurrent(b_handles.display.0, null_mut(), null_mut(), null_mut()) },
                0
            );
            ready.send(()).unwrap();
            dropped.recv().unwrap();
            b.make_current().unwrap();
            // SAFETY: b is current, exclusively on this thread; the
            // readback has enough storage for exactly one pixel.
            unsafe {
                b.gl.clear_color(0.0, 1.0, 0.0, 1.0);
                b.gl.clear(glow::COLOR_BUFFER_BIT);
                let mut pixel = [0u8; 4];
                b.gl.read_pixels(
                    0,
                    0,
                    1,
                    1,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelPackData::Slice(Some(&mut pixel)),
                );
                assert_eq!(pixel, [0, 255, 0, 255]);
            }
        });
        alive.recv().unwrap();
        drop(a);
        proceed.send(()).unwrap();
        b.join().unwrap();
    }

    #[test]
    #[ignore = "requires an EGL surfaceless OpenGL 4.3 adapter"]
    fn dropping_noncurrent_context_does_not_unbind_current_context() {
        let a = Gl::new(4, 4).unwrap();
        let b = Gl::new(4, 4).unwrap();
        drop(a);
        assert_ne!(b.adapter(), "");
        assert!(b.make_current().is_ok());
    }
}
