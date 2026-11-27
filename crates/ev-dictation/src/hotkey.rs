//! Global hold-to-talk on left Option + Space, through a session event tap.
//!
//! The tap swallows the Space that starts a hold (Option-Space would type a
//! non-breaking space) and its repeats and release; everything else passes.
//! The detector and its decisions are portable; the tap itself is not.

use crate::sys;

/// What the user did with the hotkey.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gesture {
    Start,
    Finish,
    Cancel,
}

/// A keyboard event, reduced to what the detector needs.
#[derive(Debug, Clone, Copy)]
pub enum KeyEvent {
    Down {
        keycode: u16,
        is_repeat: bool,
        flags: u64,
    },
    Up {
        keycode: u16,
    },
    ModifiersChanged {
        flags: u64,
    },
}

/// What the tap does with one keyboard event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    pub swallow: bool,
    pub gesture: Option<Gesture>,
}

impl Decision {
    const PASS: Self = Self {
        swallow: false,
        gesture: None,
    };
    const SWALLOW: Self = Self {
        swallow: true,
        gesture: None,
    };
    fn swallow(gesture: Gesture) -> Self {
        Self {
            swallow: true,
            gesture: Some(gesture),
        }
    }
}

#[derive(Default)]
pub struct HoldDetector {
    holding: bool,
    /// A swallowed press must have its repeats and release swallowed too,
    /// or the app sees a key that never went down.
    space_swallowed: bool,
    escape_swallowed: bool,
}

impl HoldDetector {
    pub fn on_key(&mut self, event: KeyEvent) -> Decision {
        self.on_key_when(event, || !ev_voice::audio::room_owns_microphone())
    }

    fn on_key_when(&mut self, event: KeyEvent, can_start: impl FnOnce() -> bool) -> Decision {
        match event {
            KeyEvent::Down {
                keycode: sys::KEY_SPACE,
                ..
            } if self.space_swallowed => Decision::SWALLOW,
            KeyEvent::Down {
                keycode: sys::KEY_SPACE,
                is_repeat: false,
                flags,
            } if left_option_only(flags) && can_start() => {
                self.holding = true;
                self.space_swallowed = true;
                Decision::swallow(Gesture::Start)
            }
            KeyEvent::Down {
                keycode: sys::KEY_ESCAPE,
                ..
            } if self.escape_swallowed => Decision::SWALLOW,
            KeyEvent::Down {
                keycode: sys::KEY_ESCAPE,
                ..
            } if self.holding => {
                self.holding = false;
                self.escape_swallowed = true;
                Decision::swallow(Gesture::Cancel)
            }
            KeyEvent::Up {
                keycode: sys::KEY_SPACE,
            } if self.space_swallowed => {
                self.space_swallowed = false;
                Decision {
                    swallow: true,
                    gesture: std::mem::take(&mut self.holding).then_some(Gesture::Finish),
                }
            }
            KeyEvent::Up {
                keycode: sys::KEY_ESCAPE,
            } if self.escape_swallowed => {
                self.escape_swallowed = false;
                Decision::SWALLOW
            }
            KeyEvent::ModifiersChanged { flags }
                if self.holding && flags & sys::NX_DEVICELALTKEYMASK == 0 =>
            {
                self.holding = false;
                Decision {
                    swallow: false,
                    gesture: Some(Gesture::Finish),
                }
            }
            _ => Decision::PASS,
        }
    }

    /// Forgets all key state after the tap missed events; a hold in
    /// progress finishes, since its release may never arrive.
    pub fn reset(&mut self) -> Option<Gesture> {
        let holding = self.holding;
        *self = Self::default();
        holding.then_some(Gesture::Finish)
    }
}

fn left_option_only(flags: u64) -> bool {
    let other_modifiers = sys::kCGEventFlagMaskCommand
        | sys::kCGEventFlagMaskControl
        | sys::kCGEventFlagMaskShift
        | sys::kCGEventFlagMaskSecondaryFn;
    let option_sides = flags & (sys::NX_DEVICELALTKEYMASK | sys::NX_DEVICERALTKEYMASK);
    flags & sys::kCGEventFlagMaskAlternate != 0
        && flags & other_modifiers == 0
        && option_sides == sys::NX_DEVICELALTKEYMASK
}

#[cfg(target_os = "macos")]
mod tap {
    #![allow(unsafe_code)]

    use super::{Decision, Gesture, HoldDetector, KeyEvent};
    use crate::{coordinator::Msg, log, sys};
    use std::{
        cell::{Cell, RefCell},
        ffi::c_void,
        sync::{
            atomic::{AtomicBool, AtomicU64, Ordering},
            mpsc::Sender,
        },
    };

    /// Delay samples per debug line: a write per keystroke would perturb the
    /// very latency it measures, and every app waits on this thread.
    const SAMPLES: usize = 500;

    /// State the C callback reaches through its `info` pointer.
    struct Tap {
        port: Cell<sys::CFMachPortRef>,
        detector: RefCell<HoldDetector>,
        outbox: Sender<Msg>,
        /// While dictation is off every event passes through untouched.
        enabled: &'static AtomicBool,
        /// Bumped on every setting change, so an off/on flip is caught even
        /// when no key event arrives while it is off.
        epoch: &'static AtomicU64,
        seen_epoch: Cell<u64>,
        /// Callback-to-now delays, reported per window under `EV_DICTATION_DEBUG`.
        delays: RefCell<Vec<u64>>,
    }

    impl Tap {
        fn send(&self, gesture: Gesture) {
            if log::debug_enabled() {
                log::write(&format!("gesture {gesture:?}"));
            }
            let _ = self.outbox.send(Msg::Hotkey {
                gesture,
                epoch: self.seen_epoch.get(),
            });
        }

        /// Forgets key state when the setting flips: a hold the user
        /// cancelled must not finish into a new dictation.
        fn sync_enabled(&self) -> bool {
            let epoch = self.epoch.load(Ordering::Relaxed);
            if epoch != self.seen_epoch.get() {
                self.seen_epoch.set(epoch);
                self.detector.borrow_mut().reset();
            }
            self.enabled.load(Ordering::Relaxed)
        }

        fn sample_delay(&self, waited: u64) {
            if !log::debug_enabled() {
                return;
            }
            let mut delays = self.delays.borrow_mut();
            delays.push(waited);
            if delays.len() < SAMPLES {
                return;
            }
            delays.sort_unstable();
            let p99 = delays[delays.len() * 99 / 100];
            let max = *delays.last().expect("a full window");
            log::write(&format!("tap delay n={SAMPLES} p99={p99}ns max={max}ns"));
            delays.clear();
        }
    }

    /// Reads a keyboard event; `None` for our own and non-keyboard events.
    ///
    /// # Safety
    ///
    /// `event` must be a valid event of `kind`, as handed to a tap callback.
    unsafe fn read_key_event(kind: u32, event: sys::CGEventRef) -> Option<KeyEvent> {
        // SAFETY: the caller guarantees `event` is valid.
        unsafe {
            let mark = sys::CGEventGetIntegerValueField(event, sys::kCGEventSourceUserData);
            if mark == crate::typist::EVENT_MARK {
                return None;
            }
            let keycode = u16::try_from(sys::CGEventGetIntegerValueField(
                event,
                sys::kCGKeyboardEventKeycode,
            ))
            .ok()?;
            let flags = sys::CGEventGetFlags(event);
            match kind {
                sys::kCGEventKeyDown => Some(KeyEvent::Down {
                    keycode,
                    is_repeat: sys::CGEventGetIntegerValueField(
                        event,
                        sys::kCGKeyboardEventAutorepeat,
                    ) != 0,
                    flags,
                }),
                sys::kCGEventKeyUp => Some(KeyEvent::Up { keycode }),
                sys::kCGEventFlagsChanged => Some(KeyEvent::ModifiersChanged { flags }),
                _ => None,
            }
        }
    }

    extern "C" fn on_tap_event(
        _proxy: *mut c_void,
        kind: u32,
        event: sys::CGEventRef,
        info: *mut c_void,
    ) -> sys::CGEventRef {
        // SAFETY: `info` is the `Tap` leaked by `install`, and this callback
        // runs only on the tap's own thread, so the cells are never shared.
        let tap = unsafe { &*info.cast::<Tap>() };
        if matches!(
            kind,
            sys::kCGEventTapDisabledByTimeout | sys::kCGEventTapDisabledByUserInput
        ) {
            // SAFETY: the port is valid for the life of the process.
            unsafe { sys::CGEventTapEnable(tap.port.get(), true) };
            if tap.sync_enabled()
                && let Some(gesture) = tap.detector.borrow_mut().reset()
            {
                tap.send(gesture);
            }
            return event;
        }
        if !tap.sync_enabled() {
            return event;
        }
        if log::debug_enabled() {
            tap.sample_delay(sys::uptime_nanos().saturating_sub(sys::event_timestamp(event)));
        }
        // SAFETY: CoreGraphics hands the callback a valid event of `kind`.
        let Some(key_event) = (unsafe { read_key_event(kind, event) }) else {
            return event;
        };
        let decision: Decision = tap.detector.borrow_mut().on_key(key_event);
        if let Some(gesture) = decision.gesture {
            tap.send(gesture);
        }
        if decision.swallow {
            std::ptr::null_mut()
        } else {
            event
        }
    }

    /// Installs the tap on *this* thread's run loop, which must then run it.
    /// Fails without Accessibility access.
    pub fn install(
        outbox: Sender<Msg>,
        enabled: &'static AtomicBool,
        epoch: &'static AtomicU64,
    ) -> Result<(), &'static str> {
        let tap = Box::into_raw(Box::new(Tap {
            port: Cell::new(std::ptr::null_mut()),
            detector: RefCell::new(HoldDetector::default()),
            outbox,
            enabled,
            epoch,
            seen_epoch: Cell::new(epoch.load(Ordering::Relaxed)),
            delays: RefCell::new(Vec::with_capacity(SAMPLES)),
        }));
        let event_mask = (1 << sys::kCGEventKeyDown)
            | (1 << sys::kCGEventKeyUp)
            | (1 << sys::kCGEventFlagsChanged);
        // SAFETY: on success `tap`, the port and its run loop source are
        // intentionally leaked: the run loop calls back into them for the life
        // of the process. On failure each is invalidated or freed exactly once.
        unsafe {
            let port = sys::CGEventTapCreate(
                sys::kCGSessionEventTap,
                sys::kCGHeadInsertEventTap,
                sys::kCGEventTapOptionDefault,
                event_mask,
                on_tap_event,
                tap.cast(),
            );
            if port.is_null() {
                drop(Box::from_raw(tap));
                return Err("keyboard tap refused; grant Accessibility access");
            }
            (*tap).port.set(port);
            let source = sys::CFMachPortCreateRunLoopSource(std::ptr::null(), port, 0);
            if source.is_null() {
                sys::CFMachPortInvalidate(port);
                sys::CFRelease(port.cast_const());
                drop(Box::from_raw(tap));
                return Err("keyboard tap could not join the run loop");
            }
            sys::CFRunLoopAddSource(
                sys::CFRunLoopGetCurrent(),
                source,
                sys::kCFRunLoopCommonModes,
            );
            sys::CGEventTapEnable(port, true);
        }
        Ok(())
    }

    #[cfg(test)]
    mod cancellation_tests;

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::hotkey::tests::started;

        pub(super) fn a_tap() -> (
            Tap,
            &'static AtomicBool,
            &'static AtomicU64,
            std::sync::mpsc::Receiver<Msg>,
        ) {
            let enabled: &'static AtomicBool = Box::leak(Box::new(AtomicBool::new(true)));
            let epoch: &'static AtomicU64 = Box::leak(Box::new(AtomicU64::new(0)));
            let (outbox, inbox) = std::sync::mpsc::channel();
            (
                Tap {
                    port: Cell::new(std::ptr::null_mut()),
                    detector: RefCell::new(HoldDetector::default()),
                    outbox,
                    enabled,
                    epoch,
                    seen_epoch: Cell::new(0),
                    delays: RefCell::new(Vec::new()),
                },
                enabled,
                epoch,
                inbox,
            )
        }

        #[test]
        fn a_disabled_tap_forgets_the_hold_and_passes_every_event() {
            let (tap, enabled, epoch, inbox) = a_tap();
            assert!(tap.sync_enabled());
            started(&mut tap.detector.borrow_mut());
            enabled.store(false, Ordering::Relaxed);
            epoch.fetch_add(1, Ordering::Relaxed);
            assert!(!tap.sync_enabled(), "a disabled tap passes events");
            assert_eq!(
                tap.detector.borrow_mut().reset(),
                None,
                "the cancelled hold is dropped, not finished"
            );
            assert!(!tap.sync_enabled(), "a settled epoch is not a change");
            assert!(inbox.try_recv().is_err(), "disabling sends no gesture");
            enabled.store(true, Ordering::Relaxed);
            assert!(tap.sync_enabled());
        }

        #[test]
        fn reapplying_true_keeps_the_release_that_finishes_a_hold() {
            let (tap, enabled, epoch, _inbox) = a_tap();
            started(&mut tap.detector.borrow_mut());
            crate::update_enabled(enabled, epoch, true);
            assert!(tap.sync_enabled());
            assert_eq!(
                tap.detector.borrow_mut().on_key(KeyEvent::Up {
                    keycode: sys::KEY_SPACE,
                }),
                Decision {
                    swallow: true,
                    gesture: Some(Gesture::Finish)
                },
            );
        }

        #[test]
        fn an_off_and_on_flip_with_no_key_in_between_still_forgets_the_hold() {
            let (tap, _enabled, epoch, _inbox) = a_tap();
            started(&mut tap.detector.borrow_mut());
            // the setting went off and back on between two keystrokes, so the
            // flag reads true again; only the epoch tells the callback.
            epoch.fetch_add(1, Ordering::Relaxed);
            epoch.fetch_add(1, Ordering::Relaxed);
            assert!(tap.sync_enabled());
            assert_eq!(
                tap.detector.borrow_mut().on_key(KeyEvent::Up {
                    keycode: sys::KEY_SPACE
                }),
                Decision::PASS,
                "no swallowed key is left behind"
            );
        }

        #[test]
        fn tap_delays_are_reported_per_window_not_per_keystroke() {
            let (tap, _enabled, _epoch, _inbox) = a_tap();
            for delay in 0..SAMPLES as u64 {
                tap.sample_delay(delay);
            }
            assert!(
                tap.delays.borrow().is_empty(),
                "a full window reports once and clears"
            );
        }
    }
}

#[cfg(target_os = "macos")]
pub use tap::install;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const LEFT: u64 = sys::kCGEventFlagMaskAlternate | sys::NX_DEVICELALTKEYMASK;
    const RIGHT: u64 = sys::kCGEventFlagMaskAlternate | sys::NX_DEVICERALTKEYMASK;
    const CAPS_LOCK: u64 = 0x0001_0000;

    fn down(keycode: u16, flags: u64) -> KeyEvent {
        KeyEvent::Down {
            keycode,
            is_repeat: false,
            flags,
        }
    }
    fn repeat(keycode: u16, flags: u64) -> KeyEvent {
        KeyEvent::Down {
            keycode,
            is_repeat: true,
            flags,
        }
    }
    fn up(keycode: u16) -> KeyEvent {
        KeyEvent::Up { keycode }
    }
    fn modifiers(flags: u64) -> KeyEvent {
        KeyEvent::ModifiersChanged { flags }
    }
    pub(crate) fn started(detector: &mut HoldDetector) {
        assert_eq!(
            detector.on_key(down(sys::KEY_SPACE, LEFT)),
            Decision::swallow(Gesture::Start)
        );
    }

    #[test]
    fn a_voice_room_leaves_the_hotkey_to_the_frontmost_app() {
        let mut detector = HoldDetector::default();
        for event in [
            down(sys::KEY_SPACE, LEFT),
            repeat(sys::KEY_SPACE, LEFT),
            up(sys::KEY_SPACE),
        ] {
            assert_eq!(detector.on_key_when(event, || false), Decision::PASS);
        }
        started(&mut detector);
        // a call that wins a race after the swallowed press must leave its
        // matching release swallowed. the worker arbitrates the actual lease.
        assert!(detector.on_key_when(up(sys::KEY_SPACE), || false).swallow);
    }

    #[test]
    fn hold_and_release_space() {
        let mut detector = HoldDetector::default();
        started(&mut detector);
        assert_eq!(
            detector.on_key(repeat(sys::KEY_SPACE, LEFT)),
            Decision::SWALLOW
        );
        assert_eq!(
            detector.on_key(up(sys::KEY_SPACE)),
            Decision::swallow(Gesture::Finish)
        );
        assert_eq!(detector.on_key(down(sys::KEY_SPACE, 0)), Decision::PASS);
    }

    #[test]
    fn releasing_option_first_finishes_and_still_eats_the_space_release() {
        let mut detector = HoldDetector::default();
        started(&mut detector);
        assert_eq!(
            detector.on_key(modifiers(0)),
            Decision {
                swallow: false,
                gesture: Some(Gesture::Finish)
            }
        );
        assert_eq!(
            detector.on_key(repeat(sys::KEY_SPACE, 0)),
            Decision::SWALLOW
        );
        assert_eq!(detector.on_key(up(sys::KEY_SPACE)), Decision::SWALLOW);
    }

    #[test]
    fn escape_cancels_once_and_swallows_its_repeats_and_release() {
        let mut detector = HoldDetector::default();
        assert_eq!(detector.on_key(down(sys::KEY_ESCAPE, 0)), Decision::PASS);
        assert_eq!(detector.on_key(up(sys::KEY_ESCAPE)), Decision::PASS);
        started(&mut detector);
        assert_eq!(
            detector.on_key(down(sys::KEY_ESCAPE, LEFT)),
            Decision::swallow(Gesture::Cancel)
        );
        assert_eq!(
            detector.on_key(repeat(sys::KEY_ESCAPE, LEFT)),
            Decision::SWALLOW
        );
        assert_eq!(
            detector.on_key(modifiers(0)),
            Decision::PASS,
            "no second gesture"
        );
        assert_eq!(detector.on_key(up(sys::KEY_ESCAPE)), Decision::SWALLOW);
        assert_eq!(detector.on_key(up(sys::KEY_SPACE)), Decision::SWALLOW);
    }

    #[test]
    fn other_keys_and_idle_modifier_changes_pass() {
        let mut detector = HoldDetector::default();
        assert_eq!(detector.on_key(modifiers(LEFT)), Decision::PASS);
        assert_eq!(detector.on_key(modifiers(0)), Decision::PASS);
        started(&mut detector);
        assert_eq!(detector.on_key(down(0, LEFT)), Decision::PASS);
        assert_eq!(detector.on_key(up(0)), Decision::PASS);
    }

    #[test]
    fn rejects_right_option_extra_modifiers_and_repeats() {
        let mut detector = HoldDetector::default();
        for flags in [
            RIGHT,
            LEFT | RIGHT,
            LEFT | sys::kCGEventFlagMaskCommand,
            LEFT | sys::kCGEventFlagMaskShift,
        ] {
            assert_eq!(detector.on_key(down(sys::KEY_SPACE, flags)), Decision::PASS);
        }
        assert_eq!(
            detector.on_key(repeat(sys::KEY_SPACE, LEFT)),
            Decision::PASS
        );
    }

    #[test]
    fn caps_lock_does_not_block_the_hotkey() {
        let mut detector = HoldDetector::default();
        assert_eq!(
            detector.on_key(down(sys::KEY_SPACE, LEFT | CAPS_LOCK)),
            Decision::swallow(Gesture::Start)
        );
    }

    #[test]
    fn reset_finishes_a_hold_and_forgets_swallowed_keys() {
        let mut detector = HoldDetector::default();
        assert_eq!(detector.reset(), None);
        started(&mut detector);
        assert_eq!(detector.reset(), Some(Gesture::Finish));
        assert_eq!(detector.on_key(up(sys::KEY_SPACE)), Decision::PASS);
        assert_eq!(
            detector.on_key(down(sys::KEY_SPACE, LEFT)),
            Decision::swallow(Gesture::Start),
            "a reset leaves no swallowed keys behind"
        );
    }
}
