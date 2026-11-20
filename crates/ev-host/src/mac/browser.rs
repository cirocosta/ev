//! `AppKit` hosts the `WebKit` viewport as a sibling of the layer-hosting `EvView`.

mod action;
mod input;
mod lease;
mod navigation;
mod snapshot;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ptr;
use std::rc::Rc;

use block2::DynBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSEvent, NSMenu, NSView, NSWindow};
use objc2_foundation::{
    NSArray, NSError, NSObject, NSObjectProtocol, NSOperatingSystemVersion, NSPoint, NSProcessInfo,
    NSRect, NSSize, NSString, NSURL,
};
use objc2_web_kit::{
    WKFrameInfo, WKMediaCaptureType, WKNavigation, WKNavigationAction, WKNavigationActionPolicy,
    WKNavigationDelegate, WKNavigationResponse, WKNavigationResponsePolicy, WKNavigationType,
    WKOpenPanelParameters, WKPermissionDecision, WKSecurityOrigin, WKUIDelegate, WKWebView,
    WKWebViewConfiguration, WKWebsiteDataStore, WKWindowFeatures,
};

use super::app::{Queued, post};
use super::guard::guard;
use super::view::EvView;
use crate::{
    BROWSER_BLANK_URL, BrowserCommand, BrowserError, BrowserEvent, BrowserEventKind, BrowserId,
    BrowserPlacement, Event, Rect, WindowId,
};

use self::action::Action;
use self::input::Monitor;
pub(super) use self::input::{focused_from_canvas, restore_canvas};
use self::lease::{Lease, Ticket};
pub(super) use self::navigation::Mode;
use self::navigation::{Move, show_location};

const REVIEW_HTML: &str = include_str!("../../fixtures/browser-review.html");

pub(crate) fn available() -> bool {
    NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(NSOperatingSystemVersion {
        majorVersion: 15,
        minorVersion: 6,
        patchVersion: 0,
    })
}

define_class!(
    // SAFETY: this class uses the designated NSView initializer and does
    // not override any of its layout or ownership rules.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "EvBrowserRoot"]
    #[ivars = Retained<EvView>]
    pub(super) struct BrowserRoot;

    impl BrowserRoot {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }
    }
);

impl BrowserRoot {
    fn install(window: &NSWindow, canvas: &EvView) -> Retained<Self> {
        let retained = canvas.retain();
        let this = Self::alloc(canvas.mtm()).set_ivars(retained);
        // SAFETY: the frame is the current content view's local bounds.
        let root: Retained<Self> =
            unsafe { msg_send![super(this), initWithFrame: canvas.bounds()] };
        root.setClipsToBounds(true);
        window.setContentView(Some(&root));
        canvas.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        canvas.setFrame(root.bounds());
        root.addSubview(canvas);
        canvas.sync_layer();
        window.makeFirstResponder(Some(canvas));
        root
    }

    pub(super) fn canvas(&self) -> Retained<EvView> {
        self.ivars().clone()
    }
}

define_class!(
    // SAFETY: uses the designated WKWebView initializer. Does not expose
    // WebKit's download or external application menu.
    #[unsafe(super(WKWebView, NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "EvNativeBrowserView"]
    #[ivars = Rc<State>]
    struct BrowserView;

    impl BrowserView {
        #[unsafe(method_id(menuForEvent:))]
        fn menu_for_event(&self, _event: &NSEvent) -> Option<Retained<NSMenu>> {
            None
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            guard(|| {
                if self.ivars().lease.borrow().permitted() {
                    return false;
                }
                // SAFETY: forwards the WKWebView selector with its own signature.
                unsafe { msg_send![super(self), acceptsFirstResponder] }
            })
        }

        #[unsafe(method(isAccessibilityHidden))]
        fn accessibility_hidden(&self) -> bool {
            guard(|| self.ivars().lease.borrow().permitted())
        }

        #[unsafe(method_id(accessibilityChildren))]
        fn accessibility_children(&self) -> Option<Retained<NSArray<AnyObject>>> {
            guard(|| {
                if self.ivars().lease.borrow().permitted() {
                    return None;
                }
                // SAFETY: forwards the documented accessibility selector.
                unsafe { msg_send![super(self), accessibilityChildren] }
            })
        }
    }
);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Loading,
    Ready,
    Failed,
    Closed,
}

struct State {
    window: WindowId,
    id: BrowserId,
    mode: Mode,
    phase: Cell<Phase>,
    initial: Cell<bool>,
    lease: RefCell<Lease>,
    navigation: RefCell<Option<Retained<WKNavigation>>>,
}

impl State {
    fn notify(&self, kind: BrowserEventKind) {
        post(Queued::Event(
            self.window,
            Event::Browser(BrowserEvent { id: self.id, kind }),
        ));
    }

    fn notify_reply(&self, ticket: Ticket, result: Result<crate::BrowserReply, BrowserError>) {
        post(Queued::BrowserReply {
            window: self.window,
            id: self.id,
            document: ticket.document,
            visibility: ticket.visibility,
            request: ticket.request,
            result,
        });
    }

    fn suspend(&self) {
        let ticket = self.lease.borrow_mut().suspend();
        if let Some(ticket) = ticket {
            self.notify_reply(ticket, Err(BrowserError::OutcomeUnknown));
        }
    }

    fn failed(&self, kind: BrowserEventKind) {
        if !matches!(self.phase.get(), Phase::Closed | Phase::Failed) {
            self.phase.set(Phase::Failed);
            self.navigation.borrow_mut().take();
            self.lease.borrow_mut().revoke();
            self.notify(kind);
        }
    }

    fn matches_navigation(&self, event: Option<&WKNavigation>) -> bool {
        if self.mode == Mode::Review {
            // the fixture permits only its one bundled document load.
            return true;
        }
        match (self.navigation.borrow().as_deref(), event) {
            (Some(current), Some(event)) => ptr::eq(current, event),
            (None, None) => true,
            _ => false,
        }
    }

    fn load_failed(&self, web: &WKWebView, nav: Option<&WKNavigation>) {
        if self.phase.get() == Phase::Loading && self.matches_navigation(nav) {
            self.failed(BrowserEventKind::Failed);
            show_location(self, web, false);
        }
    }
}

define_class!(
    // SAFETY: a retained delegate with main-thread state. Selector
    // signatures below match the WebKit protocols.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "EvNativeBrowserDelegate"]
    #[ivars = Rc<State>]
    struct Delegate;

    // SAFETY: NSObjectProtocol has no safety requirements.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: all selectors match the corresponding public WK methods.
    unsafe impl WKNavigationDelegate for Delegate {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide_navigation(
            &self,
            _view: &WKWebView,
            action: &WKNavigationAction,
            decide: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            guard(|| {
                let state = self.ivars();
                if state.mode == Mode::Private {
                    decide.call((if navigation::private_action(action) {
                        WKNavigationActionPolicy::Allow
                    } else {
                        WKNavigationActionPolicy::Cancel
                    },));
                    return;
                }
                // SAFETY: WebKit owns the live action, request, and frame
                // throughout this callback.
                let initial = unsafe {
                    state.initial.get()
                        && state.phase.get() == Phase::Loading
                        && action.navigationType() == WKNavigationType::Other
                        && action.targetFrame().is_some_and(|frame| frame.isMainFrame())
                        && action.request().URL().and_then(|url| url.absoluteString())
                            .is_some_and(|url| url == NSString::from_str(BROWSER_BLANK_URL))
                };
                if initial {
                    state.initial.set(false);
                }
                decide.call((if initial {
                    WKNavigationActionPolicy::Allow
                } else {
                    WKNavigationActionPolicy::Cancel
                },));
            });
        }

        #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
        fn decide_response(
            &self,
            _view: &WKWebView,
            response: &WKNavigationResponse,
            decide: &DynBlock<dyn Fn(WKNavigationResponsePolicy)>,
        ) {
            guard(|| {
                let allowed = if self.ivars().mode == Mode::Private {
                    navigation::private_response(response)
                } else {
                    // SAFETY: WebKit lends a live navigation response.
                    unsafe {
                        response.response().URL().and_then(|url| url.absoluteString())
                            .is_some_and(|url| url == NSString::from_str(BROWSER_BLANK_URL))
                    }
                };
                decide.call((if allowed {
                    WKNavigationResponsePolicy::Allow
                } else {
                    WKNavigationResponsePolicy::Cancel
                },));
            });
        }

        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        fn started(&self, view: &WKWebView, navigation: Option<&WKNavigation>) {
            guard(|| {
                let state = self.ivars();
                if state.phase.get() == Phase::Closed {
                    return;
                }
                *state.navigation.borrow_mut() = navigation.map(Message::retain);
                state.phase.set(Phase::Loading);
                show_location(state, view, true);
            });
        }

        #[unsafe(method(webView:didCommitNavigation:))]
        fn committed(&self, view: &WKWebView, navigation: Option<&WKNavigation>) {
            guard(|| {
                let state = self.ivars();
                if state.phase.get() == Phase::Loading && state.matches_navigation(navigation) {
                    show_location(state, view, true);
                }
            });
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        fn finished(&self, view: &WKWebView, navigation: Option<&WKNavigation>) {
            guard(|| {
                let state = self.ivars();
                if state.phase.get() == Phase::Loading
                    && state.matches_navigation(navigation)
                    && (state.mode == Mode::Private || !state.initial.get())
                {
                    state.phase.set(Phase::Ready);
                    state.navigation.borrow_mut().take();
                    state.notify(BrowserEventKind::Ready);
                    show_location(state, view, false);
                }
            });
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn provisional_failed(
            &self,
            view: &WKWebView,
            navigation: Option<&WKNavigation>,
            _error: &NSError,
        ) {
            guard(|| self.ivars().load_failed(view, navigation));
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn navigation_failed(
            &self,
            view: &WKWebView,
            navigation: Option<&WKNavigation>,
            _error: &NSError,
        ) {
            guard(|| self.ivars().load_failed(view, navigation));
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn content_terminated(&self, _view: &WKWebView) {
            guard(|| self.ivars().failed(BrowserEventKind::ContentTerminated));
        }
    }

    // SAFETY: the popup selector has the WKUIDelegate signature.
    unsafe impl WKUIDelegate for Delegate {
        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn create_window(
            &self,
            _view: &WKWebView,
            _configuration: &WKWebViewConfiguration,
            _action: &WKNavigationAction,
            _features: &WKWindowFeatures,
        ) -> Option<Retained<WKWebView>> {
            None
        }

        #[unsafe(method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:))]
        fn deny_capture(
            &self,
            _view: &WKWebView,
            _origin: &WKSecurityOrigin,
            _frame: &WKFrameInfo,
            _kind: WKMediaCaptureType,
            decide: &DynBlock<dyn Fn(WKPermissionDecision)>,
        ) {
            guard(|| decide.call((WKPermissionDecision::Deny,)));
        }

        #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
        fn deny_file_picker(
            &self,
            _view: &WKWebView,
            _params: &WKOpenPanelParameters,
            _frame: &WKFrameInfo,
            complete: &DynBlock<dyn Fn(*mut NSArray<NSURL>)>,
        ) {
            guard(|| complete.call((ptr::null_mut(),)));
        }
    }
);

struct Tab {
    clip: Retained<NSView>,
    view: Retained<BrowserView>,
    shield: Retained<NSView>,
    state: Rc<State>,
    // WebKit keeps both delegate references weak.
    _delegate: Retained<Delegate>,
    placement: Option<Frames>,
}

impl Tab {
    fn new(mtm: MainThreadMarker, window: WindowId, id: BrowserId, mode: Mode) -> Self {
        let state = Rc::new(State {
            window,
            id,
            mode,
            phase: Cell::new(Phase::Loading),
            initial: Cell::new(true),
            lease: RefCell::new(Lease::default()),
            navigation: RefCell::new(None),
        });
        let delegate = Delegate::alloc(mtm).set_ivars(Rc::clone(&state));
        // SAFETY: NSObject's init initializes the allocated, main-thread delegate.
        let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
        let view = unsafe {
            // SAFETY: the configuration is fresh and remains live across
            // the designated initializer, which copies its data.
            let config = WKWebViewConfiguration::new(mtm);
            config.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(mtm));
            config
                .preferences()
                .setJavaScriptCanOpenWindowsAutomatically(false);
            let this = BrowserView::alloc(mtm).set_ivars(Rc::clone(&state));
            let view: Retained<BrowserView> =
                msg_send![super(this), initWithFrame: NSRect::ZERO, configuration: &*config];
            view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            view.setUIDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            view.setAllowsLinkPreview(false);
            view
        };
        let clip = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
        let shield = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
        clip.setClipsToBounds(true);
        clip.setHidden(true);
        shield.setHidden(true);
        clip.addSubview(&view);
        clip.addSubview(&shield);
        Self {
            clip,
            view,
            shield,
            state,
            _delegate: delegate,
            placement: None,
        }
    }

    fn start(&self) -> Result<(), BrowserError> {
        if self.state.mode == Mode::Private {
            return self.navigate(BROWSER_BLANK_URL);
        }
        // SAFETY: the bundled, CSP-restricted document uses no base URL.
        let nav = unsafe {
            self.view
                .loadHTMLString_baseURL(&NSString::from_str(REVIEW_HTML), None)
        };
        self.track_navigation(nav)
    }

    fn restore_canvas_focus(&self, window: &NSWindow, canvas: &EvView) -> bool {
        let focuses_browser = window
            .firstResponder()
            .and_then(|responder| responder.downcast::<NSView>().ok())
            .is_some_and(|view| view.isDescendantOf(&self.view));
        !focuses_browser || window.makeFirstResponder(Some(canvas))
    }

    fn place(&mut self, placement: Option<Frames>, window: &NSWindow, canvas: &EvView) {
        if self.placement == placement {
            return;
        }
        self.placement = placement;
        if let Some(frames) = placement {
            self.clip.setFrame(frames.clip);
            self.view.setFrame(frames.page);
            self.shield.setFrame(self.clip.bounds());
            self.clip.setHidden(false);
        } else {
            self.state.suspend();
            self.restore_canvas_focus(window, canvas);
            self.clip.setHidden(true);
        }
    }

    fn take_control(&self) {
        self.state.lease.borrow_mut().revoke();
        self.set_agent_input(false);
    }

    fn return_to_agent(&self, window: &NSWindow, canvas: &EvView) -> Result<(), BrowserError> {
        if self.state.mode != Mode::Review {
            return Err(BrowserError::OriginDenied);
        }
        self.require_ready()?;
        if !self.restore_canvas_focus(window, canvas) {
            return Err(BrowserError::Denied);
        }
        self.state.lease.borrow_mut().grant()?;
        self.set_agent_input(true);
        Ok(())
    }

    fn set_agent_input(&self, agent: bool) {
        self.shield.setHidden(!agent);
        // SAFETY: NSView implements the public NSAccessibility setter.
        let _: () = unsafe { msg_send![&*self.clip, setAccessibilityHidden: agent] };
    }

    fn require_ready(&self) -> Result<(), BrowserError> {
        if self.placement.is_none()
            || !self
                .clip
                .window()
                .is_some_and(|window| window.isVisible() && !window.isMiniaturized())
        {
            return Err(BrowserError::Hidden);
        }
        if self.state.phase.get() != Phase::Ready {
            return Err(BrowserError::Loading);
        }
        Ok(())
    }
}

impl Drop for Tab {
    fn drop(&mut self) {
        self.state.phase.set(Phase::Closed);
        self.state.lease.borrow_mut().revoke();
        // SAFETY: this is the owning tab, on the main thread. Disable
        // callbacks before stopping the load and detaching the view.
        unsafe {
            self.view.setNavigationDelegate(None);
            self.view.setUIDelegate(None);
            self.view.stopLoading();
        }
        self.clip.removeFromSuperview();
    }
}

pub(super) struct Tabs {
    root: Retained<BrowserRoot>,
    views: HashMap<BrowserId, Tab>,
    monitor: Option<Monitor>,
}

impl Tabs {
    pub(super) fn new(window: &NSWindow, canvas: &EvView) -> Self {
        Self {
            root: BrowserRoot::install(window, canvas),
            views: HashMap::new(),
            monitor: None,
        }
    }

    pub(super) fn open(
        &mut self,
        window: WindowId,
        id: BrowserId,
        mode: Mode,
    ) -> Result<(), BrowserError> {
        if let Some(tab) = self.views.get(&id) {
            return if tab.state.mode == mode {
                Ok(())
            } else {
                Err(BrowserError::OriginDenied)
            };
        }
        if self.views.len() >= crate::MAX_BROWSER_TABS {
            return Err(BrowserError::Limit);
        }
        let tab = Tab::new(self.root.mtm(), window, id, mode);
        self.root.addSubview(&tab.clip);
        tab.start()?;
        if self.views.is_empty() {
            self.monitor = Monitor::install(&self.root);
        }
        self.views.insert(id, tab);
        Ok(())
    }

    pub(super) fn close(&mut self, id: BrowserId, window: &NSWindow) -> Result<(), BrowserError> {
        let tab = self.views.remove(&id).ok_or(BrowserError::Missing)?;
        tab.restore_canvas_focus(window, self.root.ivars());
        drop(tab);
        if self.views.is_empty() {
            self.monitor.take();
        }
        Ok(())
    }

    pub(super) fn focus(&self, id: BrowserId, window: &NSWindow) -> Result<(), BrowserError> {
        let tab = self.views.get(&id).ok_or(BrowserError::Missing)?;
        if tab.state.lease.borrow().permitted() {
            return Err(BrowserError::Denied);
        }
        if tab.placement.is_none() || !window.makeFirstResponder(Some(&tab.view)) {
            return Err(BrowserError::Hidden);
        }
        Ok(())
    }

    pub(super) fn command(
        &self,
        id: BrowserId,
        command: BrowserCommand,
        window: &NSWindow,
    ) -> Result<(), BrowserError> {
        let tab = self.views.get(&id).ok_or(BrowserError::Missing)?;
        match command {
            BrowserCommand::FocusChrome => {
                if !window.makeFirstResponder(Some(self.root.ivars())) {
                    return Err(BrowserError::Denied);
                }
            }
            BrowserCommand::Navigate { url } => tab.navigate(&url)?,
            BrowserCommand::Back => tab.navigate_history(Move::Back)?,
            BrowserCommand::Forward => tab.navigate_history(Move::Forward)?,
            BrowserCommand::Reload => tab.navigate_history(Move::Reload)?,
            BrowserCommand::TakeControl => tab.take_control(),
            BrowserCommand::ReturnToAgent => tab.return_to_agent(window, self.root.ivars())?,
            BrowserCommand::Snapshot { request } => tab.run(request, &Action::Snapshot)?,
            BrowserCommand::Read { request, target } => {
                tab.run(request, &Action::Read(target))?;
            }
            BrowserCommand::Fill {
                request,
                target,
                text,
            } => {
                tab.run(request, &Action::Fill(target, text))?;
            }
            BrowserCommand::Click { request, target } => {
                tab.run(request, &Action::Click(target))?;
            }
            BrowserCommand::Wait {
                request,
                target,
                text,
                timeout_ms,
            } => {
                tab.run(request, &Action::Wait(target, text, timeout_ms))?;
            }
            BrowserCommand::Select {
                request,
                target,
                text,
            } => {
                tab.run(request, &Action::Select(target, text))?;
            }
            BrowserCommand::Scroll {
                request,
                document,
                direction,
                amount,
            } => {
                tab.run(request, &Action::Scroll(document, direction, amount))?;
            }
            BrowserCommand::Screenshot { request, document } => {
                tab.screenshot(request, document)?;
            }
            BrowserCommand::Open { .. } | BrowserCommand::Close | BrowserCommand::Focus => {
                unreachable!("the window handles browser lifecycle and focus");
            }
        }
        Ok(())
    }

    pub(super) fn reply_visible(
        &self,
        id: BrowserId,
        document: u64,
        visibility: u64,
    ) -> Option<bool> {
        let tab = self.views.get(&id)?;
        let (permitted, same_visibility) = {
            let lease = tab.state.lease.borrow();
            (
                lease.permits_document(document),
                lease.visibility_matches(visibility),
            )
        };
        permitted.then(|| same_visibility && tab.require_ready().is_ok())
    }

    pub(super) fn suspend(&self) {
        for tab in self.views.values() {
            tab.state.suspend();
        }
    }

    pub(super) fn place(&mut self, placements: &[BrowserPlacement], window: &NSWindow) {
        if self.views.is_empty() {
            return;
        }
        let bounds = self.root.bounds().size;
        for (&id, tab) in &mut self.views {
            let frame = placements
                .iter()
                .find(|placement| placement.id == id)
                .and_then(|placement| frames_in_bounds(placement.rect, placement.clip, bounds));
            tab.place(frame, window, self.root.ivars());
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Frames {
    clip: NSRect,
    page: NSRect,
}

fn frames_in_bounds(rect: Rect, clip: Rect, bounds: NSSize) -> Option<Frames> {
    let [x, y, width, height] = [rect.x, rect.y, rect.width, rect.height].map(f64::from);
    let [cx, cy, cw, ch] = [clip.x, clip.y, clip.width, clip.height].map(f64::from);
    if ![x, y, width, height, cx, cy, cw, ch]
        .into_iter()
        .all(f64::is_finite)
    {
        return None;
    }
    let (left, top) = (x.max(cx).max(0.0), y.max(cy).max(0.0));
    let (right, bottom) = (
        (x + width).min(cx + cw).min(bounds.width),
        (y + height).min(cy + ch).min(bounds.height),
    );
    (right > left && bottom > top).then(|| Frames {
        clip: NSRect::new(
            NSPoint::new(left, top),
            NSSize::new(right - left, bottom - top),
        ),
        // the clip is an ordinary, bottom-left AppKit view.
        page: NSRect::new(
            NSPoint::new(x - left, bottom - (y + height)),
            NSSize::new(width, height),
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placement_clips_the_page_without_reflowing_it() {
        let bounds = NSSize::new(80.0, 60.0);
        let rect = Rect {
            x: 40.0,
            y: -10.0,
            width: 60.0,
            height: 35.0,
        };
        let clip = Rect {
            x: 50.0,
            y: -5.0,
            width: 45.0,
            height: 20.0,
        };
        let frames = frames_in_bounds(rect, clip, bounds).unwrap();
        assert_eq!(
            frames.clip,
            NSRect::new(NSPoint::new(50.0, 0.0), NSSize::new(30.0, 15.0))
        );
        assert_eq!(
            frames.page,
            NSRect::new(NSPoint::new(-10.0, -10.0), NSSize::new(60.0, 35.0))
        );
        assert_eq!(
            frames_in_bounds(
                rect,
                Rect {
                    x: f32::NAN,
                    ..clip
                },
                bounds
            ),
            None
        );
        assert_eq!(
            frames_in_bounds(Rect { y: 60.0, ..rect }, clip, bounds),
            None
        );
    }
}
