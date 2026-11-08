# ev-gui

The ev-gui user interface (UI) framework gives the desktop viewer its
windows, layout, input, and rendering. Use its guides to understand the
framework before changing a view or writing an element. Read the
[Viewer overview](../ev-view/README.md) first for the application that uses
it.

## What it is

The framework derives from gpui 0.2.2, the UI framework of the Zed code
editor, and keeps its Apache-2.0 license; see
[LICENSE-APACHE](../../crates/ev-gui/LICENSE-APACHE). Its goal is the fastest
renderer ev can have for very large sessions, many sessions at once, and
many windows. A session is one unit of agent work; the viewer presents
sessions, while ev-gui supplies the UI mechanisms.

Import the crate as `ev_gui`, usually with `use ev_gui::prelude::*;`.
[lib.rs](../../crates/ev-gui/src/lib.rs) exports its public types and traits.
This is a viewer-specific framework, not a general-purpose library; its
interfaces change with the viewer's needs.

## Platforms and helper crates

On macOS, ev-gui uses Apple's frameworks: AppKit for windows and events,
Metal (Apple's programming interface for the graphics processing unit, or
GPU) for rendering, CoreText for font shaping, and Grand Central Dispatch
(GCD) for scheduling.

| Platform | Backend | Use |
| --- | --- | --- |
| macOS | AppKit windows, Metal rendering, CoreText text, GCD scheduling | Native viewer windows |
| Headless test platform | `TestPlatform`, enabled by `test-support` | UI tests without native windows |

Outside macOS, `Application::new()` reaches `current_platform` in
[platform.rs](../../crates/ev-gui/src/platform.rs) and panics. Use the test
platform there; see [Testing](testing.md) for setup and what a headless pass
proves.

The workspace [Cargo.toml](../../Cargo.toml) enables ev-gui's
`runtime_shaders` feature. On macOS,
[build.rs](../../crates/ev-gui/build.rs) stitches the Metal shader source
with its generated header for compilation at run time instead of building
a `.metallib`, a compiled Metal shader library.

| Crate | What it provides |
| --- | --- |
| `ev-gui-macros` | `IntoElement` and `Refineable` derives, and `#[ev_gui::test]` |
| `ev-gui-layout` | The flexbox, block, and leaf layout engine; see [Layout engine](layout-engine.md) |

The framework declares both helper dependencies in
[ev-gui/Cargo.toml](../../crates/ev-gui/Cargo.toml).

## Mental model

Five ideas connect the framework's state, rendering, and execution:

- **One `App` owns UI state.** `App` in
  [app.rs](../../crates/ev-gui/src/app.rs) holds entities and windows. An
  entity is an app-managed state object. The app also holds globals
  (app-wide values keyed by type), subscriptions (callback registrations
  for notifications and events), and an effect queue (pending
  notifications, events, and deferred work). On macOS, the app lives on the
  main thread, behind a reference-counted `AppCell` that checks borrows at
  run time.
- **Entities have typed handles.** `cx.new(|cx| State { .. })` moves
  `State` into the app and returns an `Entity<State>`, a reference-counted
  identifier with a type. Read or update it through a context, the `cx`
  argument that grants access to the app: `entity.read(cx)` or
  `entity.update(cx, |state, cx| ..)`.
- **Updates announce changes through effects.** Mutation inside
  `entity.update` does not notify automatically; `entity.write` and
  dropping an `entity.as_mut` guard do. Effects flush after the outermost
  update closure finishes, before that update call returns. Read
  [App and entities](app-and-entities.md) for notification, events, and
  effect timing.
- **Windows draw from views.** A view is an entity whose type implements
  `Render`. Each window has a root view. Notifications from entities the
  window reads can mark it dirty, meaning it needs another draw; see
  [Frames](frames.md).
- **A frame is a pipeline with caches.** `render` returns an element tree.
  An element is a short-lived description of one piece of UI, such as a
  `div` with its style, children, and listeners. Each call to `render`
  builds these descriptions again. The drawing pipeline has three phases.
  In layout, elements request bounds from `ev-gui-layout`. In prepaint,
  they record their final positions and hitboxes, the regions used for
  pointer hit testing. In paint, they emit drawing primitives into a
  `Scene`, which the Metal renderer draws. A view wrapped with
  `AnyView::cached` can skip `render` and reuse prepaint and paint when its
  cache remains valid; see [View caching](frames.md#view-caching).

The drawing path produces a scene for the renderer:

```mermaid
flowchart LR
    R["Render::render"] -->|builds| T["Element tree"]
    T -->|requests bounds| L["Layout: ev-gui-layout"]
    L -->|positions elements| P["Prepaint: hitboxes"]
    P -->|prepares| Q["Paint: drawing primitives"]
    Q -->|records| S["Scene"]
    S -->|submitted to| M["Metal renderer"]
```

On macOS, futures that touch UI state run on the main thread through the
`ForegroundExecutor`. Work that implements Rust's `Send` trait can run on
other threads through the `BackgroundExecutor` and hand results back; see
[Async](async.md) and [executor.rs](../../crates/ev-gui/src/executor.rs).
Headless tests use the test dispatcher's simulated foreground context
rather than requiring the operating system's main thread; see
[Testing](testing.md).

## Subsystems

The app coordinates windows and executors. Windows build element trees,
which use layout and text services and paint scenes. Platform
implementations provide native drawing and task dispatch, or headless
substitutes for tests.

```mermaid
flowchart TB
    app["App: entities, effects, globals"] -->|owns| win["Windows: frames, focus, input"]
    app -->|schedules through| exec["Executors: foreground and background"]
    win -->|build| elements["Elements and views"]
    elements -->|request bounds from| layout["Style and layout"]
    elements -->|shape text with| text["Text system"]
    elements -->|paint into| scene["Scenes: drawing primitives"]
    scene -->|drawn by| platform["Platform: macOS or headless tests"]
    exec -->|dispatch through| platform
```

Start with [app.rs](../../crates/ev-gui/src/app.rs) for ownership,
[window.rs](../../crates/ev-gui/src/window.rs) for frames and input, and
[element.rs](../../crates/ev-gui/src/element.rs) for the element contract.
[platform.rs](../../crates/ev-gui/src/platform.rs) defines the platform
interfaces.

## Reading order

Read top to bottom for a first pass, then use the individual guides as
references. In the Input guide, IME means input method editor, the system
that lets people compose text before inserting it.

| Guide | What it covers |
| --- | --- |
| [App and entities](app-and-entities.md) | Who owns UI state, and how updates, notify, and effects work. |
| [Async](async.md) | Executors, tasks, cancellation, and timers. |
| [Elements](elements.md) | Views, components, element phases, `div`, and element state. |
| [Custom elements](custom-elements.md) | Writing your own `Element`, phase by phase. |
| [Layout and style](layout-and-style.md) | How style methods become a `Style` and laid-out bounds. |
| [Layout engine](layout-engine.md) | The `ev-gui-layout` crate: flex, block, and leaf layout and its cache. |
| [Frames](frames.md) | Invalidation, the frame clock, view caching, and hit testing. |
| [Input](input.md) | Mouse and key dispatch, focus, actions, keymaps, IME, and drag and drop. |
| [Text](text.md) | Fonts, shaping, line layout, wrapping, and glyph sprites. |
| [Rendering](rendering.md) | Scenes, draw order, batches, the Metal renderer, and the atlas. |
| [Platform](platform.md) | The platform seam, the macOS backend, and the test platform. |
| [Lists and animation](lists-and-animation.md) | Scrolling, `uniform_list`, `list`, overlays, and animation. |
| [Testing](testing.md) | Headless UI tests and what a pass proves. |
| [Performance](performance.md) | What keeps frames cheap, current costs, and rules for your views. |

## Hello window

On macOS, install the
[build prerequisites](../../README.md#build-and-install) first. Add a
binary crate under `crates/` in the ev workspace and declare
`ev-gui = { workspace = true }` under its `[dependencies]` in `Cargo.toml`.
This also enables `runtime_shaders`. Put this illustrative program in its
`src/main.rs`. It opens a window with a counter that increments when you
click it. The setup follows
`open_window`, `handle_launch`, and `open_main_window` in
[main.rs](../../crates/ev-view/src/main.rs).

```rust
use ev_gui::{
    App, Application, Bounds, Context, Window, WindowBounds, WindowOptions, div,
    prelude::*, px, rgb, size,
};

struct Counter {
    clicks: usize,
}

impl Render for Counter {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("counter")
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(0x202020))
            .text_color(rgb(0xffffff))
            .child(format!("clicked {} times", self.clicks))
            .on_click(cx.listener(|this, _event, _window, cx| {
                this.clicks += 1;
                cx.notify(); // announce the change so the window redraws
            }))
    }
}

fn main() {
    Application::new().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(400.), px(300.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_window, cx| cx.new(|_cx| Counter { clicks: 0 }),
        )
        .expect("open the window");
        cx.activate(true);
    });
}
```

The startup sequence is:

1. `Application::new()` builds the app with the macOS platform and requires
   the main thread.
2. `run` hands control to AppKit's `NSApplication`. Your closure runs once
   the app finishes launching.
3. `open_window` creates the platform window, calls your closure to build
   its root view, and draws once before returning.

The `.id("counter")` call makes the `div` stateful, which `on_click` needs.
The `cx.listener` call adapts a closure over `&mut Counter` to the
`Fn(&ClickEvent, &mut Window, &mut App)` callback the element accepts.

The same view can run headless. Enable ev-gui's `test-support` feature as a
dev-dependency before adding this illustrative test; see
[Turning it on](testing.md#turning-it-on). The `add_window_view` helper in
[test_context.rs](../../crates/ev-gui/src/app/test_context.rs) returns the
view and a `VisualTestContext`, which gives the test access to its window
and app. This test checks a state update, not mouse dispatch.

```rust
#[ev_gui::test]
fn counts(cx: &mut ev_gui::TestAppContext) {
    let (counter, cx) = cx.add_window_view(|_window, _cx| Counter { clicks: 0 });
    counter.update(cx, |counter, cx| {
        counter.clicks += 1;
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(counter.read_with(cx, |counter, _| counter.clicks), 1);
}
```

## Pitfalls and invariants

- Keep entity access in the foreground context. Native macOS UI work stays
  on the main thread; see [Async](async.md) for returning background results.
- Announce changes made inside `entity.update`; see
  [App and entities](app-and-entities.md) for the effect rules.
- Treat a headless pass as evidence about the test platform, not native
  rendering or delivery to the display; see [Testing](testing.md).
