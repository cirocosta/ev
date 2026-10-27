# ev-gui

ev-gui is the UI framework the ev desktop viewer draws with. This page
tells you where it came from, which crates make it up, how to think
about it before you read any code, and in what order to read the rest
of these documents. It ends with the smallest program that opens a
window.

## What it is

[`crates/ev-gui`](../../crates/ev-gui) started as Zed's gpui 0.2.2
(Apache-2.0, see [LICENSE-APACHE](../../crates/ev-gui/LICENSE-APACHE)).
It was first trimmed in a separate fork called nanogpui, which removed
the Linux, Windows and blade backends and screen capture, and shared
one GPU context across windows. Commit `7b55e114` ("gui: bring gpui
into ev as ev-gui") then moved it into this repository. From there it
is ev's code: its interfaces and internals change for the
viewer's needs, with the goal stated in
[crates/ev-gui/README.md](../../crates/ev-gui/README.md): the fastest
renderer for very large sessions, many sessions and many windows.

The library is still named `gpui` (see `[lib] name = "gpui"` in
[Cargo.toml](../../crates/ev-gui/Cargo.toml)), so code writes
`use gpui::...`. The workspace
[Cargo.toml](../../Cargo.toml) maps `gpui` to `ev-gui` and turns on
the `runtime_shaders` feature, which makes
[build.rs](../../crates/ev-gui/build.rs) stitch the Metal shader source
for compilation at run time instead of building a `.metallib`.

### Supported platforms

| Platform | Backend | Use |
| --- | --- | --- |
| macOS | AppKit windows, Metal rendering, CoreText text, GCD dispatch | the real viewer |
| any OS | `TestPlatform` in [platform/test](../../crates/ev-gui/src/platform/test) | headless tests |

On any other OS, `current_platform` in
[platform.rs](../../crates/ev-gui/src/platform.rs) panics: only tests
run there. `Application::headless()` still uses the macOS platform; its
`run` calls your closure at once and then spins a bare `CFRunLoopRun`
instead of starting `NSApplication`. Nothing else checks the flag, so
it does not by itself stop `open_window`.

### Helper crates

Each helper crate is a vendored copy of the matching gpui 0.2.2 crate.
The packages are named `ev-gui-*` (so their libraries are `ev_gui_*`),
and dependents rename them back to upstream's names, e.g.
`collections = { .., package = "ev-gui-collections" }` in
[ev-gui's Cargo.toml](../../crates/ev-gui/Cargo.toml). That keeps the
vendored code unchanged: it still writes `collections::` or `util::`.

| Crate | Imported as | What it provides |
| --- | --- | --- |
| `ev-gui-collections` | `collections` | `HashMap`/`HashSet`/`IndexMap` aliases over the Fx hasher |
| `ev-gui-refineable` | `refineable` | the `Refineable` trait behind `Style`/`StyleRefinement` |
| `ev-gui-derive-refineable` | | `#[derive(Refineable)]` |
| `ev-gui-macros` | `gpui_macros` | `Action`, `Render`, `IntoElement`, `AppContext`, `VisualContext` derives, `#[gpui::test]`, and the style method generators |
| `ev-gui-sum-tree` | `sum_tree` | the B-tree used by `list` and `tab_stop` |
| `ev-gui-util` | `util` | shared helpers such as `ResultExt`, `defer`, `post_inc` |
| `ev-gui-util-macros` | `util_macros` | test path macros and the `perf` attribute |
| `ev-gui-perf` | `perf` | data types for the `perf` attribute and its runner binary |
| `ev-gui-http-client` | `http_client` | the `HttpClient` trait, used by `img` for URLs |
| `ev-gui-semantic-version` | `semantic_version` | `SemanticVersion`, e.g. for macOS version checks |
| `ev-gui-media` | `media` | CoreMedia/CoreVideo bindings; a macOS dependency not referenced from `src` today |

## The mental model

Hold on to five ideas; every other document elaborates one of them.

1. **One `App` owns all state.** `App` in
   [app.rs](../../crates/ev-gui/src/app.rs) holds every entity, every
   window, every global, every subscription and the effect queue. It
   lives in an `Rc<RefCell<..>>` on the main thread. There is no
   shared-memory concurrency in UI state at all.
2. **Entities are handles, not pointers.** `cx.new(|cx| State { .. })`
   moves `State` into the app and gives you an `Entity<State>`: a
   reference-counted id plus a type. You reach the state only through
   a context: `entity.read(cx)` or `entity.update(cx, |state, cx| ..)`.
3. **Change is announced, then flushed.** Mutating an entity does
   nothing by itself. You call `cx.notify()` or `cx.emit(event)`, which
   queue effects. The app runs observers and subscribers after the
   outermost update returns, when every entity is back in its slot.
4. **Windows draw from views.** A view is an entity whose type
   implements `Render`. A window has one root view. When something the
   window read changes, the window is marked dirty and redraws on the
   next display frame.
5. **A frame is a pipeline.** `render` builds a fresh element tree;
   elements request layout (computed by taffy, a flexbox layout
   crate), prepaint (positions, hitboxes), and paint primitives into a
   `Scene`; the Metal renderer draws the `Scene`.

```mermaid
flowchart LR
    R["Render::render"] --> T["element tree"]
    T --> L["request_layout (taffy)"]
    L --> P["prepaint: bounds, hitboxes"]
    P --> Q["paint: primitives"]
    Q --> S["Scene"]
    S --> M["Metal renderer"]
```

Async work follows the same rule as everything else: futures that touch
UI state run on the main thread through the `ForegroundExecutor`;
`Send` work runs on the `BackgroundExecutor` and hands results back.

## Subsystems

The diagram groups the main modules of
[crates/ev-gui/src](../../crates/ev-gui/src) by what they own. Arrows
read as "uses".

```mermaid
flowchart TB
    subgraph core["App core"]
        app["app.rs, app/*: App, entities, effects, globals"]
        exec["executor.rs: tasks, executors"]
    end
    subgraph win["Window"]
        window["window.rs: frames, invalidation, focus"]
        dispatch["key_dispatch.rs, keymap, action.rs: input"]
    end
    subgraph ui["Elements"]
        element["element.rs, view.rs: Element, views"]
        elements["elements/: div, text, list, img, svg"]
        styling["style.rs, styled.rs, taffy.rs: style, layout"]
    end
    text["text_system/: shaping, wrapping, caches"]
    scene["scene.rs: primitives, chunks"]
    subgraph plat["Platform"]
        mac["platform/mac: AppKit, Metal, CoreText, GCD"]
        test["platform/test: headless"]
    end
    app --> window
    app --> exec
    exec --> plat
    window --> element
    window --> dispatch
    element --> elements
    elements --> styling
    elements --> text
    window --> scene
    scene --> mac
    text --> mac
```

## Reading order

Read top to bottom the first time. Each page stands alone after that.

| Document | What you learn |
| --- | --- |
| [app-and-entities.md](app-and-entities.md) | `App`, `Entity`, `Context`, leases, notify/observe/subscribe, the effect queue, globals |
| [async.md](async.md) | executors, `Task`, `cx.spawn`, `AsyncApp`, the GCD and test dispatchers, timers |
| [elements.md](elements.md) | `Render`, `RenderOnce`, `IntoElement`, the `Element` phases, element state, `div` |
| [custom-elements.md](custom-elements.md) | writing your own `Element`: a leaf, a wrapper, and an interactive one |
| [layout-and-style.md](layout-and-style.md) | `Style`, the `Styled` fluent API, refinement, taffy, units |
| [frames.md](frames.md) | a window's frame: invalidation, scheduling, cached views, hitboxes |
| [input.md](input.md) | mouse and key dispatch, focus, actions, keymap contexts, tab stops |
| [text.md](text.md) | fonts, shaping, line layout, wrapping, text caches |
| [rendering.md](rendering.md) | `Scene` primitives, batching, the Metal renderer, the atlas, shaders |
| [platform.md](platform.md) | the platform traits, the macOS backend, the test platform |
| [lists-and-animation.md](lists-and-animation.md) | `list`, `uniform_list`, `sum_tree`, scrolling, anchored and deferred, animation |
| [testing.md](testing.md) | `TestAppContext`, `VisualTestContext`, determinism, leak detection |
| [performance.md](performance.md) | ev's performance work and where it diverges from upstream gpui |

The viewer that uses all of this is described in
[../ev-view/README.md](../ev-view/README.md).

## Hello window

This program opens one window with a counter that counts clicks. It
follows the shape of `open_window` in
[ev-view's main.rs](../../crates/ev-view/src/main.rs); the `Counter`
view is illustrative.

```rust
use gpui::{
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
                cx.notify(); // the window read `Counter`, so it redraws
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

What happens, in order:

- `Application::new()` builds the `App` on the main thread (it asserts
  so) with the macOS platform.
- `run` hands control to `NSApplication`; your closure runs once the
  app has finished launching.
- `open_window` creates the platform window, calls your closure to
  build the root view, and draws once before it returns.
- `.id("counter")` makes the `div` stateful, which `on_click` needs.
  `cx.listener` turns a method-like closure over `&mut Counter` into
  the `Fn(&ClickEvent, &mut Window, &mut App)` the element wants.

The same view runs headless in a test. `add_window_view` opens a
`TestPlatform` window and returns the view and a `VisualTestContext`
(illustrative test; it uses the same calls as
[native_regressions.rs](../../crates/ev-view-editor/src/file_editor/native_regressions.rs)):

```rust
#[gpui::test]
fn counts(cx: &mut gpui::TestAppContext) {
    let (counter, cx) = cx.add_window_view(|_window, _cx| Counter { clicks: 0 });
    counter.update(cx, |counter, cx| {
        counter.clicks += 1;
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(counter.read_with(cx, |counter, _| counter.clicks), 1);
}
```

## Where ev differs from gpui 0.2.2

The entity, context, async context, subscription, global and executor
files, and both dispatchers, are still identical to gpui 0.2.2.
`app.rs` differs only in removed screen-capture and Linux-only APIs,
in gating the inspector on debug builds, and in one change described in
[app-and-entities.md](app-and-entities.md#how-windows-learn-what-to-redraw).
The differences live mostly in the window, scene, text and Metal code.
A partial list from `git log -- crates/ev-gui`:

- cached views reuse their paint as sealed scene chunks;
- element ids are a 64-bit path hash;
- glyph tiles are cached per window, line layouts are shared across
  windows;
- an idle window stops its display link and wakes it when it becomes
  dirty;
- glyphs can fade in on the GPU, timed by `animation_clock` and
  `Reveal` in [reveal.rs](../../crates/ev-gui/src/reveal.rs);
- the inspector exists only in debug builds.

[performance.md](performance.md) explains these, and
[crates/ev-gui/docs/perf-log.md](../../crates/ev-gui/docs/perf-log.md)
records their measurements.
