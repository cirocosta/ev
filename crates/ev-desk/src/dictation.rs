//! native dictation presentation, independent of the viewer's window.

#[cfg(target_os = "macos")]
use objc2::MainThreadMarker;
#[cfg(target_os = "macos")]
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSWorkspace};

/// The process's dictation service, explicitly owned by the ordinary viewer.
pub struct Host {
    started: bool,
    applied: Option<bool>,
    backend: Backend,
}

enum Backend {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Native,
    #[cfg(feature = "probe")]
    Probe(std::sync::Arc<std::sync::Mutex<Vec<bool>>>),
}

impl Host {
    #[cfg(target_os = "macos")]
    pub(crate) fn native() -> Self {
        Self {
            started: false,
            applied: None,
            backend: Backend::Native,
        }
    }

    /// A per-window effect recorder that never accesses native services.
    #[cfg(feature = "probe")]
    pub fn probe(effects: std::sync::Arc<std::sync::Mutex<Vec<bool>>>) -> Self {
        Self {
            started: false,
            applied: None,
            backend: Backend::Probe(effects),
        }
    }

    pub(crate) fn start(&mut self) {
        if self.started {
            return;
        }
        #[cfg(target_os = "macos")]
        if matches!(&self.backend, Backend::Native) {
            ev_dictation::install(MainThreadMarker::new().expect("viewer main thread"));
        }
        self.started = true;
    }

    pub(crate) fn apply(&mut self, enabled: bool) {
        if !self.started || self.applied == Some(enabled) {
            return;
        }
        match &self.backend {
            Backend::Native => {
                #[cfg(target_os = "macos")]
                ev_dictation::set_enabled(enabled);
            }
            #[cfg(feature = "probe")]
            Backend::Probe(effects) => effects.lock().expect("dictation probe").push(enabled),
        }
        self.applied = Some(enabled);
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn native_menu(&self) -> bool {
        matches!(self.backend, Backend::Native)
    }

    pub(crate) fn resident(&self) -> bool {
        self.started
    }

    pub(crate) fn stop(&mut self) {
        self.apply(false);
        self.started = false;
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop();
    }
}

/// a synthetic preview must not activate the ordinary viewer or its services.
/// `capture` names a directory for PNGs of the overlay's own states.
#[cfg(target_os = "macos")]
pub(crate) fn preview(capture: Option<&str>) -> u8 {
    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("ev-view: dictation preview needs the main thread");
        return 1;
    };
    let focused = || {
        NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .map(|app| app.processIdentifier())
    };
    let before = focused();
    let app = NSApplication::sharedApplication(mtm);
    if !app.setActivationPolicy(NSApplicationActivationPolicy::Accessory) {
        eprintln!("ev-view: cannot start the dictation preview without activation");
        return 1;
    }
    ev_dictation::install(mtm);
    ev_dictation::preview(capture.map(std::path::PathBuf::from));
    assert_eq!(before, focused(), "preview bootstrap must preserve focus");
    dispatch2::DispatchQueue::main().exec_async(move || {
        assert_eq!(before, focused(), "preview launch must preserve focus");
    });
    app.run();
    0
}
