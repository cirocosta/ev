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
    #[cfg(feature = "linux-sdl")]
    fn eglGetCurrentContext() -> Handle;
    fn eglGetProcAddress(name: *const c_char) -> *const c_void;
}

struct Egl {
    display: Handle,
    context: Handle,
    surface: Handle,
}

impl Drop for Egl {
    fn drop(&mut self) {
        // SAFETY: owned EGL handles are destroyed once, on the owning thread.
        unsafe {
            eglMakeCurrent(self.display, null_mut(), null_mut(), null_mut());
            if !self.context.is_null() {
                eglDestroyContext(self.display, self.context);
            }
            if !self.surface.is_null() {
                eglDestroySurface(self.display, self.surface);
            }
            eglTerminate(self.display);
        }
    }
}

enum Target {
    Pbuffer(Egl),
    #[cfg(feature = "linux-sdl")]
    Sdl(super::sdl::Sdl),
    #[cfg(feature = "linux-sdl")]
    X11Worker(super::sdl::DetachedGl),
}

pub(super) struct Gl {
    pub(super) gl: glow::Context,
    target: Target,
}

impl Gl {
    pub(super) fn new(w: i32, h: i32) -> Result<Self, String> {
        // SAFETY: EGL attrs are finite EGL_NONE-terminated scalar lists;
        // all pointers point to writable stack variables or owned handles.
        unsafe {
            let display = eglGetPlatformDisplay(0x31dd, null_mut(), std::ptr::null());
            if display.is_null() || eglInitialize(display, null_mut(), null_mut()) == 0 {
                return Err("cannot initialize EGL surfaceless display".into());
            }
            let mut egl = Egl {
                display,
                surface: null_mut(),
                context: null_mut(),
            };
            if eglBindAPI(0x30a2) == 0 {
                return Err("EGL cannot bind desktop GL".into());
            }
            // pbuffer, OpenGL, RGBA8888.
            let attrs = [
                0x3033, 1, 0x3040, 8, 0x3024, 8, 0x3023, 8, 0x3022, 8, 0x3021, 8, 0x3038,
            ];
            let mut config = null_mut();
            let mut n = 0;
            if eglChooseConfig(display, attrs.as_ptr(), &mut config, 1, &mut n) == 0 || n != 1 {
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

    #[cfg(feature = "linux-sdl")]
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

    #[cfg(feature = "linux-sdl")]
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

    #[cfg(feature = "linux-sdl")]
    pub(super) fn swap_window(&self) -> Result<(), String> {
        match &self.target {
            Target::Sdl(sdl) => sdl.swap(),
            Target::X11Worker(checkout) => checkout.swap(),
            Target::Pbuffer(_) => Err("SDL window swap requested for EGL pbuffer".into()),
        }
    }

    #[cfg(feature = "linux-sdl")]
    pub(super) fn enable_events(&mut self) -> Result<super::SdlWake, String> {
        match &mut self.target {
            Target::Sdl(sdl) => sdl.enable_events(),
            _ => Err("SDL events require the window-owning thread".into()),
        }
    }

    #[cfg(feature = "linux-sdl")]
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
            #[cfg(feature = "linux-sdl")]
            Target::Sdl(sdl) => return sdl.make_current(),
            #[cfg(feature = "linux-sdl")]
            Target::X11Worker(checkout) => return checkout.make_current(),
        };
        // SAFETY: this struct owns the valid handle on the context thread.
        if unsafe { eglMakeCurrent(e.display, e.surface, e.surface, e.context) } == 0 {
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
