//! Read-only viewport motions for grids that opt into a browse shortcut.

use ev_host::{Key, KeyEvent};

use super::{GridLines, GridView};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Scrollback {
    #[default]
    Live,
    AfterEscape,
    Browse,
    G,
}

impl Scrollback {
    pub(super) fn reset_prefix(&mut self) {
        if *self == Self::G {
            *self = Self::Browse;
        }
    }

    pub(super) fn release_escape(&mut self) {
        if *self == Self::AfterEscape {
            *self = Self::Live;
        }
    }
}

impl GridView {
    /// Whether input is reading scrollback instead of addressing the terminal.
    pub fn browsing_scrollback(&self) -> bool {
        matches!(self.scrollback, Scrollback::Browse | Scrollback::G)
    }

    /// Switches between browsing and live input. Leaving follows live output.
    pub fn toggle_scrollback(&mut self) {
        self.scrollback = if self.browsing_scrollback() {
            self.scroll_to_bottom();
            Scrollback::Live
        } else {
            self.cursor_seen = None;
            Scrollback::Browse
        };
    }

    pub(super) fn scrollback_key(
        &mut self,
        lines: &dyn GridLines,
        key: &KeyEvent,
        toggle: Option<fn(&KeyEvent) -> bool>,
    ) -> bool {
        if toggle.is_some_and(|is_toggle| is_toggle(key)) {
            if !key.repeat {
                self.toggle_scrollback();
            }
            return true;
        }
        if !self.browsing_scrollback() {
            if self.scrollback == Scrollback::AfterEscape && key.key == Key::Escape {
                if key.repeat {
                    return true;
                }
                self.scrollback.release_escape();
            }
            return false;
        }
        let modifiers = key.modifiers;
        if modifiers.meta() {
            return crate::text_field::is_paste(key);
        }
        if key.key == Key::Escape {
            self.scrollback = Scrollback::AfterEscape;
            self.scroll_to_bottom();
            return true;
        }
        let character = match key.key {
            Key::Char { base, .. } if modifiers.ctrl() && !modifiers.alt() => Some(base),
            Key::Char {
                typed: typed @ ('{' | '}'),
                ..
            } if !modifiers.ctrl() => Some(typed),
            Key::Char { typed, .. } if !modifiers.alt() => Some(typed),
            _ => None,
        };
        self.scrollback_motion(lines, character, modifiers.ctrl());
        true
    }

    pub(super) fn scrollback_motion(
        &mut self,
        lines: &dyn GridLines,
        key: Option<char>,
        control: bool,
    ) {
        let pending_g = self.scrollback == Scrollback::G;
        self.scrollback = Scrollback::Browse;
        let rows = self.rows.max(1);
        let half = f32::from((rows / 2).max(1));
        let page = f32::from(rows.saturating_sub(2).max(1));
        let max_top = lines.len().saturating_sub(usize::from(rows));
        match (control, key) {
            (true, Some('y')) => self.scroll_by(lines, 1.0),
            (true, Some('e')) => self.scroll_by(lines, -1.0),
            (true, Some('u')) => self.scroll_by(lines, half),
            (true, Some('d')) => self.scroll_by(lines, -half),
            (true, Some('b')) => self.scroll_by(lines, page),
            (true, Some('f')) => self.scroll_by(lines, -page),
            (false, Some('g')) if pending_g => self.set_top(lines, 0, 0.0, max_top),
            (false, Some('g')) => self.scrollback = Scrollback::G,
            (false, Some('G')) => self.scroll_to_bottom(),
            (false, Some('{' | '}')) => {
                let (top, _) = self.top(lines, usize::from(rows));
                let starts = |i| !lines.paragraph_break(i) && lines.paragraph_break(i - 1);
                let next = if key == Some('}') {
                    (top + 1..=max_top).find(|&i| starts(i)).unwrap_or(max_top)
                } else {
                    (1..top).rev().find(|&i| starts(i)).unwrap_or(0)
                };
                self.set_top(lines, next, 0.0, max_top);
            }
            _ => {}
        }
    }
}
