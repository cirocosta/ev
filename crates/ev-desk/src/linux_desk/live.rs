use std::io;
use std::time::{Duration, Instant};

use ev_draw::linux_egl::{SdlEvent, SdlSize};
use ev_host::{
    Button, Event, Host, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, Script, Scroll,
    ScrollUnit, TextEvent, WindowId, code,
};
use ev_ui::{App, Driver};

use super::presenter::Preview;
use crate::app::Desk;

pub(super) type PreviewScript<A = Desk> = Script<Driver<A, Preview>>;

const KMOD_MODE: u16 = 0x4000; // SDL AltGr
/// The time between frames if the display does not say.
const UNKNOWN_REFRESH: Duration = Duration::from_nanos(8_333_333);

// keep a fixed phase across late wakes and skip missed slots.
fn next_demand(previous: Instant, now: Instant, interval: Duration) -> Instant {
    let late = now.saturating_duration_since(previous);
    #[allow(clippy::cast_possible_truncation)] // bounded by the interval
    let elapsed_in_slot = (late.as_nanos() % interval.as_nanos()) as u64;
    #[allow(clippy::unchecked_time_subtraction)] // the remainder is below the interval
    let until_next = interval - Duration::from_nanos(elapsed_in_slot);
    now + until_next
}

pub(super) fn run(script: &mut PreviewScript, window: WindowId) -> io::Result<()> {
    let mut last = Instant::now();
    let mut next_frame = last;
    let mut visible = true;
    let mut held = None;
    let mut copied = script.host().clipboard_writes();
    loop {
        let mut wake_at = last + Duration::from_secs(300);
        if let Some(delay) = script.next_timer_delay() {
            wake_at = wake_at.min(last + delay);
        }
        if visible && script.handler().presenter().can_build() && frame_requested(script, window) {
            wake_at = wake_at.min(next_frame);
        }
        // service one event, then check timers and frames even during an input burst.
        let remaining = wake_at.saturating_duration_since(Instant::now());
        let timeout = remaining.as_nanos().div_ceil(1_000_000).min(300_000) as i32;
        let native = script.handler().presenter().window_event(timeout)?;
        let now = Instant::now();
        script.advance(now - last);
        last = now;
        if let Some(native) = native {
            if matches!(native.event, SdlEvent::Close) {
                break;
            }
            if !surface_event(script, window, &native.event, &mut visible)? {
                let stamped = script.host().now();
                let modifiers = sdl_modifiers(native.modifiers);
                if let Some(event) = input(script, &native.event, modifiers, stamped, &mut held) {
                    script.send(window, event);
                }
            }
        }
        script.wake_pending();
        // swaps do not wait for the display, so the loop keeps its pace. the
        // rate changes with the mode, and with the monitor the window is on.
        let interval = script.handler().presenter().refresh_interval();
        let interval = interval.unwrap_or(UNKNOWN_REFRESH);
        script.set_refresh_interval(interval);
        let built = frame(script, window, visible, now >= next_frame)?;
        // cursor changes aren't gated on a free graphics packet.
        if let Some(w) = script.window(window) {
            script.handler().presenter().set_cursor(w.cursor());
        }
        if built {
            let host = script.host();
            let writes = host.clipboard_writes();
            if writes != copied {
                copied = writes;
                if let Some(text) = &host.clipboard
                    && let Err(error) = script.handler().presenter().publish_copy(text)
                {
                    eprintln!("Linux clipboard copy failed: {error}");
                }
            }
            next_frame = next_demand(next_frame, now, interval);
        }
    }
    script.handler().presenter().reap()?;
    Ok(())
}

/// Handles what happens to the window itself. False for any other event.
pub(super) fn surface_event<A: App>(
    script: &mut PreviewScript<A>,
    window: WindowId,
    event: &SdlEvent,
    visible: &mut bool,
) -> io::Result<bool> {
    match *event {
        SdlEvent::Reveal => {
            *visible = true;
            script.send(window, Event::Visibility(true));
            let size = script.handler().presenter().dimensions();
            configure(script, window, size, true)?;
        }
        SdlEvent::Hide => {
            *visible = false;
            script.handler_mut().presenter_mut().configure(None)?;
            script.send(window, Event::Visibility(false));
        }
        SdlEvent::Resize(size) if *visible => configure(script, window, size, false)?,
        // the window lost pixels, so draw even an unchanged frame.
        SdlEvent::Expose if *visible => {
            script.handler_mut().force_present();
            request_frame(script, window);
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// Collects finished frames, and builds the next one if it is `due`, wanted
/// and has room.
pub(super) fn frame<A: App>(
    script: &mut PreviewScript<A>,
    window: WindowId,
    visible: bool,
    due: bool,
) -> io::Result<bool> {
    if script.handler().presenter().reap()? && visible {
        script.handler_mut().force_present();
        request_frame(script, window);
    }
    Ok(visible
        && due
        && script.handler().presenter().can_build()
        && frame_requested(script, window)
        && script.frame_now(window))
}

fn frame_requested<A: App>(script: &PreviewScript<A>, window: WindowId) -> bool {
    script
        .window(window)
        .is_some_and(ev_host::ScriptWindow::frame_requested)
}

pub(super) fn request_frame<A: App>(script: &mut PreviewScript<A>, window: WindowId) {
    if let Some(w) = script.host_mut().window(window) {
        w.request_frame();
    }
}

fn input(
    script: &PreviewScript,
    event: &SdlEvent,
    modifiers: Modifiers,
    stamped: ev_host::Time,
    held: &mut Option<Button>,
) -> Option<Event> {
    Some(match *event {
        SdlEvent::Focus(focus) => {
            if !focus {
                *held = None;
            }
            Event::Focus(focus)
        }
        SdlEvent::Text(ref text) => {
            Event::Text(TextEvent::Commit(text.as_str().to_owned()), stamped)
        }
        SdlEvent::Key { .. } => Event::Key(key_input(script.handler(), event, stamped)?),
        SdlEvent::Motion(x, y) => {
            let mut pointer = Pointer::new(PointerKind::Moved, point((x, y)))
                .with_modifiers(modifiers)
                .with_time(stamped);
            pointer.button = *held;
            Event::Pointer(pointer)
        }
        SdlEvent::Button {
            down,
            button,
            clicks,
            at,
        } => {
            let button = match button {
                1 => Button::Left,
                3 => Button::Right,
                n => Button::Other(n),
            };
            *held = down.then_some(button);
            let kind = if down {
                PointerKind::Down
            } else {
                PointerKind::Up
            };
            Event::Pointer(
                Pointer::new(kind, point(at))
                    .with_button(button)
                    .with_clicks(clicks)
                    .with_modifiers(modifiers)
                    .with_time(stamped),
            )
        }
        SdlEvent::Wheel { delta, at } => Event::Scroll(
            Scroll::new(delta, ScrollUnit::Lines)
                .with_position(point(at))
                .with_modifiers(modifiers)
                .with_time(stamped),
        ),
        _ => return None,
    })
}

/// Translates an SDL key for the focused Desk window, without generating text.
#[must_use]
pub fn key_input<P: ev_ui::Presenter>(
    driver: &Driver<Desk, P>,
    event: &SdlEvent,
    stamped: ev_host::Time,
) -> Option<KeyEvent> {
    let SdlEvent::Key {
        down,
        scancode,
        symbol,
        repeat,
        modifiers: raw,
    } = *event
    else {
        return None;
    };
    let modifiers = sdl_modifiers(raw);
    let (key, code, modifiers) = if let Some((key, code)) =
        edit_key(symbol).or_else(|| terminal_shortcut(symbol, scancode, raw))
    {
        (key, code, modifiers)
    } else if raw & KMOD_MODE != 0 {
        return None;
    } else if let Some((key, code)) = control_edit(symbol, modifiers) {
        (key, code, modifiers)
    } else {
        if !copy_symbol(symbol, modifiers) {
            return None;
        }
        let normal_copy = driver.focused_node_id().is_some_and(|focus| {
            !driver
                .app()
                .terms()
                .iter()
                .any(|tab| tab.view().presented_id() == focus)
        });
        copy_key(symbol, modifiers, normal_copy)?
    };
    let mut key = KeyEvent::new(if down { KeyState::Down } else { KeyState::Up }, key)
        .with_code(code)
        .with_modifiers(modifiers)
        .with_time(stamped);
    key.repeat = repeat;
    Some(key)
}

fn configure<A: App>(
    script: &mut PreviewScript<A>,
    window: WindowId,
    size: SdlSize,
    repair: bool,
) -> io::Result<()> {
    if size.logical != size.pixels {
        return Err(io::Error::other(
            "the Linux X11 preview only supports 1x scale",
        ));
    }
    let (w, h) = size.pixels;
    let pixels = (w > 0 && h > 0).then_some(size.pixels);
    let changed = script.handler_mut().presenter_mut().configure(pixels)?;
    if pixels.is_some() {
        if changed {
            script.send(
                window,
                Event::Resized {
                    size: point(size.logical),
                    scale: 1.0,
                },
            );
        } else if repair {
            request_frame(script, window);
        }
    }
    Ok(())
}

#[allow(clippy::cast_precision_loss)] // SDL pixel positions only span the window.
fn point(at: (i32, i32)) -> (f32, f32) {
    (at.0 as f32, at.1 as f32)
}

// Physical/layout-independent editing subset. Printable keys are left
// entirely to SDL_TEXTINPUT, never inferred or inserted twice here.
// SDL2 keycodes > ASCII set the scancode mask on USB usage values.
fn edit_key(symbol: i32) -> Option<(Key, u16)> {
    const SC: i32 = 1 << 30;
    let special = match symbol {
        8 => (Key::Backspace, code::BACKSPACE),
        9 => (Key::Tab, code::TAB),
        13 => (Key::Enter, code::RETURN),
        27 => (Key::Escape, code::ESCAPE),
        127 => (Key::Delete, code::FORWARD_DELETE),
        _ if symbol & SC != 0 => match symbol & !SC {
            74 => (Key::Home, code::HOME),
            75 => (Key::PageUp, code::PAGE_UP),
            77 => (Key::End, code::END),
            78 => (Key::PageDown, code::PAGE_DOWN),
            79 => (Key::Right, code::ARROW_RIGHT),
            80 => (Key::Left, code::ARROW_LEFT),
            81 => (Key::Down, code::ARROW_DOWN),
            82 => (Key::Up, code::ARROW_UP),
            88 => (Key::Enter, code::KEYPAD_ENTER),
            _ => return None,
        },
        _ => return None,
    };
    // Keycode never receives printable input in this subset.
    Some(special)
}

fn terminal_shortcut(symbol: i32, scancode: i32, modifiers: u16) -> Option<(Key, u16)> {
    const SDL_SCANCODE_GRAVE: i32 = 53;
    let physical_grave = scancode == SDL_SCANCODE_GRAVE;
    if (!physical_grave && symbol != i32::from(b'`'))
        || modifiers & KMOD_MODE != 0
        || sdl_modifiers(modifiers) != Modifiers::CTRL
    {
        return None;
    }
    // Desk tries the layout character first, then the physical key.
    let code = if physical_grave {
        code::BACKQUOTE
    } else {
        code::UNKNOWN
    };
    let key = char::from_u32(symbol.cast_unsigned())
        .filter(|c| !c.is_control())
        .map_or(Key::Other(code), Key::char);
    Some((key, code))
}

// keep layout letters as raw Ctrl keys: the focused field or terminal
// decides what they mean.
fn control_edit(symbol: i32, modifiers: Modifiers) -> Option<(Key, u16)> {
    let letter = u8::try_from(symbol).ok()?.to_ascii_lowercase();
    let code = match letter {
        b'a' if modifiers == Modifiers::CTRL => code::A,
        b'v' if modifiers == Modifiers::CTRL => code::V,
        b'x' if modifiers == Modifiers::CTRL => code::X,
        b'z' if modifiers == Modifiers::CTRL || modifiers == Modifiers::CTRL | Modifiers::SHIFT => {
            code::Z
        }
        _ => return None,
    };
    Some((Key::char(char::from(letter)), code))
}

fn copy_symbol(symbol: i32, modifiers: Modifiers) -> bool {
    matches!(symbol, 67 | 99)
        && (modifiers == Modifiers::META
            || modifiers == Modifiers::CTRL
            || modifiers == Modifiers::CTRL | Modifiers::SHIFT)
}

fn copy_key(symbol: i32, modifiers: Modifiers, normal_copy: bool) -> Option<(Key, u16, Modifiers)> {
    if !copy_symbol(symbol, modifiers) {
        return None;
    }
    let modifiers = if modifiers == Modifiers::CTRL && !normal_copy {
        // Keep the terminal interrupt, even when its grid has a selection.
        Modifiers::CTRL
    } else {
        Modifiers::META
    };
    Some((Key::char('c'), code::C, modifiers))
}

fn sdl_modifiers(bits: u16) -> Modifiers {
    let mut modifiers = Modifiers::NONE;
    for (mask, flag) in [
        (0x0003, Modifiers::SHIFT),
        (0x00c0, Modifiers::CTRL),
        (0x0300, Modifiers::ALT),
        (0x0c00, Modifiers::META),
    ] {
        if bits & mask != 0 {
            modifiers |= flag;
        }
    }
    modifiers
}

#[cfg(test)]
mod tests {
    use super::{Key, Modifiers, code, copy_key, edit_key, next_demand};

    #[test]
    fn escape_is_a_desk_key() {
        assert_eq!(edit_key(27), Some((Key::Escape, code::ESCAPE)));
    }

    #[test]
    fn desktop_copy_preserves_terminal_interrupt_and_plain_text_events() {
        let c = i32::from(b'c');
        assert_eq!(
            copy_key(c, Modifiers::CTRL, true).unwrap().2,
            Modifiers::META
        );
        assert_eq!(
            copy_key(c, Modifiers::CTRL, false).unwrap().2,
            Modifiers::CTRL
        );
        assert_eq!(
            copy_key(c, Modifiers::CTRL | Modifiers::SHIFT, false)
                .unwrap()
                .2,
            Modifiers::META
        );
        assert!(copy_key(c, Modifiers::NONE, true).is_none());
        assert!(copy_key(c, Modifiers::ALT, true).is_none());
    }

    #[test]
    fn terminal_shortcut_matches_layout_or_physical_grave_without_consuming_text() {
        use crate::keys::{Action, Keys};
        use crate::shortcuts::Focus;
        use ev_host::{KeyEvent, KeyState};

        let keys = Keys::defaults();
        let ctrl = 0x0040;
        for (symbol, scan, hardware) in [
            ('`', 53, code::BACKQUOTE),
            ('§', 53, code::BACKQUOTE),
            ('`', 46, code::UNKNOWN),
        ] {
            let (key, code) = super::terminal_shortcut(symbol as i32, scan, ctrl).unwrap();
            assert_eq!((key, code), (Key::char(symbol), hardware));
            let press = KeyEvent::new(KeyState::Down, key)
                .with_code(code)
                .with_modifiers(Modifiers::CTRL);
            assert_eq!(
                keys.action(&press, Focus::default()),
                Some(Action::OpenTerminal)
            );
        }
        let grave = i32::from(b'`');
        // plain, Shift, Ctrl+Alt, and SDL's AltGr mode.
        for modifiers in [0, 0x0001, ctrl | 0x0100, ctrl | 0x4000] {
            assert!(super::terminal_shortcut(grave, 53, modifiers).is_none());
        }
        assert!(super::terminal_shortcut(i32::from(b'c'), 6, ctrl).is_none());
    }
    use std::time::{Duration, Instant};

    #[test]
    fn late_demand_does_not_shift_phase_or_replay_missed_slots() {
        for hz in [60, 120, 144, 240] {
            let slot = Duration::from_nanos(1_000_000_000 / hz);
            let start = Instant::now();
            let one = next_demand(start, start, slot);
            assert_eq!(one, start + slot);
            let late = one + Duration::from_millis(1);
            let two = next_demand(one, late, slot);
            assert_eq!(two, start + 2 * slot);
            let after_idle = start + 10_000 * slot + Duration::from_millis(3);
            assert_eq!(next_demand(two, after_idle, slot), start + 10_001 * slot);
            assert_eq!(next_demand(two, two, slot), start + 3 * slot);
        }
    }

    #[test]
    fn a_new_rate_holds_from_the_first_frame_after_it() {
        let slots = [60, 120, 144, 240].map(|hz| Duration::from_nanos(1_000_000_000 / hz));
        for old in slots {
            for new in slots {
                // the frame that was already due keeps its time.
                let start = Instant::now();
                let due = next_demand(start, start, old);
                assert_eq!(due, start + old);
                let next = next_demand(due, due, new);
                assert_eq!(next, due + new);
                assert_eq!(next_demand(next, next, new), due + 2 * new);
            }
        }
    }
}
