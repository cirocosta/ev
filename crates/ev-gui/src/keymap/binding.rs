use std::rc::Rc;

use crate::{Action, KeyBindingContextPredicate, KeybindingKeystroke, Keystroke};

/// A keybinding, from the keymap.
pub struct KeyBinding {
    pub(crate) action: Box<dyn Action>,
    pub(crate) keystroke: KeybindingKeystroke,
    pub(crate) context_predicate: Option<Rc<KeyBindingContextPredicate>>,
}

impl Clone for KeyBinding {
    fn clone(&self) -> Self {
        KeyBinding {
            action: self.action.boxed_clone(),
            keystroke: self.keystroke.clone(),
            context_predicate: self.context_predicate.clone(),
        }
    }
}

impl KeyBinding {
    /// Construct a new keybinding from the given data. Panics on parse error or a chord.
    pub fn new<A: Action>(keystroke: &str, action: A, context: Option<&str>) -> Self {
        let context_predicate =
            context.map(|context| KeyBindingContextPredicate::parse(context).unwrap().into());
        // parse would take "a b" as one key that no keystroke can match.
        assert!(
            !keystroke.contains(char::is_whitespace),
            "not one keystroke: {keystroke:?}"
        );

        Self {
            keystroke: KeybindingKeystroke::from_keystroke(Keystroke::parse(keystroke).unwrap()),
            action: Box::new(action),
            context_predicate,
        }
    }

    /// Get the keystroke associated with this binding, as a slice of one.
    pub fn keystrokes(&self) -> &[KeybindingKeystroke] {
        std::slice::from_ref(&self.keystroke)
    }

    /// Get the action associated with this binding
    pub fn action(&self) -> &dyn Action {
        self.action.as_ref()
    }

    /// Get the predicate used to match this binding
    pub fn predicate(&self) -> Option<Rc<KeyBindingContextPredicate>> {
        self.context_predicate.as_ref().map(|rc| rc.clone())
    }
}

impl std::fmt::Debug for KeyBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyBinding")
            .field("keystroke", &self.keystroke)
            .field("context_predicate", &self.context_predicate)
            .field("action", &self.action.name())
            .finish()
    }
}
