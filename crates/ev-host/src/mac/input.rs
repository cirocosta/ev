//! Keys and text input.
//!
//! Contract: with no `TextInput` set, a key goes straight to the handler
//! as a `Key` event that carries the text it types. With one set, a
//! key down first goes through the input method (`interpretKeyEvents:`),
//! so that dead keys, the accent menu and CJK composition work:
//!
//! - if the input method took the key (it inserted or marked text, or a
//!   composition was already open), the handler gets only `Text` events,
//!   and no key up either;
//! - otherwise (arrows, Enter, Ctrl combinations) the handler gets a `Key`
//!   event with no text.
//!
//! A command-key combination skips the input method: a menu item may
//! claim it, else the handler sees it as a `Key` event. `AppKit` may not
//! send the matching key up.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AllocAnyThread, DefinedClass, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags};
use objc2_foundation::{
    NSArray, NSAttributedString, NSNotFound, NSPoint, NSRange, NSRangePointer, NSRect, NSSize,
    NSString,
};

use super::view::EvView;
use super::window::WindowShared;
use crate::{Event, Key, KeyEvent, KeyState, Modifiers, TextEvent, TextInput};

/// Composition in progress: the marked text and where it sits.
pub(super) struct Marked {
    text: String,
    /// UTF-16 offset of the marked text in `TextInput::text`.
    start: usize,
    /// Selected range inside the marked text.
    selection: (usize, usize),
}

/// Turns the input method on or off and keeps it in step with the caret.
pub(super) fn update(view: &EvView, shared: &WindowShared, input: Option<TextInput>) {
    let on = input.is_some();
    *shared.input.borrow_mut() = input;
    let Some(context) = view.inputContext() else {
        return;
    };
    if on {
        // the candidate window follows the caret: tell AppKit it moved.
        context.invalidateCharacterCoordinates();
    } else if shared.marked.borrow_mut().take().is_some() {
        context.discardMarkedText();
    }
}

/// `AppKit` modifier flags as the handler's.
pub(super) fn modifiers(flags: NSEventModifierFlags) -> Modifiers {
    let mut out = Modifiers::NONE;
    for (theirs, ours) in [
        (NSEventModifierFlags::Shift, Modifiers::SHIFT),
        (NSEventModifierFlags::Control, Modifiers::CTRL),
        (NSEventModifierFlags::Option, Modifiers::ALT),
        (NSEventModifierFlags::Command, Modifiers::META),
    ] {
        if flags.contains(theirs) {
            out |= ours;
        }
    }
    out
}

/// A key by its virtual key code, for the keys that have a name that does
/// not depend on the layout.
fn key_from_code(code: u16) -> Option<Key> {
    Some(match code {
        36 | 76 => Key::Enter,
        48 => Key::Tab,
        49 => Key::Space,
        51 => Key::Backspace,
        53 => Key::Escape,
        117 => Key::Delete,
        115 => Key::Home,
        119 => Key::End,
        116 => Key::PageUp,
        121 => Key::PageDown,
        123 => Key::Left,
        124 => Key::Right,
        125 => Key::Down,
        126 => Key::Up,
        122 => Key::F(1),
        120 => Key::F(2),
        99 => Key::F(3),
        118 => Key::F(4),
        96 => Key::F(5),
        97 => Key::F(6),
        98 => Key::F(7),
        100 => Key::F(8),
        101 => Key::F(9),
        109 => Key::F(10),
        103 => Key::F(11),
        111 => Key::F(12),
        55 | 54 => Key::Meta,
        56 | 60 => Key::Shift,
        58 | 61 => Key::Alt,
        59 | 62 => Key::Control,
        57 => Key::CapsLock,
        _ => return None,
    })
}

/// The modifier a modifier key code stands for.
fn modifier_of(key: Key) -> Modifiers {
    match key {
        Key::Meta => Modifiers::META,
        Key::Shift => Modifiers::SHIFT,
        Key::Alt => Modifiers::ALT,
        Key::Control => Modifiers::CTRL,
        _ => Modifiers::NONE,
    }
}

fn first_char(text: &NSString) -> Option<char> {
    text.to_string().chars().next()
}

/// The key of a key event: named by code, else a character key.
fn key_of(event: &NSEvent) -> Key {
    let code = event.keyCode();
    if let Some(key) = key_from_code(code) {
        return key;
    }
    let base = event
        .charactersByApplyingModifiers(NSEventModifierFlags::empty())
        .and_then(|s| first_char(&s));
    let typed = event.characters().and_then(|s| first_char(&s));
    match (base, typed) {
        (Some(base), Some(typed)) => Key::Char { base, typed },
        (Some(c), None) | (None, Some(c)) => Key::char(c),
        (None, None) => Key::Other(code),
    }
}

/// The text a key press types, if it types any: no control characters, no
/// function-key placeholders from the private use area.
fn typed_text(event: &NSEvent) -> Option<String> {
    let text = event.characters()?.to_string();
    let plain = |c: char| !c.is_control() && !('\u{f700}'..='\u{f8ff}').contains(&c);
    (!text.is_empty() && text.chars().all(plain)).then_some(text)
}

fn post_key(shared: &WindowShared, event: &NSEvent, state: KeyState, with_text: bool) {
    let modifiers = modifiers(event.modifierFlags());
    let command = modifiers.meta() || modifiers.ctrl();
    let text = (with_text && state == KeyState::Down && !command)
        .then(|| typed_text(event))
        .flatten();
    shared.post(Event::Key(KeyEvent {
        state,
        key: key_of(event),
        modifiers,
        repeat: event.isARepeat(),
        text,
    }));
}

/// `keyDown:`. See the module contract for the two paths.
pub(super) fn key_down(view: &EvView, event: &NSEvent) {
    let shared = view.ivars();
    if shared.input.borrow().is_none() {
        post_key(shared, event, KeyState::Down, true);
        return;
    }
    let was_composing = shared.marked.borrow().is_some();
    shared.touched.set(false);
    view.interpretKeyEvents(&NSArray::from_slice(&[event]));
    if shared.touched.replace(false) || was_composing {
        set_consumed(shared, event.keyCode(), true);
    } else {
        post_key(shared, event, KeyState::Down, false);
    }
}

/// Marks or clears a key code as taken by the input method. Codes above
/// 127 do not exist on Apple keyboards; they are never marked.
fn set_consumed(shared: &WindowShared, code: u16, taken: bool) -> bool {
    let Some(bit) = 1_u128.checked_shl(u32::from(code)) else {
        return false;
    };
    let before = shared.consumed.get();
    shared
        .consumed
        .set(if taken { before | bit } else { before & !bit });
    before & bit != 0
}

/// `keyUp:`.
pub(super) fn key_up(shared: &WindowShared, event: &NSEvent) {
    if !set_consumed(shared, event.keyCode(), false) {
        post_key(shared, event, KeyState::Up, false);
    }
}

/// `flagsChanged:`: a modifier key alone went down or up.
pub(super) fn flags_changed(shared: &WindowShared, event: &NSEvent) {
    let now = modifiers(event.modifierFlags());
    let before = shared.modifiers.replace(now);
    let key = key_of(event);
    let flag = modifier_of(key);
    // caps lock has no flag of ours: it reports each press as a down.
    let state = if flag.is_empty() || (now.contains(flag) && !before.contains(flag)) {
        KeyState::Down
    } else {
        KeyState::Up
    };
    shared.post(Event::Key(KeyEvent {
        state,
        key,
        modifiers: now,
        repeat: false,
        text: None,
    }));
}

/// `performKeyEquivalent:`. Takes command-key combinations only: a menu
/// item that claims the key wins, else the handler gets a `Key` event.
pub(super) fn key_equivalent(view: &EvView, event: &NSEvent) -> bool {
    if !modifiers(event.modifierFlags()).meta() {
        return false;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let claimed = NSApplication::sharedApplication(mtm)
        .mainMenu()
        .is_some_and(|menu| menu.performKeyEquivalent(event));
    if !claimed {
        post_key(view.ivars(), event, KeyState::Down, false);
    }
    true
}

/// The Rust string inside the `NSString` or `NSAttributedString` that
/// the input method passes as `id`.
pub(super) fn string_of(object: &AnyObject) -> String {
    if let Some(attributed) = object.downcast_ref::<NSAttributedString>() {
        attributed.string().to_string()
    } else if let Some(plain) = object.downcast_ref::<NSString>() {
        plain.to_string()
    } else {
        String::new()
    }
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The part of `text` between two UTF-16 offsets, clamped to the text.
fn utf16_slice(text: &str, start: usize, end: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let end = end.min(units.len());
    let start = start.min(end);
    String::from_utf16_lossy(&units[start..end])
}

fn range_is_set(range: NSRange) -> bool {
    range.location != NSNotFound.cast_unsigned()
}

fn not_found() -> NSRange {
    NSRange::new(NSNotFound.cast_unsigned(), 0)
}

/// `insertText:replacementRange:`: final text.
pub(super) fn insert_text(shared: &WindowShared, text: &str, replacement: NSRange) {
    shared.touched.set(true);
    let was_composing = shared.marked.borrow_mut().take().is_some();
    if text.is_empty() {
        if was_composing {
            shared.post(Event::Text(TextEvent::CancelCompose));
        }
        return;
    }
    let event = if !was_composing && range_is_set(replacement) {
        // the accent menu replaces the character it already inserted.
        let range = (
            replacement.location,
            replacement.location + replacement.length,
        );
        TextEvent::CommitReplacing {
            text: text.to_owned(),
            range,
        }
    } else {
        TextEvent::Commit(text.to_owned())
    };
    shared.post(Event::Text(event));
}

/// `setMarkedText:selectedRange:replacementRange:`: composition text.
pub(super) fn set_marked_text(shared: &WindowShared, text: String, selected: NSRange) {
    shared.touched.set(true);
    if text.is_empty() {
        if shared.marked.borrow_mut().take().is_some() {
            shared.post(Event::Text(TextEvent::CancelCompose));
        }
        return;
    }
    let len = utf16_len(&text);
    let start = match shared.marked.borrow().as_ref() {
        Some(marked) => marked.start,
        None => shared.input.borrow().as_ref().map_or(0, |i| i.selection.0),
    };
    let from = if range_is_set(selected) {
        selected.location.min(len)
    } else {
        len
    };
    let selection = (from, (from + selected.length).min(len));
    *shared.marked.borrow_mut() = Some(Marked {
        text: text.clone(),
        start,
        selection,
    });
    shared.post(Event::Text(TextEvent::Compose { text, selection }));
}

/// `unmarkText`: the input method accepts the marked text as it stands.
pub(super) fn unmark_text(shared: &WindowShared) {
    if let Some(marked) = shared.marked.borrow_mut().take() {
        shared.touched.set(true);
        shared.post(Event::Text(TextEvent::Commit(marked.text)));
    }
}

/// `markedRange`, in `TextInput::text` offsets.
pub(super) fn marked_range(shared: &WindowShared) -> NSRange {
    match shared.marked.borrow().as_ref() {
        Some(marked) => NSRange::new(marked.start, utf16_len(&marked.text)),
        None => not_found(),
    }
}

/// `selectedRange`, in `TextInput::text` offsets.
pub(super) fn selected_range(shared: &WindowShared) -> NSRange {
    if let Some(marked) = shared.marked.borrow().as_ref() {
        let (from, to) = marked.selection;
        return NSRange::new(marked.start + from, to - from);
    }
    match shared.input.borrow().as_ref() {
        Some(input) => NSRange::new(input.selection.0, input.selection.1 - input.selection.0),
        None => not_found(),
    }
}

/// `attributedSubstringForProposedRange:actualRange:`, from the text the
/// handler gave.
pub(super) fn substring(
    shared: &WindowShared,
    range: NSRange,
    actual: NSRangePointer,
) -> Option<Retained<NSAttributedString>> {
    let guard = shared.input.borrow();
    let input = guard.as_ref()?;
    let len = utf16_len(&input.text);
    let start = range.location.min(len);
    let end = (range.location.saturating_add(range.length)).min(len);
    if !actual.is_null() {
        // SAFETY: AppKit passes either null or a pointer to a writable
        // NSRange for the answer; null was ruled out above.
        unsafe { *actual = NSRange::new(start, end - start) };
    }
    let text = NSString::from_str(&utf16_slice(&input.text, start, end));
    Some(NSAttributedString::initWithString(
        NSAttributedString::alloc(),
        &text,
    ))
}

/// `firstRectForCharacterRange:actualRange:`: the caret rectangle the
/// handler last gave, in screen coordinates. `AppKit` asks between
/// frames, so it cannot wait for the handler.
pub(super) fn caret_rect(view: &EvView, range: NSRange, actual: NSRangePointer) -> NSRect {
    if !actual.is_null() {
        // SAFETY: as in `substring`: a non-null pointer from AppKit.
        unsafe { *actual = range };
    }
    let guard = view.ivars().input.borrow();
    let (Some(input), Some(window)) = (guard.as_ref(), view.window()) else {
        return NSRect::ZERO;
    };
    let rect = NSRect::new(
        NSPoint::new(f64::from(input.rect.x), f64::from(input.rect.y)),
        NSSize::new(f64::from(input.rect.width), f64::from(input.rect.height)),
    );
    window.convertRectToScreen(view.convertRect_toView(rect, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_keys_come_from_codes() {
        assert_eq!(key_from_code(36), Some(Key::Enter));
        assert_eq!(key_from_code(76), Some(Key::Enter));
        assert_eq!(key_from_code(126), Some(Key::Up));
        assert_eq!(key_from_code(122), Some(Key::F(1)));
        assert_eq!(key_from_code(111), Some(Key::F(12)));
        assert_eq!(key_from_code(56), Some(Key::Shift));
        // letters depend on the layout, so they have no code name.
        assert_eq!(key_from_code(0), None);
    }

    #[test]
    fn every_function_key_code_is_distinct() {
        let codes = [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111];
        for (i, code) in codes.into_iter().enumerate() {
            let n = u8::try_from(i + 1).expect("small");
            assert_eq!(key_from_code(code), Some(Key::F(n)));
        }
    }

    #[test]
    fn flags_map_to_modifiers() {
        let flags = NSEventModifierFlags::Shift | NSEventModifierFlags::Command;
        assert_eq!(modifiers(flags), Modifiers::SHIFT | Modifiers::META);
        assert_eq!(modifiers(NSEventModifierFlags::empty()), Modifiers::NONE);
        assert!(modifiers(NSEventModifierFlags::Option | NSEventModifierFlags::Control).alt());
    }

    #[test]
    fn utf16_offsets_count_code_units() {
        // 'a', a two-unit emoji, 'b'.
        let text = "a\u{1f600}b";
        assert_eq!(utf16_len(text), 4);
        assert_eq!(utf16_slice(text, 0, 1), "a");
        assert_eq!(utf16_slice(text, 1, 3), "\u{1f600}");
        assert_eq!(utf16_slice(text, 3, 99), "b");
        assert_eq!(utf16_slice(text, 9, 2), "");
    }
}
