//! the keys a focused terminal answers itself.
//!
//! everything else reaches the shell: ctrl-c must be a byte, not a menu item.

use ev_gui::{KeyBinding, actions};

actions!(terminal, [Copy, Paste]);

/// the terminal's own bindings, scoped to its key context.
pub fn bindings() -> Vec<KeyBinding> {
    let context = Some("Terminal");
    vec![
        KeyBinding::new("cmd-c", Copy, context),
        // what a terminal app calls copy, so the gesture a reader reaches for
        // does not toggle a view behind the grid.
        KeyBinding::new("cmd-shift-c", Copy, context),
        KeyBinding::new("cmd-v", Paste, context),
    ]
}
