//! `AppKit` hosts the `WebKit` viewport as a sibling of the layer-hosting `EvView`.

mod action;
mod input;
mod lease;
mod navigation;
mod notebook;
mod snapshot;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ptr;
use std::rc::Rc;

use block2::DynBlock;
use objc2::ffi::{
    OBJC_ASSOCIATION_RETAIN_NONATOMIC, objc_getAssociatedObject, objc_setAssociatedObject,
};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSEvent, NSMenu, NSView, NSWindow};
use objc2_foundation::{
    NSArray, NSError, NSObject, NSObjectProtocol, NSOperatingSystemVersion, NSPoint, NSProcessInfo,
    NSRect, NSSize, NSString, NSURL, NSUndoManager,
};
use objc2_web_kit::{
    WKContentWorld, WKFrameInfo, WKMediaCaptureType, WKNavigation, WKNavigationAction,
    WKNavigationActionPolicy, WKNavigationDelegate, WKNavigationResponse,
    WKNavigationResponsePolicy, WKOpenPanelParameters, WKPermissionDecision, WKSecurityOrigin,
    WKUIDelegate, WKWebView, WKWebViewConfiguration, WKWebsiteDataStore, WKWindowFeatures,
};

use super::app::{Queued, post};
use super::guard::guard;
use super::view::EvView;
use crate::{
    BROWSER_BLANK_URL, BrowserCommand, BrowserError, BrowserEvent, BrowserEventKind,
    BrowserFocusDirection, BrowserHistory, BrowserId, BrowserNotice, BrowserPlacement, Event, Rect,
    WindowId,
};

use self::action::Action;
use self::input::{Keyboard, Monitor};
pub(super) use self::input::{canvas_focused, focused_from_canvas, restore_canvas};
use self::lease::Lease;
pub(super) use self::lease::Ticket;
pub(super) use self::navigation::Mode;
use self::navigation::show_location;
use self::notebook::Page;

static UNDO_MANAGER_KEY: u8 = 0;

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
    #[ivars = BrowserRootState]
    pub(super) struct BrowserRoot;

    impl BrowserRoot {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }
    }
);

pub(super) struct BrowserRootState {
    canvas: Retained<EvView>,
    keyboard: Keyboard,
}

impl BrowserRoot {
    fn install(window: &NSWindow, canvas: &EvView) -> Retained<Self> {
        let this = Self::alloc(canvas.mtm()).set_ivars(BrowserRootState {
            canvas: canvas.retain(),
            keyboard: Keyboard::default(),
        });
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
        self.ivars().canvas.clone()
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
        #[unsafe(method_id(undoManager))]
        fn undo_manager(&self) -> Option<Retained<NSUndoManager>> {
            guard(|| {
                // SAFETY: this key holds only the view's own NSUndoManager.
                // WebKit can ask during teardown, after Rust ivars are gone.
                unsafe {
                    let manager = objc_getAssociatedObject(
                        ptr::from_ref::<AnyObject>(self),
                        ptr::from_ref(&UNDO_MANAGER_KEY).cast(),
                    );
                    Retained::retain(manager.cast::<NSUndoManager>().cast_mut())
                }
            })
        }

        #[unsafe(method_id(menuForEvent:))]
        fn menu_for_event(&self, _event: &NSEvent) -> Option<Retained<NSMenu>> {
            None
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            guard(|| {
                if self.ivars().agent_input.get() {
                    return false;
                }
                // SAFETY: forwards the WKWebView selector with its own signature.
                unsafe { msg_send![super(self), acceptsFirstResponder] }
            })
        }

        #[unsafe(method(becomeFirstResponder))]
        fn become_first_responder(&self) -> bool {
            guard(|| {
                // Explicit makeFirstResponder can skip acceptsFirstResponder.
                if self.ivars().agent_input.get() {
                    return false;
                }
                // SAFETY: forwards the inherited AppKit selector with its own signature.
                unsafe { msg_send![super(self), becomeFirstResponder] }
            })
        }

        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
            guard(|| {
                if self.ivars().agent_input.get() {
                    return None;
                }
                // SAFETY: forwards the inherited hit test in superview coordinates.
                unsafe { msg_send![super(self), hitTest: point] }
            })
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            guard(|| {
                if !self.ivars().agent_input.get() {
                    // SAFETY: forwards the AppKit event with the inherited selector's signature.
                    let _: () = unsafe { msg_send![super(self), keyDown: event] };
                }
            });
        }

        #[unsafe(method(isAccessibilityHidden))]
        fn accessibility_hidden(&self) -> bool {
            guard(|| self.ivars().agent_input.get())
        }

        #[unsafe(method_id(accessibilityChildren))]
        fn accessibility_children(&self) -> Option<Retained<NSArray<AnyObject>>> {
            guard(|| {
                if self.ivars().agent_input.get() {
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
    page: Cell<Page>,
    // keep the named world alive for observations that span delegate callbacks.
    world: Option<Retained<WKContentWorld>>,
    lease: RefCell<Lease>,
    // Native ownership is released by TakeControl, even if the lease fails first.
    agent_input: Cell<bool>,
    navigation: RefCell<Option<Retained<WKNavigation>>>,
    navigation_ticket: Cell<Option<Ticket>>,
}

impl State {
    fn notify(&self, kind: BrowserEventKind) {
        post(Queued::Event(
            self.window,
            Event::Browser(BrowserEvent { id: self.id, kind }),
        ));
    }

    fn notify_private_action(&self, notice: BrowserNotice) {
        if self.mode == Mode::Private && self.phase.get() == Phase::Ready && !self.agent_input.get()
        {
            self.notify(BrowserEventKind::Notice(notice));
        }
    }

    fn notify_reply(&self, ticket: Ticket, result: Result<crate::BrowserReply, BrowserError>) {
        post(Queued::BrowserReply {
            window: self.window,
            id: self.id,
            ticket,
            finish_pending: false,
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
            if let Some(ticket) = self.navigation_ticket.take() {
                let pending = self.lease.borrow_mut().finish(ticket);
                if pending {
                    self.notify_reply(ticket, Err(BrowserError::OutcomeUnknown));
                }
            } else {
                self.lease.borrow_mut().revoke();
            }
            self.notify(kind);
        }
    }

    fn matches_navigation(&self, event: Option<&WKNavigation>) -> bool {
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
                let allowed = match state.mode {
                    Mode::Private => navigation::private_action(action),
                    Mode::Review => navigation::review_action(state, action),
                };
                let notice = if !allowed && state.mode == Mode::Private {
                    navigation::private_action_notice(action)
                } else {
                    None
                };
                decide.call((if allowed {
                    WKNavigationActionPolicy::Allow
                } else {
                    WKNavigationActionPolicy::Cancel
                },));
                if let Some(notice) = notice {
                    state.notify_private_action(notice);
                }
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
                let allowed = match self.ivars().mode {
                    Mode::Private => navigation::private_response(response),
                    Mode::Review => navigation::review_response(response),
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
                if state.mode == Mode::Review && state.navigation.borrow().is_some()
                    && !state.matches_navigation(navigation)
                {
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
                if state.phase.get() != Phase::Loading || !state.matches_navigation(navigation) {
                    return;
                }
                let mut reply = None;
                if state.mode == Mode::Review {
                    // SAFETY: this callback borrows the live main-thread view.
                    let page = unsafe { view.URL() }.as_deref().and_then(Page::from_url);
                    let Some(page) = page else {
                        state.load_failed(view, navigation);
                        return;
                    };
                    state.page.set(page);
                    reply = state.lease.borrow_mut().navigated(state.navigation_ticket.take());
                }
                state.phase.set(Phase::Ready);
                state.navigation.borrow_mut().take();
                state.notify(BrowserEventKind::Ready);
                show_location(state, view, false);
                if let Some(ticket) = reply {
                    state.notify_reply(ticket, Ok(crate::BrowserReply::Opened { document: ticket.document }));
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
            guard(|| {
                complete.call((ptr::null_mut(),));
                // WebKit requires transient user activation to request the panel.
                self.ivars().notify_private_action(BrowserNotice::FilePicker);
            });
        }
    }
);

struct Tab {
    clip: Retained<NSView>,
    view: Retained<BrowserView>,
    notebook: Option<u64>,
    store: Retained<WKWebsiteDataStore>,
    shield: Retained<NSView>,
    state: Rc<State>,
    // WebKit keeps both delegate references weak.
    _delegate: Retained<Delegate>,
    placement: Option<Frames>,
}

impl Tab {
    fn new(
        mtm: MainThreadMarker,
        window: WindowId,
        id: BrowserId,
        mode: Mode,
        notebook: Option<u64>,
        store: Retained<WKWebsiteDataStore>,
    ) -> Self {
        let state = Rc::new(State {
            window,
            id,
            mode,
            phase: Cell::new(Phase::Loading),
            page: Cell::new(Page::Home),
            // SAFETY: WebKit creates and uses this named world on the main thread.
            world: (mode == Mode::Review).then(|| unsafe {
                WKContentWorld::worldWithName(&NSString::from_str("EvReview"), mtm)
            }),
            lease: RefCell::new(Lease::default()),
            agent_input: Cell::new(false),
            navigation: RefCell::new(None),
            navigation_ticket: Cell::new(None),
        });
        let delegate = Delegate::alloc(mtm).set_ivars(Rc::clone(&state));
        // SAFETY: NSObject's init initializes the allocated, main-thread delegate.
        let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
        let view = unsafe {
            // SAFETY: the configuration is fresh and remains live across
            // the designated initializer, which copies its data.
            let config = WKWebViewConfiguration::new(mtm);
            config.setWebsiteDataStore(&store);
            config
                .preferences()
                .setJavaScriptCanOpenWindowsAutomatically(false);
            if mode == Mode::Review {
                notebook::install(&config, mtm);
            }
            let this = BrowserView::alloc(mtm).set_ivars(Rc::clone(&state));
            let view: Retained<BrowserView> =
                msg_send![super(this), initWithFrame: NSRect::ZERO, configuration: &*config];
            let manager = NSUndoManager::new(mtm);
            objc_setAssociatedObject(
                ptr::from_ref::<AnyObject>(&view).cast_mut(),
                ptr::from_ref(&UNDO_MANAGER_KEY).cast(),
                ptr::from_ref::<AnyObject>(&manager).cast_mut(),
                OBJC_ASSOCIATION_RETAIN_NONATOMIC,
            );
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
            notebook,
            store,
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
        self.state
            .track_navigation(navigation::load_page(&self.view, Page::Home), None)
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
        // A notebook owns input in every member, even while a member is
        // hidden or loading. Execution still requires a ready, visible tab.
        if self.notebook.is_none() {
            self.require_ready()?;
        }
        if !self.restore_canvas_focus(window, canvas) {
            return Err(BrowserError::Denied);
        }
        self.state.lease.borrow_mut().grant()?;
        self.set_agent_input(true);
        Ok(())
    }

    fn set_agent_input(&self, agent: bool) {
        self.state.agent_input.set(agent);
        self.shield.setHidden(!agent);
        // SAFETY: NSView implements the public NSAccessibility setter.
        let _: () = unsafe { msg_send![&*self.clip, setAccessibilityHidden: agent] };
    }

    fn require_visible(&self) -> Result<(), BrowserError> {
        if self.placement.is_none()
            || !self
                .clip
                .window()
                .is_some_and(|window| window.isVisible() && !window.isMiniaturized())
        {
            return Err(BrowserError::Hidden);
        }
        Ok(())
    }

    fn require_ready(&self) -> Result<(), BrowserError> {
        self.require_visible()?;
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
        notebook: Option<u64>,
    ) -> Result<(), BrowserError> {
        if notebook.is_some_and(|id| id == 0 || mode != Mode::Review) {
            return Err(BrowserError::OriginDenied);
        }
        if let Some(tab) = self.views.get(&id) {
            return if tab.state.mode == mode && tab.notebook == notebook {
                Ok(())
            } else {
                Err(BrowserError::OriginDenied)
            };
        }
        if self.views.len() >= crate::MAX_BROWSER_TABS {
            return Err(BrowserError::Limit);
        }
        let mtm = self.root.mtm();
        let store = match notebook {
            Some(group) => self.views.values().find(|tab| tab.notebook == Some(group)),
            None => None,
        }
        .map_or_else(
            || {
                // SAFETY: a new WebKit store is created on the AppKit main thread.
                unsafe { WKWebsiteDataStore::nonPersistentDataStore(mtm) }
            },
            |tab| tab.store.clone(),
        );
        let tab = Tab::new(mtm, window, id, mode, notebook, store);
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
        let root = self.root.ivars();
        tab.restore_canvas_focus(window, &root.canvas);
        root.keyboard.unlink(&root.canvas, id);
        drop(tab);
        if self.views.is_empty() {
            self.monitor.take();
        }
        Ok(())
    }

    pub(super) fn focus(
        &self,
        id: BrowserId,
        window: &NSWindow,
        direction: BrowserFocusDirection,
    ) -> Result<(), BrowserError> {
        let tab = self.views.get(&id).ok_or(BrowserError::Missing)?;
        if tab.state.agent_input.get() {
            return Err(BrowserError::Denied);
        }
        tab.require_ready()?;
        if !window.isKeyWindow() {
            return Err(BrowserError::Hidden);
        }
        let root = self.root.ivars();
        root.keyboard
            .enter(&root.canvas, &tab.view, window, direction)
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
                if !window.makeFirstResponder(Some(&self.root.ivars().canvas)) {
                    return Err(BrowserError::Denied);
                }
            }
            BrowserCommand::Navigate { url } => tab.navigate(&url)?,
            BrowserCommand::Back => tab.navigate_history(BrowserHistory::Back)?,
            BrowserCommand::Forward => tab.navigate_history(BrowserHistory::Forward)?,
            BrowserCommand::Reload => tab.navigate_history(BrowserHistory::Reload)?,
            BrowserCommand::TakeControl => tab.take_control(),
            BrowserCommand::ReturnToAgent => {
                let root = self.root.ivars();
                tab.return_to_agent(window, &root.canvas)?;
                root.keyboard.unlink(&root.canvas, id);
            }
            BrowserCommand::OpenHome { request } => tab.open_home(request)?,
            BrowserCommand::History {
                request,
                document,
                movement,
            } => tab.agent_history(request, document, movement)?,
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
            BrowserCommand::Open { .. } | BrowserCommand::Close | BrowserCommand::Focus(_) => {
                unreachable!("the window handles browser lifecycle and focus");
            }
        }
        Ok(())
    }

    pub(super) fn reply_visible(
        &self,
        id: BrowserId,
        ticket: Ticket,
        finish_pending: bool,
    ) -> Option<bool> {
        let tab = self.views.get(&id)?;
        let (permitted, current) = {
            let mut lease = tab.state.lease.borrow_mut();
            if finish_pending && !lease.finish(ticket) {
                return None;
            }
            (
                lease.permits_grant(ticket.grant),
                lease.permits_document(ticket.document)
                    && lease.visibility_matches(ticket.visibility),
            )
        };
        permitted.then(|| current && tab.require_ready().is_ok())
    }

    pub(super) fn suspend(&self) {
        let root = self.root.ivars();
        root.keyboard.suspend(&root.canvas);
        for tab in self.views.values() {
            tab.state.suspend();
        }
    }

    pub(super) fn place(&mut self, placements: &[BrowserPlacement], window: &NSWindow) {
        if self.views.is_empty() {
            return;
        }
        let bounds = self.root.bounds().size;
        let root = self.root.ivars();
        for (&id, tab) in &mut self.views {
            let frame = placements
                .iter()
                .find(|placement| placement.id == id)
                .and_then(|placement| frames_in_bounds(placement.rect, placement.clip, bounds));
            tab.place(frame, window, &root.canvas);
            if frame.is_none() {
                root.keyboard.unlink(&root.canvas, id);
            }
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
