//! Microphone and Accessibility access, requested when dictation is turned on.
#![allow(unsafe_code)]

use crate::{menu_bar, status::Status, sys};
use std::{thread, time::Duration};

const MICROPHONE_DENIED: &str =
    "microphone access denied; allow ev in System Settings > Privacy & Security > Microphone";
const ACCESSIBILITY_NEEDED: &str =
    "allow ev in System Settings > Privacy & Security > Accessibility";

/// Prompts on the first enable; reports a denial in the menu bar.
pub fn request_microphone() {
    use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
    // SAFETY: reads a framework constant, which is always set on macOS.
    let Some(audio) = (unsafe { AVMediaTypeAudio }) else {
        return;
    };
    // SAFETY: a class method taking a valid media type.
    match unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) } {
        AVAuthorizationStatus::Authorized => {}
        AVAuthorizationStatus::NotDetermined => {
            let on_answer = block2::RcBlock::new(|granted: objc2::runtime::Bool| {
                if !granted.as_bool() {
                    menu_bar::show(Status::Error(MICROPHONE_DENIED.into()));
                }
            });
            // SAFETY: AVFoundation copies the block and calls it once.
            unsafe {
                AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &on_answer);
            };
        }
        _ => menu_bar::show(Status::Error(MICROPHONE_DENIED.into())),
    }
}

/// Prompts once, then runs `granted` on the main thread as soon as the
/// process is trusted, without a relaunch.
pub fn when_accessibility_trusted(granted: impl FnOnce() + Send + 'static) {
    if sys::accessibility_trusted(true) {
        granted();
        return;
    }
    menu_bar::show(Status::Error(ACCESSIBILITY_NEEDED.into()));
    thread::spawn(move || {
        while !sys::accessibility_trusted(false) {
            thread::sleep(Duration::from_secs(1));
        }
        dispatch2::DispatchQueue::main().exec_async(granted);
    });
}
