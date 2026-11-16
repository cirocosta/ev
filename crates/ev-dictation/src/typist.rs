//! Types a revisable transcript into whatever has keyboard focus.
//!
//! Synthetic keystrokes reach every text field (native, web, Electron,
//! terminals) without touching the clipboard. Each preview is diffed against
//! what is already on screen, so a revised word costs a few backspaces.
use crate::sys;
use std::{thread, time::Duration};
use unicode_segmentation::UnicodeSegmentation;

/// Marks our own events so the hotkey tap lets them through.
pub const EVENT_MARK: i64 = 0x6469_6374; // "dict"
/// `CGEventKeyboardSetUnicodeString` accepts at most 20 UTF-16 units.
const MAX_UNITS_PER_EVENT: usize = 20;
/// Some apps (Electron, terminals) drop keys that arrive in one burst.
const KEY_INTERVAL: Duration = Duration::from_millis(2);

/// How to turn the text on screen into the latest transcript.
#[derive(Debug, PartialEq, Eq)]
pub struct Edit<'a> {
    /// Graphemes to delete from the end, one backspace each.
    pub backspaces: usize,
    /// Text to type after deleting.
    pub insert: &'a str,
}

pub fn diff<'a>(on_screen: &str, wanted: &'a str) -> Edit<'a> {
    let mut shared_bytes = 0;
    let pairs = on_screen
        .grapheme_indices(true)
        .zip(wanted.grapheme_indices(true));
    for ((offset, old), (_, new)) in pairs {
        if old != new {
            break;
        }
        shared_bytes = offset + old.len();
    }
    Edit {
        backspaces: on_screen[shared_bytes..].graphemes(true).count(),
        insert: &wanted[shared_bytes..],
    }
}

/// Line breaks would submit chat boxes and forms mid-dictation, so each
/// break and the spaces around it become one space.
pub fn single_line(text: &str) -> String {
    let mut line = String::with_capacity(text.len());
    let pieces = text
        .split(is_line_break)
        .map(str::trim)
        .filter(|piece| !piece.is_empty());
    for piece in pieces {
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(piece);
    }
    line
}

/// Unicode's mandatory breaks: LF, VT, FF, CR, NEL, LS and PS.
fn is_line_break(character: char) -> bool {
    matches!(
        character,
        '\n' | '\u{b}' | '\u{c}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

/// Splits text into key-event payloads without splitting a character.
fn payloads(text: &str) -> Vec<Vec<u16>> {
    let mut payloads = Vec::new();
    let mut current = Vec::with_capacity(MAX_UNITS_PER_EVENT);
    let mut buffer = [0_u16; 2];
    for character in text.chars() {
        let units = character.encode_utf16(&mut buffer);
        if current.len() + units.len() > MAX_UNITS_PER_EVENT {
            payloads.push(std::mem::take(&mut current));
        }
        current.extend_from_slice(units);
    }
    if !current.is_empty() {
        payloads.push(current);
    }
    payloads
}

/// Stops a revision at the first rejected keystroke, including erasure.
fn apply(edit: &Edit<'_>, mut post: impl FnMut(u16, &[u16]) -> bool) -> bool {
    for _ in 0..edit.backspaces {
        if !post(sys::KEY_DELETE, &[]) {
            return false;
        }
    }
    for payload in payloads(edit.insert) {
        if !post(0, &payload) {
            return false;
        }
    }
    true
}

fn apply_while(
    edit: &Edit<'_>,
    mut permitted: impl FnMut() -> bool,
    mut post: impl FnMut(u16, &[u16]) -> bool,
) -> bool {
    apply(edit, |key, text| permitted() && post(key, text))
}

fn revise(
    on_screen: &mut String,
    transcript: &str,
    permitted: impl FnMut() -> bool,
    post: impl FnMut(u16, &[u16]) -> bool,
) -> bool {
    let wanted = single_line(transcript);
    let edit = diff(on_screen, &wanted);
    if !apply_while(&edit, permitted, post) {
        return false;
    }
    *on_screen = wanted;
    true
}

pub struct Typist {
    source: sys::CGEventSourceRef,
    /// What this dictation has typed so far, as the field now shows it.
    on_screen: String,
}

impl Typist {
    pub fn new() -> Self {
        Self {
            source: sys::private_source(),
            on_screen: String::new(),
        }
    }

    /// Makes the dictated span read `transcript`.
    pub fn show(
        &mut self,
        transcript: &str,
        target_pid: Option<i32>,
        permitted: impl FnMut() -> bool,
    ) -> bool {
        let source = self.source;
        revise(
            &mut self.on_screen,
            transcript,
            permitted,
            |keycode, text| {
                if target_pid.is_none() || sys::focused_pid() != target_pid {
                    return false;
                }
                sys::post_key(
                    source,
                    target_pid.expect("verified target"),
                    keycode,
                    text,
                    EVENT_MARK,
                );
                thread::sleep(KEY_INTERVAL);
                true
            },
        )
    }

    /// Removes everything this dictation typed.
    pub fn erase(&mut self, target_pid: Option<i32>, permitted: impl FnMut() -> bool) -> bool {
        self.show("", target_pid, permitted)
    }

    /// Forgets the span; the next dictation starts fresh at the caret.
    pub fn reset(&mut self) {
        self.on_screen.clear();
    }

    pub fn on_screen(&self) -> &str {
        &self.on_screen
    }
}

impl Drop for Typist {
    fn drop(&mut self) {
        sys::release_source(self.source);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(backspaces: usize, insert: &str) -> Edit<'_> {
        Edit { backspaces, insert }
    }

    #[test]
    fn appends_without_erasing() {
        assert_eq!(diff("hello", "hello world"), edit(0, " world"));
        assert_eq!(diff("", "hi"), edit(0, "hi"));
    }

    #[test]
    fn revision_erases_only_the_changed_tail() {
        assert_eq!(diff("I scream", "ice cream"), edit(8, "ice cream"));
        assert_eq!(diff("the cat sat", "the cap sat on"), edit(5, "p sat on"));
        assert_eq!(diff("hello world", "hello"), edit(6, ""));
    }

    #[test]
    fn counts_graphemes_not_bytes_or_chars() {
        // one backspace removes a whole emoji or accented letter.
        assert_eq!(diff("ok 👍🏽", "ok"), edit(2, ""));
        assert_eq!(diff("cafe", "cafe\u{301}"), edit(1, "e\u{301}"));
        assert_eq!(diff("日本語", "日本"), edit(1, ""));
    }

    #[test]
    fn line_breaks_become_one_space() {
        assert_eq!(single_line("one\ntwo\r\nthree"), "one two three");
        assert_eq!(single_line("a \nb"), "a b");
        assert_eq!(single_line("a\n\nb"), "a b");
        assert_eq!(single_line("x\u{2028}y"), "x y");
        assert_eq!(single_line("\r"), "");
        assert_eq!(single_line("plain words"), "plain words");
    }

    #[test]
    fn payloads_never_split_a_character() {
        let payloads = payloads(&"é".repeat(41));
        assert_eq!(payloads.len(), 3, "20 units, 20 units, 1 unit");
        assert!(payloads.iter().all(|payload| {
            String::from_utf16(payload).is_ok() && payload.len() <= MAX_UNITS_PER_EVENT
        }));
        assert_eq!(payloads.iter().map(Vec::len).sum::<usize>(), 41);
        assert_eq!(payloads[2], vec![0x00e9], "the last character alone");
    }

    #[test]
    fn surrogates_stay_together_in_one_event() {
        // a 4-byte character is two UTF-16 units: ten fit, the eleventh splits.
        let payloads = payloads(&"👍".repeat(11));
        assert_eq!(payloads.len(), 2);
        assert_eq!(payloads[0].len(), 20);
        assert_eq!(payloads[1].len(), 2);
    }

    #[test]
    fn a_revision_stops_at_the_first_rejected_keystroke() {
        for edit in [edit(500, "replacement"), edit(0, &"x".repeat(100))] {
            let mut attempted = 0;
            assert!(!apply(&edit, |_, _| {
                attempted += 1;
                attempted < 3
            }));
            assert_eq!(attempted, 3, "no edits after focus is lost");
        }
    }

    #[test]
    fn a_fresh_typist_has_typed_nothing() {
        let mut typist = Typist::new();
        assert_eq!(typist.on_screen(), "");
        assert!(
            !typist.show("hello", None, || true),
            "unknown focus posts nothing"
        );
        assert_eq!(typist.on_screen(), "");
        typist.on_screen = "previous capture".into();
        typist.reset();
        assert_eq!(typist.on_screen(), "");
    }
}

#[cfg(test)]
mod cancellation_tests;
