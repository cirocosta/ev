//! native dictation presentation, independent of the viewer's window.

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSWorkspace};

/// a synthetic preview must not activate the ordinary viewer or its services.
pub(crate) fn preview() -> u8 {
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
    ev_dictation::preview();
    assert_eq!(before, focused(), "preview bootstrap must preserve focus");
    dispatch2::DispatchQueue::main().exec_async(move || {
        assert_eq!(before, focused(), "preview launch must preserve focus");
    });
    app.run();
    0
}
