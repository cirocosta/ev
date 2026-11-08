# Input

Input in ev-gui, the UI framework used by ev's macOS app, routes clicks
and keystrokes to your views. It separates shortcuts from text insertion
so you can handle each independently. Read the [ev-gui overview](README.md)
and [Frames](frames.md) first.

## Mental model

Input takes two routes through data recorded by the last drawn frame:

- Mouse events go by position. In prepaint and paint, the element phases
  after layout ([Elements](elements.md)), elements record hitboxes
  (pointer-test regions), listeners, and drawing commands. Mouse listeners
  share a flat list and usually act only when their hitbox is hovered.
- Key events go by focus. The frame's `DispatchTree` records elements with
  focus, key contexts, or key and action listeners. Dispatch follows the
  focus path, the nodes from the tree's root to the focused node.

An action is a typed command. A key binding maps a keystroke to an action,
optionally restricted by a key context, a set of names on an element.
`on_action` handlers on the focus path run it. Menus and
`Window::dispatch_action` can invoke actions without keystrokes.

## Platform events

[interactive.rs](../../crates/ev-gui/src/interactive.rs) defines
`PlatformInput`: `KeyDown`, `KeyUp`, `ModifiersChanged`, `MouseDown`,
`MouseUp`, `MouseMove`, `MouseExited`, `ScrollWheel`, and `FileDrop`.

`Window::dispatch_event` in
[window.rs](../../crates/ev-gui/src/window.rs) records input time and resets
two flags: propagation and default prevention.
`cx.stop_propagation()` ends dispatch; `window.prevent_default()` suppresses
built-in behavior such as focus transfer without ending dispatch.
`dispatch_event` returns both flags to the platform, which uses only
propagation to decide if a key was handled. Dispatch also updates pointer and
modifier state, refreshes on `MouseExited`, and turns file drops into drags.

## Mouse dispatch

`Window::dispatch_mouse_event` tests hitboxes from the last drawn frame;
see [Hitboxes and hit testing](frames.md#hitboxes-and-hit-testing). It runs
listeners for the event type in two phases:

1. Capture runs in registration order: parents before children and earlier
   siblings before later ones, from back to front.
2. Bubble runs in reverse order, from front to back.

Neither phase filters by bounds. `on_mouse_down_out` uses capture to catch
outside clicks before bubble handlers can stop them. An element with
`.occlude()` excludes hitboxes behind it from hover and scroll checks;
with `.block_mouse_except_scroll()`, it excludes them from hover checks only.

Raw `Window::on_mouse_event` listeners receive matching events in both
phases. `div`'s event methods, from the `InteractiveElement` trait, add phase
and hitbox checks; see [div.rs](../../crates/ev-gui/src/elements/div.rs).

| Method | Phase | Fires when |
| --- | --- | --- |
| `on_mouse_down(button, ..)`, `on_mouse_up(button, ..)` | Bubble | That button, hitbox hovered |
| `capture_any_mouse_down` | Capture | Hitbox hovered |
| `on_mouse_down_out` | Capture | Pointer outside hitbox bounds |
| `on_mouse_up_out(button, ..)` | Capture | That button, hitbox not hovered |
| `on_mouse_move` | Bubble | Hitbox hovered |
| `on_scroll_wheel`, `capture_scroll_wheel` | Bubble, capture | Pointer over hitbox; passes a `block_mouse_except_scroll` overlay but not an `occlude()` overlay |

`on_click`, `on_hover`, `tooltip`, and `on_drag` retain state across frames,
so they require an element `id`.

## Focus

A `FocusHandle` names one focusable element. `cx.focus_handle()` creates
one and keeps its `FocusId` in the app's focus map while any clone exists.
`.track_focus(&handle)` attaches that identity to a node in prepaint.

`on_click` on a focused element fires with `ClickEvent::Keyboard` on an
unmodified Enter or Space key-up unless a handler prevented the default.

A `track_focus` element focuses itself on bubble mouse down unless
`window.default_prevented()` is true, then prevents default to keep
ancestors from taking focus. A child can prevent default first to keep focus.

`Window::focus(&handle)` changes focus immediately. It marks views that
read, lose, or gain focus for redraw. The next draw applies focus styles
and calls focus listeners. `Context::on_blur` fires when the handle loses
focus; `Window::on_focus_out` fires when focus leaves it or its descendants.

`is_focused` compares against current focus. `contains_focused` uses the
last drawn tree to test whether focus lies inside the handle's subtree.
If the focused handle is absent from that tree, key dispatch uses the root.

## Tab stops

A tab stop is a focus handle eligible for sequential navigation.
`TabStopMap` in [tab_stop.rs](../../crates/ev-gui/src/tab_stop.rs) orders
painted handles by group indices, their own index, then insertion order.
`Window::focus_next` and `focus_prev` choose eligible entries and wrap.

- A `FocusHandle` defaults to `tab_index` 0 and `tab_stop` false. For
  `track_focus`, use `cx.focus_handle().tab_stop(true).tab_index(1)`, for
  example; the element's `.tab_index` does not override the handle.
- `.tab_index(i)` on an element without `track_focus` creates its own
  retained focus handle and makes it a tab stop. Give the element an `id`.
- `.tab_group()` gives children their own index space.
- An element with `Visibility::Hidden` is not a tab stop.

The framework binds no key for this. Declare an action, bind Tab to it,
and call `window.focus_next()` or `window.focus_prev()` in its handler.

## Keyboard dispatch

`DispatchTree` in [key_dispatch.rs](../../crates/ev-gui/src/key_dispatch.rs)
records focus, contexts, and listeners. Elements can reuse a parent's node;
see [Custom elements](custom-elements.md) for `wants_dispatch_node`.

The key-down route in `Window::dispatch_key_event`:

```mermaid
flowchart TD
    A["KeyDown from platform"] --> B{"Escape during drag?"}
    B -- "yes: cancel drag" --> S["Consume key"]
    B -- "no" --> C["Draw first if dirty"]
    C --> D["Find root-to-focus dispatch path"]
    D --> E["Run keystroke interceptors"]
    E -- "propagating" --> F["Match keymap"]
    E -- "stopped: skip keymap" --> Q["Call first key listener on path, capture phase"]
    Q -- "still stopped" --> S
    Q -- "resumed" --> H["Continue key listeners: capture then bubble"]
    F -- "matched" --> G["Dispatch actions in precedence order"]
    F -- "no match" --> H
    G -- "handled" --> S
    G -- "none handled" --> H
    H -- "stopped" --> S
    H -- "still propagating" --> P["Return to platform: may become text input"]
```

1. An Escape key-down during a drag cancels the drag, stops propagation,
   prevents the default, and returns before other processing.
2. If the window is dirty, dispatch draws first. It then finds the focused
   node, or the root, and the path to that node.
3. Keystroke interceptors registered with `App::intercept_keystrokes` run
   before keymap matching. Stopping propagation skips the keymap. Dispatch
   still calls the first key listener registered on the path, if any, in
   the capture phase. A bubble-only or key-up listener ignores this call.
   A matching capture handler or raw `Window::on_key_event` callback can
   resume propagation with `cx.propagate()`. Otherwise, dispatch ends and
   the platform treats the key as handled, with no text insertion.
4. If interceptors allow it, dispatch matches bindings against the path's
   key contexts; see [Keymaps and key contexts](#keymaps-and-key-contexts).
5. Matched actions run in precedence order. The first handled action ends
   dispatch without running key listeners.
6. Otherwise, key listeners run root-to-focus capture, then bubble back,
   checking propagation after each call. On `div`, `capture_key_down`
   registers capture; `on_key_down` and `on_key_up` register bubble.

After any needed draw, key-up and modifier changes go straight to listeners,
skipping interceptors and the keymap. `Window::on_modifiers_changed` listeners
run only for `ModifiersChangedEvent`, bubbling from focus to root.

## Actions

`actions!(namespace, [A, B])` declares unit structs `A` and `B` in the
current module. Their `Action::name` strings are `namespace::A` and
`namespace::B`. The `Action` trait supplies cloning, equality, and a name;
see [action.rs](../../crates/ev-gui/src/action.rs).

`Window::dispatch_action_on_node` runs global capture (app-level handlers
not tied to an element), root-to-target element capture, element bubble
to root, then global bubble. Bubble handlers consume unless they call
`cx.propagate()`. For `div`, `on_action` is bubble; `capture_action` is capture.
`App::on_action` registers global bubble.

`Window::dispatch_action` records focus at call time. After the current
update, it resolves that handle's node, falling back to the root if the
element was not drawn. A later focus change does not redirect the action.
For deferred timing, see [App and entities](app-and-entities.md).

## Keymaps and key contexts

`KeyBinding::new("cmd-k", action, Some("Editor"))` in
[binding.rs](../../crates/ev-gui/src/keymap/binding.rs) parses one
keystroke. Invalid syntax or a whitespace-separated sequence panics.
Modifier tokens include `cmd` (also `super` and `win`), `ctrl`, `alt`,
`shift`, `fn`, and `secondary` (Cmd on macOS). `App::bind_keys` appends
bindings and requests a refresh of every window.

A `KeyContext` in
[context.rs](../../crates/ev-gui/src/keymap/context.rs) holds identifiers
parsed from a string such as `"Editor Composer"`. `.key_context(..)`
attaches one to an element's dispatch node.

The optional third `KeyBinding::new` argument is a context predicate,
a condition on the root-to-focus stack of key contexts. It supports
identifiers, `!p`, and `p && q`. Depth is the position of the deepest
matching context, counted from the root. In the two-context stack
`Workspace` then `Editor`, the predicate `Workspace` has depth 1 and
`Editor` has depth 2. `Workspace && Editor` fails: both names must share one
context. `!p` requires no match for `p`. Predicates never match an empty stack.

`bindings_for_input` in [keymap.rs](../../crates/ev-gui/src/keymap.rs)
orders matches by precedence:

- Deeper matching contexts win.
- A binding with no context counts as matching at the deepest level.
- At equal depth, later-added bindings win.

## Text input and IME

Typed text, including input method editor (IME) composition, reaches views
through an input handler, not key listeners. During paint, call
`Window::handle_input(&focus, handler, cx)`. It records the handler only if
that handle is focused; the last recorded handler goes to the platform.

Marked text is an IME's uncommitted composition. Implement
`EntityInputHandler` in [input.rs](../../crates/ev-gui/src/input.rs) for
text and selection queries, `replace_text_in_range`, marked-text
composition, `bounds_for_range`, and `character_index_for_point`. Wrap your
view in `ElementInputHandler::new(bounds, view)` to get the `handler` you
pass to `handle_input`. Ranges use UTF-16 code units, as macOS requires.

On macOS, `dispatch_key_event` in
[mac/window.rs](../../crates/ev-gui/src/platform/mac/window.rs) gives the system
input context (text and IME composition) first chance while text is marked,
or when a key produces no character, such as an arrow key or Escape, and
has neither a Control nor a Function modifier.

Otherwise, ev-gui dispatches first. An unhandled key may reach the input
context, which may insert text. AppKit, the macOS UI framework used by the
backend, sends some shortcuts, such as Cmd-K, first as key equivalents through
`performKeyEquivalent:`. Unhandled equivalents skip the input context;
the backend ignores AppKit's next plain key-down for the same key.

## Drag and drop

In [div.rs](../../crates/ev-gui/src/elements/div.rs),
`.on_drag(value, build_preview)` arms a drag on left mouse down. Movement
beyond `DRAG_THRESHOLD`, 2 px, starts it with the value and a preview view
that follows the pointer. `drag_over::<T>` styles a hovered target for a
value of type `T`; `on_drop::<T>` receives that value on mouse up over the
target. `on_drag_move::<T>` tracks matching drags anywhere for resizing.

A drag ends on a drop, a mouse up, Escape, or files leaving the window.
`Window::dispatch_event` turns a system file drag into an `ExternalPaths` drag.
Entering and hovering become mouse moves; dropping becomes a mouse up for
`on_drop::<ExternalPaths>` to receive paths. Leaving cancels without a drop.

## Example: the viewer's draft editor

The viewer is ev's macOS app ([Viewer overview](../ev-view/README.md)).
Its draft editor is an in-memory file editor for the composer (message input).
These excerpts from [draft_editor.rs](../../crates/ev-view/src/draft_editor.rs)
show how a parent handles actions while its child holds focus:

```rust
actions!(draft_editor, [SaveAndClose, Close]);

pub fn bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("cmd-enter", SaveAndClose, Some("DraftEditor")),
        KeyBinding::new("cmd-w", Close, Some("DraftEditor")),
    ]
}
```

This root `div` excerpt omits layout and children:

```rust
div()
    .key_context("DraftEditor")
    .on_action(cx.listener(|this, _: &SaveAndClose, _, cx| this.save_and_close(cx)))
    .on_action(cx.listener(|this, _: &Close, _, cx| this.close(cx)))
```

The root is not focusable. Focus sits in its child editor, so the path
includes `DraftEditor` and the actions bubble up to the root.

`model::bindings` in [model.rs](../../crates/ev-view/src/shortcuts/model.rs)
joins component bindings, including the terminal's. For example:

```rust
bindings.extend(ev_view_terminal::actions::bindings());
bindings.extend(crate::draft_editor::bindings());
```

It binds Ctrl-W to `CloseTab` with `!Terminal`, so Ctrl-W reaches the
shell when a terminal has focus; see
[Keymaps and key contexts](#keymaps-and-key-contexts). For assembly and
reload rules, read
[Where the bindings live](../ev-view/commands.md#where-the-bindings-live).

## Pitfalls and invariants

- Listeners belong to a frame. Cached views reuse their recorded listeners;
  an element absent from the frame has none.
- Raw `on_mouse_event` listeners need your own bounds or hitbox checks.
- Bubble action handlers consume by default; key and mouse handlers do not.
- If a shortcut does nothing, check the focus path's key contexts.
  `window.is_action_available(&action, cx)` checks for an element handler
  on that path, not global handlers or whether a handler accepts the action.
