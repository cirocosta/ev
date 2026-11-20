//! The run loop and the single door into the handler.
//!
//! Contract: everything that reaches the handler goes through [`post`].
//! When no callback is running, the item runs at once. When one is (so
//! `AppKit` called back from inside a host call), the item waits in a
//! queue and runs after the current callback returns, in order. Nothing
//! runs before `Handler::start`; what arrives earlier waits for it. Callers
//! of `post` must not hold a borrow of the handler or the host.
//!
//! Quit: `applicationShouldTerminate:` answers "later" and the host
//! replies once the handler has decided, so that a logout is cancelled
//! only when the handler really refuses.

use std::cell::{Cell, RefCell};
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

use super::guard::{die, guard, guard_or, try_appkit};
use super::host::MacHost;
use super::inbox::Inbox;
use super::input;
use super::menu;
use super::wake;
use super::window::WindowShared;
use crate::{Command, Event, Handler, WindowId};

/// Something for the handler to see.
pub(super) enum Queued {
    Start,
    Event(WindowId, Event),
    #[cfg(feature = "native-browser")]
    BrowserHidden(WindowId),
    #[cfg(feature = "native-browser")]
    BrowserReply {
        window: WindowId,
        id: crate::BrowserId,
        ticket: super::browser::Ticket,
        // a worker never owns the main-thread lease or retires its ticket.
        finish_pending: bool,
        result: Result<crate::BrowserReply, crate::BrowserError>,
    },
    FallbackFrame(WindowId, crate::FrameTime, Fallback),
    Command(Command),
    /// A timer fired; stale if the token moved since `generation`.
    Timer {
        token: u64,
        generation: u64,
    },
    Wake,
}

pub(super) enum Fallback {
    Timer,
    Wheel(u64),
}

/// Where a system request to quit stands.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Terminate {
    /// No request, or it was answered.
    Idle,
    /// `AppKit` asked and the handler has not seen `QuitRequested` yet.
    Asked,
    /// The handler saw `QuitRequested`; the answer follows its return.
    Delivered,
}

/// The delayed wheel hint belongs to one window for one handler callback.
struct WheelDispatch(Rc<WindowShared>);

impl Drop for WheelDispatch {
    fn drop(&mut self) {
        self.0.clock.end_wheel_dispatch();
    }
}

/// The handler, the host state it drives, and the re-entrancy queue.
struct Core {
    handler: RefCell<Box<dyn Handler>>,
    host: RefCell<MacHost>,
    inbox: RefCell<Inbox<Queued>>,
    wake_pending: Arc<AtomicBool>,
    terminate: Cell<Terminate>,
    /// `Host::quit` ran while a system request waited for the answer.
    quit_wanted: Cell<bool>,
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
        let is_start = matches!(item, Queued::Start);
        // offer in its own statement: the guard must not live across `run`.
        let offered = self.inbox.borrow_mut().offer(item, is_start);
        let Some(mut item) = offered else { return };
        loop {
            let was_start = matches!(item, Queued::Start);
            self.run(item);
            let next = self.inbox.borrow_mut().finished(was_start);
            match next {
                Some(next) => item = next,
                None => break,
            }
        }
        self.settle_terminate();
    }

    fn run(&self, item: Queued) {
        // the handler calls AppKit through `Host`; an exception that gets
        // out of one of those calls ends this item, is logged, and the
        // loop goes on with the next.
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            // keep cleanup outside the closure an AppKit exception can abandon.
            let _wheel = self.wheel_dispatch(&item);
            try_appkit("handler", || {
                let mut handler = self.handler.borrow_mut();
                let mut host = self.host.borrow_mut();
                let host: &mut MacHost = &mut host;
                match item {
                    Queued::Start => handler.start(host),
                    Queued::Event(window, Event::Frame(frame)) => {
                        Self::run_frame(&mut **handler, host, window, frame);
                    }
                    Queued::FallbackFrame(window, frame, fallback) => {
                        if host.windows.get(&window).is_some_and(|w| match fallback {
                            Fallback::Timer => w.shared().begin_fallback(),
                            Fallback::Wheel(ticket) => w.shared().begin_wheel_fallback(ticket),
                        }) {
                            Self::run_frame(&mut **handler, host, window, frame);
                        }
                    }
                    Queued::Event(window, event) => {
                        // a frame or resize can arrive after the window closed.
                        if host.windows.contains_key(&window) {
                            handler.event(host, window, event);
                        }
                    }
                    #[cfg(feature = "native-browser")]
                    Queued::BrowserHidden(window) => {
                        if let Some(window) = host.windows.get(&window) {
                            window.suspend_browsers();
                        }
                    }
                    #[cfg(feature = "native-browser")]
                    Queued::BrowserReply {
                        window,
                        id,
                        ticket,
                        finish_pending,
                        result,
                    } => {
                        if let Some(visible) = host.windows.get(&window).and_then(|window| {
                            window.browser_reply_visible(id, ticket, finish_pending)
                        }) {
                            let result = if visible {
                                result
                            } else {
                                Err(crate::BrowserError::OutcomeUnknown)
                            };
                            let kind = crate::BrowserEventKind::Reply {
                                request: ticket.request,
                                result,
                            };
                            handler.event(
                                host,
                                window,
                                Event::Browser(crate::BrowserEvent { id, kind }),
                            );
                        }
                    }
                    Queued::Command(command) => {
                        if command == Command::QuitRequested {
                            self.terminate.set(Terminate::Delivered);
                        }
                        handler.command(host, command);
                    }
                    Queued::Timer { token, generation } => {
                        if host.timers.fire(token, generation) {
                            handler.command(host, Command::Timer(token));
                        }
                    }
                    Queued::Wake => {
                        // swap, not store: the acquire half makes what the
                        // waking thread wrote before its wake visible to the
                        // handler, and a wake during the callback runs again.
                        self.wake_pending.swap(false, Ordering::AcqRel);
                        handler.wake(host);
                    }
                }
            })
        }));
        if let Err(payload) = outcome {
            die(payload.as_ref());
        }
    }

    fn wheel_dispatch(&self, item: &Queued) -> Option<WheelDispatch> {
        let Queued::Event(window, Event::Scroll(scroll)) = item else {
            return None;
        };
        let host = self.host.borrow();
        let shared = host.windows.get(window)?.shared();
        shared.clock.begin_wheel_dispatch(scroll);
        Some(WheelDispatch(Rc::clone(shared)))
    }

    /// Delivers a frame between the window's `begin_frame` and
    /// `end_frame`, which decide whether it is still wanted and keep the
    /// clock's state.
    fn run_frame(
        handler: &mut dyn Handler,
        host: &mut MacHost,
        window: WindowId,
        mut frame: crate::FrameTime,
    ) {
        let Some(shared) = host.windows.get(&window).map(|w| Rc::clone(w.shared())) else {
            return;
        };
        // the frame may have waited in the queue: stamp it on delivery.
        frame.now = super::host::media_time(objc2_quartz_core::CACurrentMediaTime());
        // an immediate or resize frame carries an estimate made when it was
        // queued, and the queue may have held it past that refresh
        if frame.kind != crate::FrameKind::Clock {
            frame.target = super::clock::refresh_after(frame.now, frame.target, frame.interval);
        }
        if !shared.begin_frame(frame) {
            return;
        }
        handler.event(host, window, Event::Frame(frame));
        // the handler may have closed the window.
        if host.windows.contains_key(&window) {
            shared.end_frame();
        }
    }

    /// Answers the system's quit request once the handler has seen it:
    /// yes if the handler called `Host::quit`, else no.
    fn settle_terminate(&self) {
        if self.terminate.get() != Terminate::Delivered {
            return;
        }
        self.terminate.set(Terminate::Idle);
        let quit = self.quit_wanted.replace(false);
        if let Some(mtm) = MainThreadMarker::new() {
            NSApplication::sharedApplication(mtm).replyToApplicationShouldTerminate(quit);
        }
    }
}

/// The system asks to quit: have the handler decide, and answer later.
/// Without a handler (before `run` or after it) there is nothing to ask.
fn request_terminate() -> NSApplicationTerminateReply {
    let core = CORE.with(|core| core.borrow().clone());
    let Some(core) = core else {
        return NSApplicationTerminateReply::TerminateNow;
    };
    core.terminate.set(Terminate::Asked);
    core.post(Queued::Command(Command::QuitRequested));
    NSApplicationTerminateReply::TerminateLater
}

/// `Host::quit`: end the run loop, or, when the system asked to quit,
/// tell the system yes after the callback returns.
pub(super) fn quit(mtm: MainThreadMarker) {
    let core = CORE.with(|core| core.borrow().clone());
    if let Some(core) = core
        && core.terminate.get() != Terminate::Idle
    {
        core.quit_wanted.set(true);
        return;
    }
    stop(mtm);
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
        inbox: RefCell::new(Inbox::new()),
        wake_pending,
        terminate: Cell::new(Terminate::Idle),
        quit_wanted: Cell::new(false),
    });
    CORE.with(|slot| *slot.borrow_mut() = Some(core));
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    // AppKit drops key-ups of command combinations; the monitor sees them.
    let _key_up_monitor = input::install_key_up_monitor();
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
            guard(|| {
                menu::install(self.mtm(), self, &[]);
                post(Queued::Start);
                // an unbundled binary starts behind other apps without this.
                #[allow(deprecated)]
                NSApplication::sharedApplication(self.mtm()).activateIgnoringOtherApps(true);
            });
        }

        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, _app: &NSApplication) -> NSApplicationTerminateReply {
            // "later": cancelling would also cancel a logout when the
            // handler then quits. The host replies when the handler decided.
            guard_or(|| NSApplicationTerminateReply::TerminateNow, request_terminate)
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn terminate_after_last_window(&self, _app: &NSApplication) -> bool {
            guard(|| false)
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn should_handle_reopen(&self, _app: &NSApplication, visible: bool) -> bool {
            guard(|| {
                if !visible {
                    post(Queued::Command(Command::Reopen));
                }
                true
            })
        }

        #[unsafe(method(application:openURLs:))]
        fn open_urls(&self, _app: &NSApplication, urls: &NSArray<NSURL>) {
            guard(|| {
                let urls = urls
                    .iter()
                    .filter_map(|url| url.absoluteString())
                    .map(|s| s.to_string())
                    .collect();
                // a launch by URL calls this before `applicationDidFinishLaunching`:
                // the inbox holds it until `start` has run.
                post(Queued::Command(Command::OpenUrls(urls)));
            });
        }
    }

    impl AppDelegate {
        // the action of every menu item the host builds; the tag carries
        // the handler's command id.
        #[unsafe(method(menuItemChosen:))]
        fn menu_item_chosen(&self, item: &NSMenuItem) {
            guard(|| {
                if let Ok(id) = u32::try_from(item.tag()) {
                    post(Queued::Command(Command::Menu(id)));
                }
            });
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
