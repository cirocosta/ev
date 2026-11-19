//! One macOS window: the `NSWindow`, its view, and the state that the
//! view, the window delegate and the frame clock share.
//!
//! Contract: `WindowShared` is the only state `AppKit` callbacks read. It
//! sits behind `Rc` with interior mutability so that a callback never
//! needs the host, which the running handler may be borrowing. Every
//! delegate method body runs inside `guard`.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSApplication, NSBackingStoreType, NSWindow, NSWindowButton, NSWindowDelegate,
    NSWindowOcclusionState, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation::{
    NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSUserDefaults,
};
use objc2_metal::{MTLDevice, MTLPixelFormat};
use objc2_quartz_core::CAMetalLayer;

use super::app::{Queued, post};
use super::clock::Clock;
use super::cursor;
use super::drawable::{Acquisition, Geometry, LayerChanges, MetalTarget, Reveal, RevealDraw};
use super::guard::{guard, try_appkit};
use super::input::{self, Marked};
use super::view::EvView;
use crate::{
    Appearance, Cursor, Event, Modifiers, TextInput, Time, Window, WindowId, WindowOptions,
};

/// State shared by the window's callbacks. See the module contract.
pub(super) struct WindowShared {
    pub(super) id: WindowId,
    pub(super) layer: Retained<CAMetalLayer>,
    pub(super) acquisition: RefCell<Option<Acquisition>>,
    pub(super) geometry: Cell<Option<Geometry>>,
    pub(super) layer_changes: Cell<LayerChanges>,
    pub(super) transaction: Cell<bool>,
    pub(super) drawable_needed: Cell<bool>,
    pub(super) reveal: Cell<Reveal>,
    /// The frame clock.
    pub(super) clock: Clock,
    /// The input method description, `None` when text input is off.
    pub(super) input: RefCell<Option<TextInput>>,
    /// Composition in progress.
    pub(super) marked: RefCell<Option<Marked>>,
    /// An input method callback ran during the current `keyDown`.
    pub(super) touched: Cell<bool>,
    /// An input method callback issued a command during the current
    /// `keyDown`.
    pub(super) commanded: Cell<bool>,
    /// Key codes (bit per code) whose down the handler saw and whose up it
    /// has not: an up without a down is dropped, a down gets one up.
    pub(super) held: Cell<u128>,
    /// The timestamp of the key press the input method is interpreting.
    pub(super) event_time: Cell<Option<Time>>,
    /// Modifiers at the last `flagsChanged`, to tell press from release.
    pub(super) modifiers: Cell<Modifiers>,
    pub(super) cursor: Cell<Cursor>,
    pub(super) cursor_hidden: Cell<bool>,
    /// The last visibility sent to the handler.
    visible: Cell<bool>,
    /// The size and scale last sent as `Resized`, to send changes only.
    pub(super) reported: Cell<((f32, f32), f32)>,
    /// `Window::set_size` is running: the program is resizing its own
    /// window, and no one drags an edge that a frame must follow.
    pub(super) programmatic: Cell<bool>,
    /// A file drag over the view carries files.
    pub(super) drag_has_files: Cell<bool>,
    /// Where the close button sits, when the program placed the traffic
    /// lights: `AppKit` lays them out again on every resize.
    pub(super) traffic_lights: Cell<Option<(f32, f32)>>,
    /// This window's share of secure event input.
    pub(super) secure: super::secure::Secure,
}

impl WindowShared {
    fn new(id: WindowId, layer: Retained<CAMetalLayer>) -> Rc<Self> {
        Rc::new(Self {
            id,
            layer,
            acquisition: RefCell::new(None),
            geometry: Cell::new(None),
            layer_changes: Cell::new(LayerChanges::default()),
            transaction: Cell::new(false),
            drawable_needed: Cell::new(false),
            reveal: Cell::new(Reveal::Initial),
            clock: Clock::new(),
            input: RefCell::new(None),
            marked: RefCell::new(None),
            touched: Cell::new(false),
            commanded: Cell::new(false),
            held: Cell::new(0),
            event_time: Cell::new(None),
            modifiers: Cell::new(Modifiers::NONE),
            cursor: Cell::new(Cursor::Arrow),
            cursor_hidden: Cell::new(false),
            visible: Cell::new(true),
            reported: Cell::new(((0.0, 0.0), 0.0)),
            programmatic: Cell::new(false),
            drag_has_files: Cell::new(false),
            traffic_lights: Cell::new(None),
            secure: super::secure::Secure::default(),
        })
    }

    /// Sends an event to the handler, now or after the running callback.
    pub(super) fn post(&self, event: Event) {
        post(Queued::Event(self.id, event));
    }

    /// Reports a visibility change, if there is one.
    fn set_visible(&self, visible: bool) {
        if self.visible.replace(visible) != visible {
            self.invalidate_drawable();
            if self.reveal.get() != Reveal::Initial {
                self.reveal.set(if visible {
                    Reveal::AwaitingDrawable
                } else {
                    Reveal::Idle
                });
            }
            if !visible {
                self.drawable_needed.set(false);
            }
            self.post(Event::Visibility(visible));
        }
        if !visible {
            self.release_deferred_frame();
        }
    }

    pub(super) fn is_visible(&self) -> bool {
        self.visible.get()
    }

    fn teardown(&self) {
        self.clock.teardown();
        cursor::release(&self.cursor_hidden);
        self.secure.release();
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and the class has
    // no Drop.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Weak<WindowShared>]
    struct WindowDelegate;

    // SAFETY: NSObjectProtocol has no safety requirements.
    unsafe impl NSObjectProtocol for WindowDelegate {}

    // SAFETY: the signatures match the NSWindowDelegate ones.
    unsafe impl NSWindowDelegate for WindowDelegate {
        #[unsafe(method(windowShouldClose:))]
        fn window_should_close(&self, _sender: &NSWindow) -> bool {
            guard(|| {
                // the handler decides, through `Host::close_window`.
                self.with(|shared| shared.post(Event::CloseRequested));
                false
            })
        }

        #[unsafe(method(windowDidBecomeKey:))]
        fn did_become_key(&self, _n: &NSNotification) {
            guard(|| {
                self.with(|shared| {
                    shared.secure.key_changed(true);
                    shared.post(Event::Focus(true));
                });
            });
        }

        #[unsafe(method(windowDidResignKey:))]
        fn did_resign_key(&self, _n: &NSNotification) {
            guard(|| {
                self.with(|shared| {
                    cursor::release(&shared.cursor_hidden);
                    // key ups now go to another window.
                    input::release_all(shared);
                    // the switch is for the key window only
                    shared.secure.key_changed(false);
                    shared.post(Event::Focus(false));
                });
            });
        }

        #[unsafe(method(windowDidChangeScreen:))]
        fn did_change_screen(&self, n: &NSNotification) {
            guard(|| {
                let object = n.object();
                let window = object.and_then(|o| o.downcast::<NSWindow>().ok());
                self.with(|shared| shared.screen_changed(window.as_deref()));
                if let Some(view) = window
                    .and_then(|window| window.contentView())
                    .and_then(|view| view.downcast::<EvView>().ok())
                {
                    view.sync_layer();
                }
            });
        }

        // AppKit lays the title bar's buttons out again after a resize
        // and after full screen: the program's place is put back.
        #[unsafe(method(windowDidResize:))]
        fn did_resize(&self, n: &NSNotification) {
            guard(|| self.keep_traffic_lights(n));
        }

        #[unsafe(method(windowDidExitFullScreen:))]
        fn did_exit_full_screen(&self, n: &NSNotification) {
            guard(|| self.keep_traffic_lights(n));
        }

        #[unsafe(method(windowDidChangeOcclusionState:))]
        fn did_change_occlusion(&self, n: &NSNotification) {
            guard(|| self.visibility(n));
        }

        #[unsafe(method(windowDidMiniaturize:))]
        fn did_miniaturize(&self, n: &NSNotification) {
            guard(|| self.visibility(n));
        }

        #[unsafe(method(windowDidDeminiaturize:))]
        fn did_deminiaturize(&self, n: &NSNotification) {
            guard(|| self.visibility(n));
        }
    }
);

impl WindowDelegate {
    fn new(mtm: MainThreadMarker, shared: Weak<WindowShared>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(shared);
        // SAFETY: NSObject's `init` has this signature.
        unsafe { msg_send![super(this), init] }
    }

    fn with(&self, f: impl FnOnce(&WindowShared)) {
        if let Some(shared) = self.ivars().upgrade() {
            f(&shared);
        }
    }

    fn keep_traffic_lights(&self, notification: &NSNotification) {
        let object = notification.object();
        let Some(window) = object.and_then(|o| o.downcast::<NSWindow>().ok()) else {
            return;
        };
        self.with(|shared| {
            if let Some(at) = shared.traffic_lights.get() {
                place_traffic_lights(&window, at);
            }
        });
    }

    fn visibility(&self, notification: &NSNotification) {
        let object = notification.object();
        let Some(window) = object.and_then(|o| o.downcast::<NSWindow>().ok()) else {
            return;
        };
        self.with(|shared| shared.set_visible(window_visible(&window)));
    }
}

/// Puts the close button's top-left corner at `(x, y)` from the window's
/// top-left corner, and the minimize and zoom buttons after it at the
/// spacing the system laid them out with. The buttons live in the title
/// bar's own view, whose y axis points up and whose height is the
/// window's frame less its content layout area.
pub(super) fn place_traffic_lights(window: &NSWindow, (x, y): (f32, f32)) {
    // the system places them itself in full screen
    if window.styleMask().contains(NSWindowStyleMask::FullScreen) {
        return;
    }
    let (Some(close), Some(minimize), Some(zoom)) = (
        window.standardWindowButton(NSWindowButton::CloseButton),
        window.standardWindowButton(NSWindowButton::MiniaturizeButton),
        window.standardWindowButton(NSWindowButton::ZoomButton),
    ) else {
        return;
    };
    let bar = window.frame().size.height - window.contentLayoutRect().size.height;
    let mut frame = close.frame();
    // the spacing is read before the buttons move
    let step = minimize.frame().origin.x - frame.origin.x;
    let mut at = NSPoint::new(f64::from(x), bar - f64::from(y) - frame.size.height);
    for button in [&close, &minimize, &zoom] {
        frame = button.frame();
        frame.origin = at;
        button.setFrame(frame);
        at.x += step;
    }
}

/// Visible means at least partly on screen and not in the dock.
fn window_visible(window: &NSWindow) -> bool {
    window
        .occlusionState()
        .contains(NSWindowOcclusionState::Visible)
        && !window.isMiniaturized()
}

/// A window on macOS. Reach it from a `&mut dyn Window` through
/// [`metal_layer`] or `Window::as_any`.
pub struct MacWindow {
    shared: Rc<WindowShared>,
    window: Retained<NSWindow>,
    view: Retained<EvView>,
    // the window holds its delegate weakly.
    _delegate: Retained<WindowDelegate>,
    prefetch: Cell<bool>,
}

impl MacWindow {
    /// Configures the device for a window that requested drawable prefetch.
    /// If the worker cannot start, the caller can use the direct layer path.
    pub fn start_drawables(&self, device: &ProtocolObject<dyn MTLDevice>) -> std::io::Result<()> {
        if self.prefetch.get() && self.shared.acquisition.borrow().is_none() {
            let acquisition = match Acquisition::start(self.shared.id) {
                Ok(acquisition) => acquisition,
                Err(error) => {
                    self.prefetch.set(false);
                    return Err(error);
                }
            };
            self.shared.layer.setDevice(Some(device));
            *self.shared.acquisition.borrow_mut() = Some(acquisition);
        }
        Ok(())
    }

    /// Takes an ordinary drawable or reserves this callback's resize target.
    pub fn draw_target(&self, resize: bool) -> MetalTarget {
        let visible = window_visible(&self.window);
        // The first draw can see an occluded window before AppKit notifies us.
        // Record what stopped the draw so the first visible event rearms it.
        if visible != self.shared.is_visible() {
            self.shared.set_visible(visible);
        }
        if !visible || (self.prefetch.get() && self.shared.acquisition.borrow().is_none()) {
            return MetalTarget::Pending;
        }
        self.shared.draw_target(resize)
    }

    /// Track a startup or reveal attempt until its submission is known.
    pub fn observe_reveal(&self, resize: bool) -> Option<RevealDraw> {
        self.shared.observe_reveal(resize)
    }

    /// An unsubmitted attempt cannot supersede a pending presentation.
    pub fn finish_reveal_draw(&self, draw: RevealDraw, submitted: bool) {
        self.shared.finish_reveal_draw(draw, submitted);
    }

    pub(super) fn open(mtm: MainThreadMarker, id: WindowId, options: &WindowOptions) -> Self {
        let layer = CAMetalLayer::new();
        layer.setFramebufferOnly(true);
        layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        layer.setOpaque(true);
        // two drawables by default, not the system's three: a third one
        // queues a frame behind the others, which costs latency. Measured
        // with wheel events on an M4 Pro at 120 Hz: about 4 ms more than
        // with two (docs/ev-desk/README.md).
        layer.setMaximumDrawableCount(usize::from(options.drawable_count.clamp(2, 3)));
        // old contents stay put during a resize instead of stretching.
        layer.setContentsGravity(&NSString::from_str("topLeft"));
        let shared = WindowShared::new(id, layer);

        let (width, height) = (f64::from(options.size.0), f64::from(options.size.1));
        let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height));
        let view = EvView::new(mtm, Rc::clone(&shared), rect);

        let mut style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable;
        if options.resizable {
            style |= NSWindowStyleMask::Resizable;
        }
        if options.transparent_titlebar {
            style |= NSWindowStyleMask::FullSizeContentView;
        }
        // SAFETY: the rect and style are valid, and `setReleasedWhenClosed`
        // below stops AppKit from releasing a window that Rust also owns.
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect,
                style,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: the window is owned by `Retained`; AppKit must not also
        // free it when it closes.
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str(&options.title));
        let min = NSSize::new(f64::from(options.min_size.0), f64::from(options.min_size.1));
        window.setContentMinSize(min);
        if options.transparent_titlebar {
            window.setTitlebarAppearsTransparent(true);
            window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        }
        window.setAcceptsMouseMovedEvents(true);
        window.setContentView(Some(&view));
        let delegate = WindowDelegate::new(mtm, Rc::downgrade(&shared));
        window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        window.center();
        window.makeKeyAndOrderFront(None);
        window.makeFirstResponder(Some(&view));
        shared.clock.set_lead(options.frame_lead);
        shared.install_clock(mtm, &view);
        view.sync_layer();
        Self {
            shared,
            window,
            view,
            _delegate: delegate,
            prefetch: Cell::new(options.prefetch_drawables),
        }
    }

    /// Closes the window and stops its frame clock.
    pub(super) fn close(&mut self) {
        self.shared.teardown();
        self.window.setDelegate(None);
        self.window.close();
    }

    /// Un-minimizes the window if needed and makes it key and front.
    pub(super) fn bring_forward(&self) {
        if self.window.isMiniaturized() {
            self.window.deminiaturize(None);
        }
        self.window.makeKeyAndOrderFront(None);
    }

    pub(super) fn shared(&self) -> &Rc<WindowShared> {
        &self.shared
    }

    /// The window's Metal layer. The renderer sets its device before it
    /// asks the layer for a drawable.
    pub fn metal_layer(&self) -> Option<Retained<CAMetalLayer>> {
        (!self.prefetch.get()).then(|| self.shared.layer.clone())
    }

    /// `AppKit` live-resize state and the layer's transaction flag.
    #[cfg(feature = "native-measure")]
    pub fn measured_resize_state(&self) -> (bool, bool) {
        (
            self.window.inLiveResize(),
            self.shared.layer.presentsWithTransaction(),
        )
    }

    #[cfg(feature = "native-measure")]
    pub(super) fn window_number(&self) -> isize {
        self.window.windowNumber()
    }
}

/// The Metal layer of a window from the host, if it is a macOS window.
pub fn metal_layer(window: &mut dyn Window) -> Option<Retained<CAMetalLayer>> {
    window
        .as_any()
        .downcast_mut::<MacWindow>()
        .and_then(|w| w.metal_layer())
}

impl Window for MacWindow {
    fn size(&self) -> (f32, f32) {
        let size = self.view.bounds().size;
        // logical pixels are small; f32 holds them exactly enough.
        #[allow(clippy::cast_possible_truncation)]
        (size.width as f32, size.height as f32)
    }

    fn scale(&self) -> f32 {
        #[allow(clippy::cast_possible_truncation)]
        let scale = self.window.backingScaleFactor() as f32;
        scale
    }

    fn set_title(&mut self, title: &str) {
        let title = NSString::from_str(title);
        try_appkit("set title", || self.window.setTitle(&title));
    }

    fn set_size(&mut self, width: f32, height: f32) {
        // the view reports the new size to the handler, queued until the
        // running callback returns
        self.shared.programmatic.set(true);
        let size = NSSize::new(f64::from(width), f64::from(height));
        try_appkit("set content size", || self.window.setContentSize(size));
        self.shared.programmatic.set(false);
    }

    fn request_frame(&mut self) {
        let wait = self.shared.clock.wheel_demand_waits();
        self.shared.request_frame(|| {
            wait && self.shared.is_visible()
                && try_appkit("wheel display availability", || {
                    self.view.display_link_can_tick()
                })
                .unwrap_or(false)
        });
    }

    fn set_display_sync(&mut self, enabled: bool) {
        self.shared.set_layer_display_sync(enabled);
    }

    fn set_frame_lead(&mut self, lead: Option<Duration>) {
        self.shared.clock.set_lead(lead);
    }

    fn set_cursor(&mut self, cursor: Cursor) {
        if self.shared.cursor.replace(cursor) == cursor {
            return;
        }
        self.window.invalidateCursorRectsForView(&self.view);
        cursor::apply(cursor, &self.shared.cursor_hidden);
    }

    fn set_text_input(&mut self, input: Option<TextInput>) {
        super::input::update(&self.view, &self.shared, input);
    }

    fn end_composition(&mut self) {
        super::input::end_composition(&self.view, &self.shared);
    }

    fn set_secure_input(&mut self, on: bool) {
        self.shared.secure.want(on, self.window.isKeyWindow());
    }

    fn is_focused(&self) -> bool {
        self.window.isKeyWindow()
    }

    fn is_visible(&self) -> bool {
        window_visible(&self.window)
    }

    fn hide(&mut self) {
        self.window.orderOut(None);
        self.shared.set_visible(false);
    }

    fn minimize(&mut self) {
        self.window.miniaturize(None);
    }

    fn toggle_fullscreen(&mut self) {
        self.window.toggleFullScreen(None);
    }

    fn start_drag(&mut self) {
        let mtm = self.view.mtm();
        if let Some(event) = NSApplication::sharedApplication(mtm).currentEvent() {
            self.window.performWindowDragWithEvent(&event);
        }
    }

    fn titlebar_double_click(&mut self) {
        // the user's choice in System Settings; zoom when none is set
        let action = NSUserDefaults::standardUserDefaults()
            .stringForKey(&NSString::from_str("AppleActionOnDoubleClick"))
            .map(|s| s.to_string());
        match action.as_deref() {
            Some("None") => {}
            Some("Minimize") => self.window.miniaturize(None),
            _ => self.window.zoom(None),
        }
    }

    fn set_traffic_lights(&mut self, position: (f32, f32)) {
        self.shared.traffic_lights.set(Some(position));
        place_traffic_lights(&self.window, position);
    }

    fn set_appearance(&mut self, appearance: Appearance) {
        // SAFETY: the names are AppKit's own constants.
        let name = unsafe {
            match appearance {
                Appearance::Light => NSAppearanceNameAqua,
                Appearance::Dark => NSAppearanceNameDarkAqua,
            }
        };
        self.window
            .setAppearance(NSAppearance::appearanceNamed(name).as_deref());
    }

    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}
