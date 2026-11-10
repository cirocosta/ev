# ev-gui

ev-gui is the UI framework that the ev viewer draws with. It owns the
application object, the windows, the element tree, layout, text, input
dispatch, and the renderer. Read this page before you change a view in
`crates/ev-view*` or the framework itself; it assumes you know Rust and
have never used gpui.

ev-gui opens windows only on macOS, where it draws with Metal, shapes
text with CoreText, and talks to AppKit. A second, headless platform
runs the tests on any OS. On another OS, `Application::new()` panics
with `ev-gui runs only on macOS; use the test platform elsewhere`.

## Crates

| Crate | Role |
| --- | --- |
| [ev-gui](../../crates/ev-gui/src/lib.rs) | App, entities, windows, elements, text, input, scene, platforms |
| [ev-gui-layout](../../crates/ev-gui-layout/src/lib.rs) | Flexbox and block layout over a tree rebuilt every frame |
| [ev-gui-macros](../../crates/ev-gui-macros/src/lib.rs) | `#[derive(IntoElement)]`, `#[derive(Refineable)]`, `#[ev_gui::test]` |

ev-gui is a foundation: it depends on no ev crate outside `ev-gui*`.
[check-crates.sh](../../scripts/check-crates.sh) enforces that.

## Relation to gpui

ev-gui started as Zed's gpui 0.2.2 (Apache-2.0), cut down to the macOS
and test platforms, with its helper crates kept next to it as
`ev-gui-*`. From there it is ev's own: its interfaces and internals
change for the viewer's needs. The vocabulary below (App, entity,
context, view, element) comes from gpui, so gpui material explains the
ideas, but do not trust it for signatures or behavior. Check the source
here. These points hold in this crate today:

- Layout is `ev-gui-layout`. It follows the algorithms of taffy 0.9 and
  uses taffy only as a test oracle.
- `Styled` offers a short, fixed set of style methods. You add a row
  when you need a new value; see
  [Elements and layout](elements-and-layout.md#style).
- `actions!` declares unit structs only, and a `KeyBinding` holds one
  keystroke, never a sequence.
- `#[ev_gui::test]` takes no arguments.
- A window stops its frame clock when nothing changes, and a cached
  view replays its last paint as one chunk. See
  [Rendering](rendering.md).

## Mental model

**App.** One `App` holds all state: entities, windows, globals, the
keymap, and the executors. It lives on the main thread. You never own
it; you get `&mut App` (usually named `cx`) in callbacks.

**Entities.** An entity is a value of your type that the `App` owns.
`cx.new(|cx| MyState { .. })` returns an `Entity<MyState>`, a
reference-counted handle. You read or change the value through the
handle and a context: `entity.read(cx)`, `entity.update(cx, |state, cx|
..)`.

**Contexts.** A context is how code reaches the `App`. `Context<T>` is
an `App` plus "the entity being updated", so it adds `cx.notify()`,
`cx.emit(..)`, `cx.listener(..)`, and `cx.spawn(..)`. Async code gets
an `AsyncApp`, which holds the `App` weakly and returns `Result`.

**Views.** A view is an entity whose type implements `Render`. Its
`render` method builds a tree of elements from the current state. A
window has one root view.

**Elements.** Elements are short-lived values (`div()`, text, `list`)
that describe one frame. ev-gui builds them, lays them out, paints
them into a scene, and drops them. Nothing in the element tree
survives to the next frame except state stored under an element id.

**The frame loop.** Code changes state and calls `cx.notify()`. That
marks the view's window dirty. On the display's next refresh the
window draws: it renders the root view, lays out, prepaints, paints
into a `Scene`, and presents the scene with Metal. A window that is
not dirty draws nothing.

```mermaid
flowchart LR
    input["input, task, or timer"] --> update["update an entity"]
    update --> notify["cx.notify()"]
    notify --> dirty["window is dirty"]
    dirty --> draw["draw: render, layout, prepaint, paint"]
    draw --> present["present the scene"]
    present --> input
```

## A minimal app

This program opens a window with a click counter. Its shape follows
`open` in [showcase.rs](../../crates/ev-view/src/showcase.rs), and the
view follows `Button` in
[press_tests.rs](../../crates/ev-gui/src/window/press_tests.rs).

```rust
use ev_gui::{
    App, Application, Bounds, Context, IntoElement, Render, Window,
    WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
};

struct Counter {
    count: usize,
}

impl Render for Counter {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("counter")
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(0x202020))
            .text_color(rgb(0xffffff))
            .on_click(cx.listener(|this, _, _, cx| {
                this.count += 1;
                cx.notify();
            }))
            .child(format!("clicked {} times", self.count))
    }
}

fn main() {
    Application::new().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(400.), px(200.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, cx| cx.new(|_| Counter { count: 0 }),
        )
        .expect("open the window");
        cx.activate(true);
    });
}
```

What each part does:

1. `Application::new().run(..)` starts the macOS event loop and calls
   the closure once the app has launched. It does not return until the
   app quits.
2. `cx.open_window` creates the window. Its closure returns the root
   view, built with `cx.new`.
3. `render` runs on every draw of the view. `div()` is the general
   container; the chained methods set its style.
4. `.id("counter")` gives the element an identity across frames.
   `on_click` exists only on elements with an id: ev-gui keeps the
   pending press in state stored under that id until the release.
5. `cx.listener` wraps a closure so that it receives `&mut Counter`.
   The closure changes state and calls `cx.notify()`. Without
   `notify`, the window does not draw again and the label stays stale.

The same view runs headless in a test, on Linux too:

```rust
use ev_gui::{Modifiers, TestAppContext, point, px};

#[ev_gui::test]
fn a_click_counts(cx: &mut TestAppContext) {
    let (counter, cx) = cx.add_window_view(|_, _| Counter { count: 0 });
    cx.simulate_click(point(px(10.), px(10.)), Modifiers::default());
    assert_eq!(counter.read_with(cx, |counter, _| counter.count), 1);
}
```

[Testing](testing.md) explains what such a test does and does not
prove.

## Where to look for a first change

| You want to | Read |
| --- | --- |
| Style a new element | [Style](elements-and-layout.md#style) |
| Add an action with a key binding | [Input](input.md), from the top |
| Give an element keyboard focus | [Focus](input.md#focus) |
| Add a row to a long list | [Lists](elements-and-layout.md#lists) |
| Update a view from background work | [Async](async.md), from the top |
| Animate, and stop animating | [Animation](rendering.md#animation) |
| Test any of these without a display | [Recipes](testing.md#recipes) |

## Reading order

1. [App and entities](app-and-entities.md): contexts, entities,
   `notify` and `emit`, globals, windows, and views.
2. [Elements and layout](elements-and-layout.md): `div`, style
   methods, components, text, lists, custom elements, and the layout
   engine.
3. [Input](input.md): actions, key bindings, focus, mouse events, and
   text input.
4. [Async](async.md): the two executors, tasks, timers, and
   cancellation.
5. [Rendering](rendering.md): what a frame does, view caching, the
   scene, text shaping, animation, and the two platforms.
6. [Testing](testing.md): `#[ev_gui::test]`, the test contexts, and the
   limits of headless tests.
7. [Performance](performance.md): what keeps a frame cheap and how to
   measure a change.

## Related

- [Viewer overview](../ev-view/README.md): the application built on
  ev-gui.
- [Viewer internals](../ev-view/architecture.md)
- [Build, test, and measure the viewer](../ev-view/development.md)
- [CONTRIBUTING.md](../../CONTRIBUTING.md): checks to run before a
  change lands.
