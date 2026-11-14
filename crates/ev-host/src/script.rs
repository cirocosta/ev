//! The scripted host: runs a [`Handler`] with a virtual clock and fake
//! windows, no OS and no threads of its own, so tests are deterministic
//! and run on Linux.
//!
//! Contract: nothing happens unless the test makes it happen. Time moves
//! only through [`Script::advance`] and [`Script::frame`]; a frame arrives
//! only if the window asked for one; a wake arrives only through
//! [`Script::wake_pending`]. Like the real host, it delivers events that
//! the handler causes (the first `Resized` of a new window) after the
//! current callback returns, never inside it.

use std::any::Any;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::event::{Event, FrameTime};
use crate::types::{Appearance, Command, Cursor, Menu, TextInput, Time, WindowId, WindowOptions};
use crate::waker::Waker;
use crate::{Handler, Host, Window};

/// 120 Hz, in nanoseconds.
const DEFAULT_INTERVAL: u64 = 8_333_333;
/// The scale fake windows report.
const SCALE: f32 = 2.0;

/// A fake window. Its state is what the handler last set, readable by tests.
#[derive(Debug)]
// independent window flags, not a state machine.
#[allow(clippy::struct_excessive_bools)]
pub struct ScriptWindow {
    size: (f32, f32),
    scale: f32,
    title: String,
    cursor: Cursor,
    text_input: Option<TextInput>,
    focused: bool,
    visible: bool,
    frame_requested: bool,
    minimized: bool,
    fullscreen: bool,
    drags: u32,
    frames: u64,
}

impl ScriptWindow {
    /// The title the handler set.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The cursor the handler set.
    pub fn cursor(&self) -> Cursor {
        self.cursor
    }

    /// The input method description the handler set, if enabled.
    pub fn text_input(&self) -> Option<&TextInput> {
        self.text_input.as_ref()
    }

    /// Whether a frame is requested and not yet delivered.
    pub fn frame_requested(&self) -> bool {
        self.frame_requested
    }

    /// Whether the handler minimized the window.
    pub fn is_minimized(&self) -> bool {
        self.minimized
    }

    /// Whether the handler toggled full screen an odd number of times.
    pub fn is_fullscreen(&self) -> bool {
        self.fullscreen
    }

    /// How many times the handler called `start_drag`.
    pub fn drags_started(&self) -> u32 {
        self.drags
    }
}

impl Window for ScriptWindow {
    fn size(&self) -> (f32, f32) {
        self.size
    }

    fn scale(&self) -> f32 {
        self.scale
    }

    fn set_title(&mut self, title: &str) {
        title.clone_into(&mut self.title);
    }

    fn request_frame(&mut self) {
        self.frame_requested = true;
    }

    fn set_cursor(&mut self, cursor: Cursor) {
        self.cursor = cursor;
    }

    fn set_text_input(&mut self, input: Option<TextInput>) {
        self.text_input = input;
    }

    fn is_focused(&self) -> bool {
        self.focused
    }

    fn is_visible(&self) -> bool {
        self.visible && !self.minimized
    }

    fn minimize(&mut self) {
        self.minimized = true;
    }

    fn toggle_fullscreen(&mut self) {
        self.fullscreen = !self.fullscreen;
    }

    fn start_drag(&mut self) {
        self.drags += 1;
    }

    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Debug)]
struct Timer {
    at: Time,
    seq: u64,
    token: u64,
}

/// The [`Host`] a scripted handler talks to. Tests read what the handler
/// did through the public fields and getters.
pub struct ScriptHost {
    now: Time,
    interval: u64,
    windows: BTreeMap<WindowId, ScriptWindow>,
    next_window: u64,
    timers: Vec<Timer>,
    next_seq: u64,
    wake_pending: Arc<AtomicBool>,
    waker: Waker,
    queue: VecDeque<(WindowId, Event)>,
    appearance: Appearance,
    /// The clipboard's text; tests may set it before the handler reads it.
    pub clipboard: Option<String>,
    /// The last menus the handler set.
    pub menus: Vec<Menu>,
    /// URLs the handler asked to open, in order.
    pub opened_urls: Vec<String>,
    /// Whether the handler called `quit`.
    pub quit_called: bool,
}

impl ScriptHost {
    fn new() -> Self {
        let wake_pending = Arc::new(AtomicBool::new(false));
        // the script polls the flag, so the signal has nothing to do.
        let waker = Waker::new(Arc::clone(&wake_pending), Arc::new(|| {}));
        Self {
            now: Time::from_nanos(0),
            interval: DEFAULT_INTERVAL,
            windows: BTreeMap::new(),
            next_window: 1,
            timers: Vec::new(),
            next_seq: 0,
            wake_pending,
            waker,
            queue: VecDeque::new(),
            appearance: Appearance::Light,
            clipboard: None,
            menus: Vec::new(),
            opened_urls: Vec::new(),
            quit_called: false,
        }
    }

    /// Pending timers as `(time, token)`, in firing order.
    pub fn timers(&self) -> Vec<(Time, u64)> {
        let mut all: Vec<&Timer> = self.timers.iter().collect();
        all.sort_by_key(|t| (t.at, t.seq));
        all.into_iter().map(|t| (t.at, t.token)).collect()
    }

    /// The fake window with this id, for reading its state.
    pub fn script_window(&self, id: WindowId) -> Option<&ScriptWindow> {
        self.windows.get(&id)
    }
}

impl Host for ScriptHost {
    fn open_window(&mut self, options: WindowOptions) -> WindowId {
        let id = WindowId(self.next_window);
        self.next_window += 1;
        let window = ScriptWindow {
            size: options.size,
            scale: SCALE,
            title: options.title,
            cursor: Cursor::Arrow,
            text_input: None,
            focused: true,
            visible: true,
            frame_requested: false,
            minimized: false,
            fullscreen: false,
            drags: 0,
            frames: 0,
        };
        self.queue.push_back((
            id,
            Event::Resized {
                size: window.size,
                scale: SCALE,
            },
        ));
        self.windows.insert(id, window);
        id
    }

    fn close_window(&mut self, window: WindowId) {
        self.windows.remove(&window);
        self.queue.retain(|(id, _)| *id != window);
    }

    fn window(&mut self, window: WindowId) -> Option<&mut dyn Window> {
        self.windows.get_mut(&window).map(|w| w as &mut dyn Window)
    }

    fn waker(&self) -> Waker {
        self.waker.clone()
    }

    fn now(&self) -> Time {
        self.now
    }

    fn set_timer(&mut self, at: Time, token: u64) {
        self.cancel_timer(token);
        self.timers.push(Timer {
            at,
            seq: self.next_seq,
            token,
        });
        self.next_seq += 1;
    }

    fn cancel_timer(&mut self, token: u64) {
        self.timers.retain(|t| t.token != token);
    }

    fn clipboard_text(&mut self) -> Option<String> {
        self.clipboard.clone()
    }

    fn set_clipboard_text(&mut self, text: &str) {
        self.clipboard = Some(text.to_owned());
    }

    fn set_menus(&mut self, menus: &[Menu]) {
        self.menus = menus.to_vec();
    }

    fn open_url(&mut self, url: &str) {
        self.opened_urls.push(url.to_owned());
    }

    fn appearance(&self) -> Appearance {
        self.appearance
    }

    fn quit(&mut self) {
        self.quit_called = true;
    }
}

/// A handler running against a [`ScriptHost`].
pub struct Script<H: Handler> {
    handler: H,
    host: ScriptHost,
}

impl<H: Handler> Script<H> {
    /// Starts the handler: calls `Handler::start`, then delivers the
    /// events that it caused.
    pub fn new(handler: H) -> Self {
        let mut script = Self {
            handler,
            host: ScriptHost::new(),
        };
        script.handler.start(&mut script.host);
        script.drain();
        script
    }

    /// The handler, for assertions.
    pub fn handler(&self) -> &H {
        &self.handler
    }

    /// The handler, for a test that drives it directly.
    pub fn handler_mut(&mut self) -> &mut H {
        &mut self.handler
    }

    /// The host, for reading what the handler did.
    pub fn host(&self) -> &ScriptHost {
        &self.host
    }

    /// The host, for setting up state such as the clipboard.
    pub fn host_mut(&mut self) -> &mut ScriptHost {
        &mut self.host
    }

    /// The open windows, by id.
    pub fn windows(&self) -> Vec<WindowId> {
        self.host.windows.keys().copied().collect()
    }

    /// The fake window with this id.
    pub fn window(&self, id: WindowId) -> Option<&ScriptWindow> {
        self.host.windows.get(&id)
    }

    /// How many `Frame` events this window has received.
    pub fn frames_delivered(&self, window: WindowId) -> u64 {
        self.host.windows.get(&window).map_or(0, |w| w.frames)
    }

    /// Changes how far `frame` advances the clock. The default is 120 Hz.
    pub fn set_refresh_interval(&mut self, interval: Duration) {
        self.host.interval = u64::try_from(interval.as_nanos()).unwrap_or(u64::MAX);
    }

    /// Delivers one event. A closed window gets nothing, as on the real
    /// host. `Resized`, `Focus`, `Visibility` and `Appearance` also update
    /// the fake window the way the OS would.
    pub fn send(&mut self, window: WindowId, event: Event) {
        let Some(w) = self.host.windows.get_mut(&window) else {
            return;
        };
        match &event {
            Event::Resized { size, scale } => {
                w.size = *size;
                w.scale = *scale;
            }
            Event::Focus(focused) => w.focused = *focused,
            Event::Visibility(visible) => w.visible = *visible,
            Event::Appearance(appearance) => self.host.appearance = *appearance,
            _ => {}
        }
        self.handler.event(&mut self.host, window, event);
        self.drain();
    }

    /// Delivers a command, as a menu or the system would.
    pub fn command(&mut self, command: Command) {
        self.handler.command(&mut self.host, command);
        self.drain();
    }

    /// Changes the system appearance and tells every window.
    pub fn set_appearance(&mut self, appearance: Appearance) {
        self.host.appearance = appearance;
        for id in self.windows() {
            self.send(id, Event::Appearance(appearance));
        }
    }

    /// Runs one refresh. If the window requested a frame, advances the
    /// clock by the refresh interval, delivers `Event::Frame` and returns
    /// true; otherwise changes nothing and returns false.
    pub fn frame(&mut self, window: WindowId) -> bool {
        if !self
            .host
            .windows
            .get(&window)
            .is_some_and(|w| w.frame_requested)
        {
            return false;
        }
        let interval = self.host.interval;
        self.advance(Duration::from_nanos(interval));
        // a timer may have closed the window.
        let Some(w) = self.host.windows.get_mut(&window) else {
            return false;
        };
        w.frame_requested = false;
        w.frames += 1;
        let now = self.host.now;
        let frame = FrameTime::new(now, now + Duration::from_nanos(interval), interval);
        self.handler
            .event(&mut self.host, window, Event::Frame(frame));
        self.drain();
        true
    }

    /// Moves the clock forward, firing due timers in order. A timer that
    /// fires sees the clock at its own time, not at the end of the span.
    pub fn advance(&mut self, span: Duration) {
        let end = self.host.now + span;
        loop {
            let due = self
                .host
                .timers
                .iter()
                .enumerate()
                .filter(|(_, t)| t.at <= end)
                .min_by_key(|(_, t)| (t.at, t.seq))
                .map(|(i, _)| i);
            let Some(index) = due else { break };
            let timer = self.host.timers.remove(index);
            self.host.now = self.host.now.max(timer.at);
            self.command(Command::Timer(timer.token));
        }
        self.host.now = self.host.now.max(end);
    }

    /// Delivers `Handler::wake` if a `Waker` fired since the last call, from
    /// any thread. Returns whether it did.
    pub fn wake_pending(&mut self) -> bool {
        if !self.host.wake_pending.swap(false, Ordering::AcqRel) {
            return false;
        }
        self.handler.wake(&mut self.host);
        self.drain();
        true
    }

    /// Delivers the events the handler queued by calling the host.
    fn drain(&mut self) {
        while let Some((window, event)) = self.host.queue.pop_front() {
            if self.host.windows.contains_key(&window) {
                self.handler.event(&mut self.host, window, event);
            }
        }
    }
}

#[cfg(test)]
#[path = "script_tests.rs"]
mod tests;
