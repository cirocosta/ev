//! System Sound Services: the system sound server plays each cue at the
//! user's alert volume on the sound-effects device. The viewer holds no
//! audio output open, so an idle viewer costs nothing.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::path::Path;

type Url = *const c_void;

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioServicesCreateSystemSoundID(url: Url, id: *mut u32) -> i32;
    fn AudioServicesDisposeSystemSoundID(id: u32) -> i32;
    fn AudioServicesPlaySystemSound(id: u32);
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFURLCreateFromFileSystemRepresentation(
        allocator: *const c_void,
        path: *const u8,
        length: isize,
        directory: u8,
    ) -> Url;
    fn CFRelease(object: *const c_void);
}

/// One registered system sound per cue file.
pub(super) struct Sound(u32);

impl Sound {
    pub(super) fn new(path: &Path) -> Result<Self, String> {
        use std::os::unix::ffi::OsStrExt;
        let bytes = path.as_os_str().as_bytes();
        let length = isize::try_from(bytes.len()).map_err(|_| "sound path too long")?;
        // safety: the bytes outlive the call, which copies them into the url.
        let url = unsafe {
            CFURLCreateFromFileSystemRepresentation(std::ptr::null(), bytes.as_ptr(), length, 0)
        };
        if url.is_null() {
            return Err(format!("cannot make a url for {}", path.display()));
        }
        let mut id = 0;
        // safety: url is a valid CFURL and id points to writable storage.
        let status = unsafe { AudioServicesCreateSystemSoundID(url, &raw mut id) };
        // safety: url came from a Create function and is released once.
        unsafe { CFRelease(url) };
        if status != 0 {
            return Err(format!(
                "cannot register {} (status {status})",
                path.display()
            ));
        }
        Ok(Self(id))
    }

    /// Returns at once; the system sound server plays the cue.
    pub(super) fn play(&self) {
        // safety: the id was registered and is disposed only on drop.
        unsafe { AudioServicesPlaySystemSound(self.0) }
    }
}

impl Drop for Sound {
    fn drop(&mut self) {
        // safety: the id was registered by new and is disposed once.
        unsafe { AudioServicesDisposeSystemSoundID(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_file_is_an_error_not_a_silent_id() {
        assert!(Sound::new(Path::new("/nonexistent/ev-view/none.wav")).is_err());
    }
}
