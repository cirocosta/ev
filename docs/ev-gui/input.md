# Input

This page explains how a key press or a mouse event reaches your code
in ev-gui: actions and key bindings, focus, key contexts, mouse
listeners and hitboxes, and text input from the system input method.
Read it when a shortcut does not fire, fires in the wrong place, or a
click lands on the wrong element.

The smallest working shortcut needs four things: an action type, a key
binding, a focused element, and a listener on that element or an
ancestor. This example is from
[draft_editor.rs](../../crates/ev-view/src/draft_editor.rs):

```rust
actions!(draft_editor, [SaveAndClose, Close]);

pub fn bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("cmd-enter", SaveAndClose, Some("DraftEditor")),
        KeyBinding::new("cmd-w", Close, Some("DraftEditor")),
    ]
}

// once, at startup
cx.bind_keys(bindings());

// in render
div()
    .key_context("DraftEditor")
    .on_action(cx.listener(|this, _: &SaveAndClose, _, cx| this.save_and_close(cx)))
    .on_action(cx.listener(|this, _: &Close, _, cx| this.close(cx)))
```

The bindings fire only while focus is inside that `div`: on it, or on
an element inside it. With focus elsewhere, or nowhere, the key does
nothing. [Focus](#focus) shows how an element takes focus.

## Events are dispatched against the last frame

Listeners are not attached to long-lived objects. Each frame, elements
register their listeners, hitboxes, focus handles, and key contexts
while they paint. When input arrives, ev-gui dispatches it against the
frame that was last drawn. Two consequences:

- A listener exists only if its element was drawn. An element you
  stop rendering stops receiving events.
- After a state change, new listeners exist once the window draws
  again. For key events, ev-gui draws a dirty window before it
  dispatches, so a shortcut always sees the current tree.

## Actions

An action is a unit struct that names a command. `actions!(namespace,
[A, B])` declares the structs and implements `Action` for them; the
action's `name()` is `namespace::A`. Actions carry no data.

Listen for an action on an element with `.on_action(..)` (bubble
phase) or `.capture_action(..)` (capture phase). `cx.on_action(..)` on
the `App` registers a global listener that runs when no element
handled the action:

```rust
cx.on_action(|_: &crate::Quit, cx| cx.quit());
```

You can also dispatch an action from code. `window.dispatch_action(
Box::new(Close), cx)` sends it to the focused element of that window
at the end of the current update. `cx.dispatch_action(&Close)` sends it
to the active window, or to the global listeners when there is none.
Menu items dispatch actions too (`MenuItem::action("Quit", Quit)` with
`cx.set_menus`).

## Key bindings

`KeyBinding::new(keystroke, action, context)` binds one keystroke to
an action. It panics when the keystroke does not parse or contains
whitespace (`not one keystroke: ..`): a binding is one keystroke,
never a sequence.

A keystroke is modifiers followed by a key, joined by `-`:
`cmd-shift-p`, `alt-backspace`, `escape`. The modifiers are `ctrl`,
`alt`, `shift`, `fn`, and `cmd` (`super` and `win` are synonyms);
`secondary` means `cmd` on macOS.

`cx.bind_keys(bindings)` appends to the app's keymap and refreshes all
windows. The third argument of `KeyBinding::new` restricts a binding
to a key context.

### Key contexts

`.key_context("Editor Composer")` attaches identifiers to an element,
separated by whitespace. A binding's context is a predicate over those
identifiers: an identifier, `!predicate`, or `p && q`, for example
`Editor && !Composer`. There is no `||` and no parentheses.

When a key arrives, ev-gui collects the contexts on the path from the
window's root to the focused element. A binding matches if its
predicate matches at some depth of that path. When several bindings
match one keystroke:

1. The binding that matches deepest in the tree wins. A binding with
   no context counts as the deepest.
2. At the same depth, the binding added last wins.

Bindings are tried in that order. If no listener handles the first
one's action, the next is tried.

## Focus

A `FocusHandle` identifies something that can hold keyboard focus.
Create it with `cx.focus_handle()` and keep it in the view. Attach it
to an element in `render` with `.track_focus(&handle)`.

| Call | Effect |
| --- | --- |
| `window.focus(&handle)` | Moves focus. |
| `window.blur()` | Clears focus. |
| `handle.is_focused(window)` | Whether this handle has focus. |
| `handle.contains_focused(window, cx)` | Whether this handle or a descendant has focus. |
| `window.focused(cx)` | The focused handle, if any. |
| `cx.on_blur(&handle, window, ..)` | Runs a callback when the handle loses focus. |
| `window.focus_next()`, `window.focus_prev()` | Moves along the tab stops (`.tab_index(n)`). |

A view that owns its focus looks like this:

```rust
pub struct DraftEditor {
    focus: FocusHandle,
}

impl DraftEditor {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle() }
    }
}

impl Render for DraftEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context("DraftEditor")
            .track_focus(&self.focus)
            .size_full()
            .on_action(cx.listener(|this, _: &Close, _, cx| this.close(cx)))
    }
}
```

Nothing focuses it by default. Call `window.focus(&self.focus)` when
the view opens; a mouse press on the element also moves focus to it.

Focus is per window. With nothing focused, key events and actions go
to the root of the tree, so only root-level and global listeners see
them. If a focused handle is dropped, the window blurs.

A handle that is focused but not attached to any drawn element has no
place in the tree, and dispatch falls back to the root in the same
way. Check that the element with `track_focus` is rendered.

Views that expose a handle implement `Focusable`; the editor does so
in [editor.rs](../../crates/ev-view-ui/src/editor.rs).

## What happens on a key press

```mermaid
flowchart TD
    key["key down"] --> intercept["keystroke interceptors"]
    intercept --> bind["bindings for the focus path"]
    bind --> action["action listeners: capture, then bubble"]
    action -->|"not handled"| keyl["on_key_down listeners: capture, then bubble"]
    action -->|"handled"| done["stop"]
```

1. If a drag is active and the key is `escape`, the drag ends and
   nothing else runs.
2. Interceptors registered with `cx.intercept_keystrokes` run. One
   that calls `cx.stop_propagation()` prevents action dispatch.
3. For each matching binding, the action is dispatched: global
   listeners in the capture phase, element `capture_action` listeners
   from the root down, element `on_action` listeners from the focused
   element up, then global listeners.
4. An `on_action` listener stops propagation by default. Call
   `cx.propagate()` inside it to let an ancestor handle the action
   too. Capture listeners propagate by default; call
   `cx.stop_propagation()` to consume the action early.
5. If no action listener handled the key, raw key listeners run:
   `capture_key_down` from the root down, then `on_key_down` from the
   focused element up.

Key up events skip steps 1 to 4.

## Mouse

During prepaint an element that wants mouse input inserts a hitbox: a
rectangle clipped to its content mask. On a mouse event, ev-gui hit
tests the pointer against the hitboxes of the last frame, topmost
first, and calls every mouse listener of that event type: first the
capture phase in paint order (back to front), then the bubble phase in
reverse (front to back). Each listener decides whether the event is
its own, normally by asking whether its hitbox is hovered.

`div` wraps this in methods. They fire only when the pointer is over
the element:

| Method | Fires on |
| --- | --- |
| `on_mouse_down(button, ..)`, `on_mouse_up(button, ..)` | Press or release over the element |
| `on_mouse_down_out(..)`, `on_mouse_up_out(..)` | Press or release outside it, for dismissing popups |
| `on_mouse_move(..)` | Pointer movement over the element |
| `on_scroll_wheel(..)` | Wheel or trackpad scroll |
| `on_click(..)` | Press and release on the same element; needs an id |
| `on_hover(..)` | Hover start (`true`) and end (`false`); needs an id |
| `on_drag(value, ..)`, `on_drop::<T>(..)` | Start of a drag with a typed value (needs an id); drop of a value of type `T` |

Mouse events propagate by default. Because an ancestor's hitbox also
contains the pointer, a click on a child reaches the parent's
`on_click` too unless the child calls `cx.stop_propagation()`.

Two methods change hit testing instead of handling events:

- `.occlude()` makes the hitboxes behind the element not hovered, so
  the elements behind receive no mouse input, hover style, or tooltip.
  Use it for overlays and popups.
- `.block_mouse_except_scroll()` does the same but lets scrolling
  through.

Hover styles (`.hover(..)`), drop-target styles (`.drag_over::<T>(..)`),
and cursors (`.cursor_pointer()`) use the same hitboxes.

Files dragged in from Finder arrive as a drag whose value is
`ExternalPaths`; handle them with `on_drop::<ExternalPaths>`.

`window.prevent_default()` in a mouse down listener keeps ev-gui's
default handling from running, such as moving focus to the element
with `track_focus` under the pointer.

## Text input

Typing text goes through the system input method, which handles dead
keys, composition, and emoji input. An element that accepts text
registers an input handler during paint:

```rust
window.handle_input(
    &focus,
    ElementInputHandler::new(bounds, self.editor.clone()),
    cx,
);
```

The handler is installed only when `focus` is focused. The view behind
it implements `EntityInputHandler`
([input.rs](../../crates/ev-gui/src/input.rs)): methods such as
`text_for_range`, `selected_text_range`, `replace_text_in_range`, and
`replace_and_mark_text_in_range`, with ranges in UTF-16 code units.
The viewer's implementation is `Editor` in
[editor.rs](../../crates/ev-view-ui/src/editor.rs); reuse it instead of
writing another.

## Related

- [Viewer commands](../ev-view/commands.md): the viewer's actions and
  bindings.
- [Elements and layout](elements-and-layout.md): element ids, which
  several listeners require.
- [Testing](testing.md): simulating keystrokes and clicks.
