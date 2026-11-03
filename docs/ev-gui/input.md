# Input

This page explains how a key press or click reaches your view: events,
mouse and key dispatch, focus, actions, keymaps, tab order, IME, drag
and drop, and ev-view's shortcuts. It assumes [frames.md](frames.md):
listeners register while a frame paints; dispatch reads the last one drawn.

## Mental model

Input takes one of two routes, both built fresh every frame:

- Mouse events go by position. Elements register hitboxes in prepaint and
  mouse listeners in paint, in one flat list; each listener decides if an
  event is for it, usually by asking whether its hitbox is hovered.
- Key events go by focus. Every element gets a node in the frame's
  `DispatchTree` with key contexts and key and action listeners. A key
  event travels the path between the root and the focused node.

Actions sit between keys and code. A binding maps keystrokes in a key
context to an action; `on_action` handlers on the focus path run it. The
action can also come from a menu item or `Window::dispatch_action`.

## Platform events

[interactive.rs](../../crates/ev-gui/src/interactive.rs) defines
`PlatformInput`: `KeyDown`, `KeyUp`, `ModifiersChanged`, `MouseDown`,
`MouseUp`, `MouseMove`, `MouseExited`, `ScrollWheel` and `FileDrop`.
Payloads implement the sealed `InputEvent` and the marker `KeyEvent` or
`MouseEvent`, which bound `on_key_event::<E>` and `on_mouse_event::<E>`.

`Window::dispatch_event` ([window.rs](../../crates/ev-gui/src/window.rs))
stamps the input time for the frame clock, resets `propagate_event` and
`default_prevented`, records pointer position and modifiers, refreshes on
`MouseExited`, and turns file drops into drag events. Its
`DispatchEventResult::propagate` tells the platform if nothing handled it.

On macOS, `dispatch_key_event` in
[platform/mac/window.rs](../../crates/ev-gui/src/platform/mac/window.rs)
decides the order between key bindings and the IME. If text is being
composed (there is marked text), or the key produces no character and has
no control or function modifier, the key goes to the system input context
first. Otherwise ev-gui dispatches the key first and passes it to the
input context only if nothing handled it and it was not a key equivalent
(a key-down AppKit routes through `performKeyEquivalent:`, as it does for
cmd shortcuts). It drops the duplicate key-down that follows one.

## Mouse dispatch

`Window::dispatch_mouse_event` hit tests `rendered_frame` (see
[frames.md](frames.md#hitboxes-and-hit-testing)), then runs the frame's
mouse listeners twice:

1. Capture phase, in registration order. Paint order puts parents before
   children and earlier siblings before later ones, so this goes back to
   front.
2. Bubble phase, in reverse order: front to back.

`cx.stop_propagation()` ends dispatch. Most handlers belong in the bubble
phase. Capture handlers run first and see every event wherever it lands,
which is how `on_mouse_down_out` works. `occlude()` works differently: it
changes the hit test, so elements behind it are simply not hovered.

`InteractiveElement` methods ([div.rs](../../crates/ev-gui/src/elements/div.rs))
add the phase and hover checks:

| Method | Phase | Fires when |
| --- | --- | --- |
| `on_mouse_down(button, ..)`, `on_mouse_up(button, ..)` | bubble | that button, hitbox hovered |
| `on_any_mouse_down` | bubble | any button, hovered |
| `capture_any_mouse_down`, `capture_any_mouse_up` | capture | hovered |
| `on_mouse_down_out` | capture | pointer outside the hitbox bounds |
| `on_mouse_up_out(button, ..)` | capture | that button, hitbox not hovered |
| `on_mouse_move` | bubble | hovered |
| `on_scroll_wheel`, `capture_scroll_wheel` | bubble, capture | `should_handle_scroll` |
| `on_click`, `on_hover`, `tooltip`, `on_drag` | mixed | need an element `id` |

A `track_focus` element also gets a bubble mouse-down listener that
focuses it unless `window.default_prevented()`, then calls
`prevent_default` so focusable ancestors leave focus alone. A child's
bubble handler runs first and can `prevent_default` to keep focus put.

## Focus

A `FocusHandle` comes from `cx.focus_handle()`. It is a reference-counted
`FocusId` in the app's `FocusMap`; `WeakFocusHandle` does not keep it alive.
Elements opt in with `.track_focus(&handle)`, which during prepaint calls
`Window::set_focus_handle` to attach the id to the element's dispatch node.

`Window::focus(&handle)` sets `window.focus` at once, clears pending
keystrokes and refreshes. Focus events and styles wait for the next draw,
which compares old and new focus paths (focus ids from root to focus).
`Context::on_focus` and `on_blur` fire when the handle itself gains or
loses focus; `on_focus_in` and `on_focus_out` when focus enters or leaves
it or its descendants. `Window::disable_focus` blurs for good.

`is_focused` compares with `window.focus`. `contains_focused` (the
focused node is inside this one) and `within_focused` (the reverse) read
the last drawn tree. If the focused handle was not rendered, key dispatch
starts from the root node.

## Tab stops

[tab_stop.rs](../../crates/ev-gui/src/tab_stop.rs) keeps a `TabStopMap` per
frame. Each focus-tracking element inserts its handle during paint with a
path of tab indices: the enclosing `tab_group` indices plus its own. A
`SumTree` orders entries by path, then by insertion order.
`Window::focus_next` and `focus_prev` move to the next entry whose
`tab_stop` is true and wrap at the ends.

- `FocusHandle` starts with `tab_index` 0 and `tab_stop` false. For a
  `track_focus` element, set them on the handle; the element methods
  `.tab_index` and `.tab_stop` do nothing there.
- `.tab_index(i)` on an element without `track_focus` gives it its own
  handle, kept in element state (so it needs an `id`), as a tab stop;
  `.tab_stop(false)` keeps it ordered but unreachable.
- `.tab_group()` gives children their own index space.
- An element with `Visibility::Hidden` is not a tab stop.

ev-gui binds no Tab key; ev-view surfaces such as
[settings.rs](../../crates/ev-view/src/settings.rs) call `focus_next`.

## Keyboard dispatch

The dispatch tree ([key_dispatch.rs](../../crates/ev-gui/src/key_dispatch.rs))
is built as elements draw. In [element.rs](../../crates/ev-gui/src/element.rs)
each element's prepaint pushes a node and pops it after its children, so
nodes mirror the element tree and hold focus and view ids. Paint re-enters
each node (`set_active_node`) to attach key context and listeners.

```mermaid
flowchart TD
    A["KeyDown from platform"] --> B["dispatch_event"]
    B --> C{"window dirty?"}
    C -- yes --> D["draw first"]
    C -- no --> E["dispatch path: root to focused node"]
    D --> E
    E --> F["keystroke interceptors"]
    F --> G["Keymap match with pending keystrokes"]
    G -- "prefix of a longer binding" --> H["store pending, start 1 s timer"]
    G -- "bindings matched" --> I["dispatch action of each binding until handled"]
    G -- "no binding" --> J["key listeners: capture root to focus, bubble back"]
    I -- "handled" --> M["keystroke observers"]
    I -- "not handled" --> J
    J --> K["modifiers listeners, keystroke observers"]
    K -- "still propagating" --> L["platform input handler inserts text"]
```

`Window::dispatch_key_event`, step by step:

1. If the window is dirty, it draws first so dispatch sees the latest tree.
2. It takes the focused node (or the root) and its `dispatch_path`.
3. A modifier pressed and released alone (shift, control, alt, platform or
   function) becomes a keystroke of its own, so it can be bound.
4. Keystroke interceptors (`App::intercept_keystrokes`) run and may stop it.
5. The keystroke, after any pending ones, is matched against the keymap
   with the path's context stack (its key contexts from the root down,
   see [below](#keymaps-and-key-contexts)). A prefix of a longer binding
   is kept pending; a one-second timer replays it if no key follows.
   Keystrokes that stop matching are replayed first.
6. For each matched binding, in precedence order, the action is dispatched
   on the focused node. The first one a handler accepts stops the loop
   and runs the keystroke observers.
7. Otherwise key listeners run, capture from the root down and bubble from
   the focused node up, then modifier listeners and keystroke observers.
   A key still propagating goes back to the platform as text input.

## Actions

[action.rs](../../crates/ev-gui/src/action.rs) defines the `Action` trait
(`boxed_clone`, `partial_eq`, `name`, `build` from JSON, and more). You
rarely implement it by hand:

- `actions!(namespace, [A, B])` declares unit structs `A` and `B` whose
  action names are `namespace::A` and `namespace::B`.
- `#[derive(Action)]` with `#[action(namespace = .., name = .., no_json,
  no_register, deprecated_aliases = [..], deprecated = "..")]` covers
  structs with data; they need `Deserialize` and `JsonSchema` unless
  `no_json`. Both register via `inventory` (except `no_register`), and
  `ActionRegistry` panics on duplicate names when the app loads them.

`Window::dispatch_action_on_node` runs listeners in four passes: global
capture, element capture from the root down, element bubble from the
focused node up, then global bubble. Before each bubble listener it sets
`propagate_event = false`, so a handler consumes the action by default;
call `cx.propagate()` to let ancestors see it too. On a `div`,
`on_action::<A>` registers a bubble handler and `capture_action::<A>` a
capture one. `App::on_action` adds a global bubble handler.
`Window::dispatch_action` dispatches on the focused node after the current
update; `FocusHandle::dispatch_action` targets that handle's node.

## Keymaps and key contexts

`KeyBinding::new("cmd-k left", action, Some("Editor"))`
([binding.rs](../../crates/ev-gui/src/keymap/binding.rs)) parses
space-separated keystrokes and panics on a parse error; `KeyBinding::load`
returns the error instead. Modifiers are `cmd` (also `super`, `win`),
`ctrl`, `alt`, `shift`, `fn`, and `secondary` (cmd on macOS).
`App::bind_keys` appends bindings and refreshes every window.

A `KeyContext` ([context.rs](../../crates/ev-gui/src/keymap/context.rs))
is a set of identifiers and `key=value` pairs, parsed from a string such
as `"Editor Composer"` or `"Pane mode=full"`. `.key_context(..)` attaches
one to an element's node, and the context stack is those on the path.

A binding's context is a `KeyBindingContextPredicate`: identifiers,
`a == b`, `a != b`, `!p`, `p && q`, `p || q`, and `p > q`. `depth_of`
finds the deepest prefix of the stack whose last context satisfies the
predicate. In `p > q`, `q` is tested there and `p` on a context above it;
`!p` holds only if `p` matches at no depth.

Precedence comes from `bindings_for_input` in
[keymap.rs](../../crates/ev-gui/src/keymap.rs):

1. Deeper matching contexts win, so an editor binding beats a pane binding.
2. A binding without a context counts as matching at the deepest level.
3. At equal depth, later-added bindings win.
4. A `NoAction` binding with no meta or meta 0 (a user binding) hides
   matches below it, which disables a key; other `NoAction`s are skipped.
5. A pending prefix is ignored when a later-added binding matches exactly.

For hints and menus, `Window::bindings_for_action` and
`keystroke_text_for` answer "which keys run this here".

## Text input and IME

Typed text reaches views through an input handler, not key listeners. In
paint, an element calls `Window::handle_input(&focus, handler, cx)`; it is
kept only if `focus` is focused, and the last one goes to the platform.
A view implements `EntityInputHandler`
([input.rs](../../crates/ev-gui/src/input.rs)): text and selection queries,
`replace_text_in_range`, the marked-text (IME composition) methods,
`bounds_for_range` (for `firstRectForCharacterRange:`), and
`character_index_for_point`. `ElementInputHandler::new(bounds, view)`
adapts it. Ranges are UTF-16, as macOS uses. `EditorElement::paint` in
[ev-view-ui/src/editor.rs](../../crates/ev-view-ui/src/editor.rs) is a
real example.

## Drag and drop

`.on_drag(value, build_preview)` arms a drag on left mouse down; a move
beyond `DRAG_THRESHOLD` (2 px) sets `cx.active_drag` with the value and a
preview view, which the window draws at the pointer. `drag_over::<T>`
styles a target while a `T` is dragged over it, and `on_drop::<T>` runs on
mouse up over the target when the dragged value is a `T`, subject to
`can_drop`. Mouse up clears the drag. `on_drag_move::<T>` follows a drag
anywhere, for resize handles. Files dragged in from Finder arrive as
`FileDropEvent`s, which `dispatch_event` turns into an `ExternalPaths`
drag, moves and a mouse up, so `on_drop::<ExternalPaths>` receives them.

## Example: ev-view's draft editor

[draft_editor.rs](../../crates/ev-view-editor/src/draft_editor.rs) shows the full
pattern. It declares two actions and their bindings:

```rust
actions!(draft_editor, [SaveAndClose, Close]);

pub fn bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("cmd-enter", SaveAndClose, Some("DraftEditor")),
        KeyBinding::new("cmd-w", Close, Some("DraftEditor")),
    ]
}
```

Its `render` puts the context and handlers on the root `div`:

```rust
div()
    .key_context("DraftEditor")
    // ... layout and style ...
    .on_action(cx.listener(|this, _: &SaveAndClose, _, cx| this.save_and_close(cx)))
    .on_action(cx.listener(|this, _: &Close, _, cx| this.close(cx)))
```

The `div` is not focusable; focus sits on the editor inside it. So
`DraftEditor` is on the context stack while that editor is focused, and
the action bubbles up from the editor to this `div`.

All bindings are installed once by `shortcuts::init`
([shortcuts.rs](../../crates/ev-view/src/shortcuts.rs)), which calls
`cx.bind_keys(model::bindings(..))`. `model::bindings` in
[shortcuts/model.rs](../../crates/ev-view/src/shortcuts/model.rs) joins
the editor, file editor, draft editor and session search bindings, the
fixed bindings (tab switching, back and forward, `cmd-s` in
`FilePreviewSave`), and the user-editable `CATALOG`. App entries have no
context; composer entries use `"Editor && Composer"`, matching the
editor's `"Editor Composer"` context. Reloading the shortcuts file calls
`clear_key_bindings` and `bind_keys` again. App-wide handlers such as
`ToggleSidebar` use `cx.on_action` in
[layout.rs](../../crates/ev-view/src/layout.rs). See
[commands.md](../ev-view/commands.md) for the shortcut list.

## Pitfalls

- Listeners live one frame. A reused cached view keeps last frame's
  listeners; an element not drawn at all has none.
- A raw `on_mouse_event` handler sees events anywhere in the window.
- Action handlers stop propagation by default; key and mouse ones do not.
  A shortcut seems dead? Check `Window::context_stack` for its context.
