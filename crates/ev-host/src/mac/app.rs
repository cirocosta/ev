//! The run loop and the single door into the handler.
//!
//! Contract: everything that reaches the handler goes through [`post`].
//! When no callback is running, the item runs at once. When one is (so
//! `AppKit` called back from inside a host call), the item waits in a
//! queue and runs after the current callback returns, in order. Callers
//! of `post` must not hold a borrow of the handler or the host.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
    NSApplicationTerminateReply, NSEvent, NSEventModifierFlags, NSEventType, NSMenuItem,
};
use objc2_foundation::{NSArray, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSURL};

use super::host::MacHost;
use super::menu;
use super::wake;
use crate::{Command, Event, Handler, WindowId};

/// Something for the handler to see.
pub(super) enum Queued {
    Start,
    Event(WindowId, Event),
    Command(Command),
    Wake,
}

/// The handler, the host state it drives, and the re-entrancy queue.
struct Core {
    handler: RefCell<Box<dyn Handler>>,
    host: RefCell<MacHost>,
    busy: Cell<bool>,
    queue: RefCell<VecDeque<Queued>>,
    wake_pending: Arc<AtomicBool>,
}

thread_local! {
    // main thread only: `run` installs it and removes it on the way out.
    static CORE: RefCell<Option<Rc<Core>>> = const { RefCell::new(None) };
}

/// Hands an item to the handler, now or after the running callback.
pub(super) fn post(item: Queued) {
    // clone the Rc so no thread-local borrow is held while the handler runs.
    let core = CORE.with(|core| core.borrow().clone());
    if let Some(core) = core {
        core.post(item);
    }
}

/// The main-queue half of `Waker::wake`.
pub(super) fn deliver_wake() {
    post(Queued::Wake);
}

impl Core {
    fn post(&self, item: Queued) {
        if self.busy.get() {
            self.queue.borrow_mut().push_back(item);
            return;
        }
        self.busy.set(true);
        self.run(item);
        // pop in its own statement: the guard must not live across `run`.
        loop {
            let next = self.queue.borrow_mut().pop_front();
            let Some(next) = next else { break };
            self.run(next);
        }
        self.busy.set(false);
    }

    fn run(&self, item: Queued) {
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            let mut handler = self.handler.borrow_mut();
            let mut host = self.host.borrow_mut();
            let host: &mut MacHost = &mut host;
            match item {
                Queued::Start => handler.start(host),
                Queued::Event(window, event) => {
                    // a frame or resize can arrive after the window closed.
                    if host.windows.contains_key(&window) {
                        handler.event(host, window, event);
                    }
                }
                Queued::Command(command) => {
                    if let Command::Timer(token) = command {
                        host.timers.remove(&token);
                    }
                    handler.command(host, command);
                }
                Queued::Wake => {
                    // clear first: a wake during the callback must run again.
                    self.wake_pending.store(false, Ordering::Release);
                    handler.wake(host);
                }
            }
        }));
        if let Err(payload) = outcome {
            report_panic(payload.as_ref());
            std::process::abort();
        }
    }
}

/// A panic must not unwind into `AppKit`'s Objective-C frames, so the
/// process ends here with a message that says why.
fn report_panic(payload: &dyn Any) {
    let what = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("(non-string payload)");
    eprintln!("ev-host: the handler panicked ({what}); aborting rather than unwind through AppKit");
}

/// Runs the application until the handler calls `Host::quit`. Returns
/// immediately, with a message on stderr, if called off the main thread.
pub fn run(handler: impl Handler + 'static) {
    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("ev-host: run must be called on the main thread");
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    let delegate = AppDelegate::new(mtm);
    let (waker, wake_pending) = wake::waker();
    let core = Rc::new(Core {
        handler: RefCell::new(Box::new(handler)),
        host: RefCell::new(MacHost::new(mtm, delegate.clone(), waker)),
        busy: Cell::new(false),
        queue: RefCell::new(VecDeque::new()),
        wake_pending,
    });
    CORE.with(|slot| *slot.borrow_mut() = Some(core));
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
    // drop the handler and its windows before the delegate goes.
    let core = CORE.with(|slot| slot.borrow_mut().take());
    drop(core);
}

/// Ends `NSApplication::run`. `stop:` only takes effect after an event, so
/// an application-defined event follows it to make the loop notice.
pub(super) fn stop(mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    app.stop(None);
    if let Some(wakeup) = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::ApplicationDefined,
        NSPoint::new(0.0, 0.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        0,
        0,
    ) {
        app.postEvent_atStart(&wakeup, true);
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and the class has
    // no ivars and no Drop.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "EvHostAppDelegate"]
    pub(super) struct AppDelegate;

    // SAFETY: NSObjectProtocol has no safety requirements.
    unsafe impl NSObjectProtocol for AppDelegate {}

    // SAFETY: the signatures below match the NSApplicationDelegate ones.
    unsafe impl NSApplicationDelegate for AppDelegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _notification: &NSNotification) {
            menu::install(self.mtm(), self, &[]);
            post(Queued::Start);
            // an unbundled binary starts behind other apps without this.
            #[allow(deprecated)]
            NSApplication::sharedApplication(self.mtm()).activateIgnoringOtherApps(true);
        }

        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, _app: &NSApplication) -> NSApplicationTerminateReply {
            // the handler decides; it ends the loop with `Host::quit`.
            post(Queued::Command(Command::QuitRequested));
            NSApplicationTerminateReply::TerminateCancel
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn terminate_after_last_window(&self, _app: &NSApplication) -> bool {
            false
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn should_handle_reopen(&self, _app: &NSApplication, visible: bool) -> bool {
            if !visible {
                post(Queued::Command(Command::Reopen));
            }
            true
        }

        #[unsafe(method(application:openURLs:))]
        fn open_urls(&self, _app: &NSApplication, urls: &NSArray<NSURL>) {
            let urls = urls
                .iter()
                .filter_map(|url| url.absoluteString())
                .map(|s| s.to_string())
                .collect();
            post(Queued::Command(Command::OpenUrls(urls)));
        }
    }

    impl AppDelegate {
        // the action of every menu item the host builds; the tag carries
        // the handler's command id.
        #[unsafe(method(menuItemChosen:))]
        fn menu_item_chosen(&self, item: &NSMenuItem) {
            if let Ok(id) = u32::try_from(item.tag()) {
                post(Queued::Command(Command::Menu(id)));
            }
        }
    }
);

impl AppDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's `init` has this signature.
        unsafe { msg_send![super(this), init] }
    }

    /// The selector menu items send.
    pub(super) fn action() -> objc2::runtime::Sel {
        sel!(menuItemChosen:)
    }
}
