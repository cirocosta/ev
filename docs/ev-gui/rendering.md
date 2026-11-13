# Rendering

This page follows a frame through ev-gui: what makes a window draw,
the steps of a draw, how cached views are reused, what the scene
contains, how text is shaped, how animation asks for frames, and what
the macOS and test platforms do with the result. Read it when a window
draws too often, not at all, or in the wrong order.

You need the terms from [App and entities](app-and-entities.md) and
[Elements and layout](elements-and-layout.md).

## When a window draws

Each window has a dirty flag and a frame clock. The clock is the
display's refresh signal: on macOS a display link that calls the
window's frame callback on the main thread once per refresh.

The window becomes dirty when:

- an entity that the last frame read calls `cx.notify()`;
- code calls `window.refresh()` or `cx.refresh_windows()`;
- the window is resized or changes scale factor or display;
- focus moves, or the pointer changes what is hovered, pressed, or
  dragged.

On each tick, the frame callback in `Window::new`
([window.rs](../../crates/ev-gui/src/window.rs)) does this:

1. Runs the callbacks queued with `window.on_next_frame`.
2. If the window is dirty, draws a new frame and presents it.
3. Otherwise, presents the last scene when something still needs it:
   a frame that was drawn but not yet shown, recent input in the
   active window on a variable-refresh display, or text that is fading
   in. In Low Power Mode the input case is skipped and a fade presents
   on every other refresh.
4. Returns whether the clock should keep running.

The clock stops when the window is idle and restarts when the window
becomes dirty or receives input. It keeps running while any of these
hold:

| Condition | Why |
| --- | --- |
| The window is dirty or has frame callbacks | There is work for the next tick. |
| Input arrived less than 1 s ago | Restarting the clock between wheel events loses scroll cadence. |
| A changed frame was drawn less than 250 ms ago (`DRAW_GRACE`) | Streamed updates arrive between refreshes; a restart shows each one a refresh late. |
| Text is still fading in | The fade advances on the GPU every refresh. |

An idle window therefore costs nothing: no timer, no draw, no present.
[input_frames.rs](../../crates/ev-gui/src/window/input_frames.rs) holds
these rules and their tests.

## One draw

`Window::draw` builds the next frame beside the one on screen, then
swaps them.

```mermaid
flowchart TD
    render["render: views build elements"] --> layout["layout: sizes and positions"]
    layout --> prepaint["prepaint: hitboxes, deferred draws, tooltips"]
    prepaint --> hit["hit test at the pointer"]
    hit --> paint["paint: primitives and listeners into the next frame"]
    paint --> finish["finish: sort the scene, swap frames"]
    finish --> present["present: Metal draws the scene"]
```

1. **Render and layout.** Starting at the root view, each view's
   `render` builds elements, and each element requests a layout node.
   The layout tree is computed for the viewport size.
2. **Prepaint.** Each element receives its bounds, inserts hitboxes,
   and prepaints its children. Elements wrapped in `deferred(..)` are
   prepainted after the main tree, in priority order, then the active
   drag's preview or the visible tooltip.
3. **Hit test.** The new hitboxes are tested against the pointer
   position, so hover styles painted next match this frame, not the
   last one.
4. **Paint.** Elements emit primitives into the frame's scene and
   register mouse listeners, key listeners, key contexts, focus
   handles, input handlers, and cursor styles. Deferred elements paint
   after the main tree, so they end up on top.
5. **Finish.** Element state that was used moves from the old frame to
   the new one; unused state is dropped. The scene is sorted. The
   frames swap. If the focus path changed, focus listeners run.
6. **Present.** The platform window draws the scene.

Elements are allocated in a thread-local arena of 1 MiB chunks and
freed together after present. That is why `window.draw(cx)` returns an
`ArenaClearNeeded` that you must `.clear()`: tests and benchmarks that
call `draw` directly write `window.draw(cx).clear()`.

The `Frame` struct in window.rs lists everything a frame owns: the
scene, hitboxes, mouse listeners, the dispatch tree (key listeners,
contexts, and focus), element state, deferred draws, tooltip requests,
cursor styles, input handlers, and tab stops.

## Reusing cached views

Without caching, every draw renders every view.
`AnyView::cached(style)` lets a frame reuse a view's previous output;
[App and entities](app-and-entities.md#when-a-view-renders-again)
lists the conditions.

Reuse happens in both drawing phases. In prepaint, the window copies
the view's range of hitboxes, tooltip requests, deferred draws, and
dispatch nodes from the previous frame, and keeps its shaped text
alive. In paint, it copies the view's range of scene operations,
mouse listeners, input handlers, cursor styles, and tab stops. The
view's `render` does not run, and no layout is computed for its
subtree.

A cached view paints into a scene chunk of its own, with draw orders
local to the view. Reusing the view inserts the sealed chunk into the
new scene whole, with one insert into the ordering structure, instead
of once per primitive.

`ev_gui::App::view_renders(entity_id)`, available in tests, counts how
often a view rendered. The tests in
[invalidation_tests.rs](../../crates/ev-gui/src/window/invalidation_tests.rs)
and [press_tests.rs](../../crates/ev-gui/src/window/press_tests.rs)
use it to assert that an interaction redraws one view and reuses its
siblings.

## The scene

A scene ([scene.rs](../../crates/ev-gui/src/scene.rs)) is a list of
primitives in device pixels. There are six kinds:

| Primitive | Painted by |
| --- | --- |
| Quad | `window.paint_quad`: backgrounds, borders, rounded rectangles |
| Shadow | `window.paint_shadows` |
| Path | `window.paint_path`: filled vector shapes |
| Underline | `window.paint_underline`, `paint_strikethrough` |
| Monochrome sprite | Glyphs and SVG icons, tinted with a color |
| Polychrome sprite | Emoji and images |

Draw order is not paint order. Each primitive gets the lowest order
that is above everything it overlaps, so primitives that do not
overlap share an order and can be drawn in one batch.
`window.paint_layer(bounds, ..)` forces everything painted inside it
to one order.

Each primitive carries a content mask, the clip rectangle in effect
when it was painted (`window.with_content_mask`). A primitive whose
bounds lie outside its mask is dropped at insert time.

`Scene::finish` sorts each kind by order, groups sprites by atlas
texture, and clips away quads that are fully covered by opaque flat
quads drawn later, such as a window background under the panes that
tile it. The renderer then walks the batches in order.

## Text

Text goes through two layers
([text_system.rs](../../crates/ev-gui/src/text_system.rs)):

- `TextSystem` is shared by the app. It resolves fonts and owns the
  line layout cache: shaped and wrapped lines, shared by all windows.
- `WindowTextSystem` is per window. Elements call `shape_line` for a
  single line and `shape_text` for wrapped text.

Shaping (turning characters into positioned glyphs) is done by the
platform: CoreText on macOS. It is the expensive step, so layouts stay
cached after the text leaves the screen. Sweeps, scheduled every 64
finished frames counted across windows, drop layouts unused for 1800
frames, about half a minute at 60 Hz. Over an estimated 16 MiB a
sweep also drops layouts unused since the previous sweep.

Painting a line emits one sprite per glyph. Glyphs are rasterized once
into the sprite atlas and reused from there. The atlas is shared by
all windows.

## Animation

There is no animation loop. An animation is an element that asks for
another frame each time it draws.

- `window.request_animation_frame()` notifies the current view on the
  next frame. Call it during render or paint, every frame, for as long
  as the animation runs.
- `element.with_animation(id, Animation::new(duration), |element,
  delta| ..)` wraps that: it calls your closure with a `delta` from 0
  to 1 and requests frames until a one-shot animation ends.
  `.repeat()` makes it loop forever and `.with_easing(..)` shapes the
  delta ([animation.rs](../../crates/ev-gui/src/elements/animation.rs)).
  The animation starts when an element with that id is first drawn
  and is measured with the real clock, also in tests.

An animation stops when the element stops asking. A one-shot
`with_animation` does that by itself. With
`request_animation_frame`, make the request conditional:

```rust
impl Render for Pulse {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if self.frames_left > 0 {
            self.frames_left -= 1;
            window.request_animation_frame();
        }
        div().size_full()
    }
}
```

Warning: a repeating animation keeps its window drawing at the
display's refresh rate for as long as its element is rendered. In the
viewer, do not call these two directly. Use `animate` and `next_frame`
from [perf.rs](../../crates/ev-view-ui/src/perf.rs), which count the
frames they ask for; a viewer test fails on direct calls and on a
window that keeps drawing while idle.

Text that streams in fades without redrawing. `StyledText::reveal`
takes a `Reveal`, which records when each part of the text appeared.
Each glyph is stamped with that time and the shader computes its
opacity, so during the 160 ms fade (`FADE_MS`) the window presents the
same scene again and draws nothing
([reveal.rs](../../crates/ev-gui/src/reveal.rs)).

## Platforms

The `Platform`, `PlatformWindow`, `PlatformTextSystem`,
`PlatformAtlas`, and `PlatformDispatcher` traits in
[platform.rs](../../crates/ev-gui/src/platform.rs) are the boundary.
Two implementations exist.

**macOS** ([platform/mac](../../crates/ev-gui/src/platform/mac.rs)):

| Concern | Implementation |
| --- | --- |
| App and windows | AppKit, in `platform.rs`, `window.rs`, `events.rs` |
| Frame clock | A display link per window, paused when the frame callback returns false (`display_link.rs`) |
| Renderer | Metal, in `metal_renderer.rs` with `shaders.metal` |
| Atlas | `metal_atlas.rs`: monochrome and polychrome textures |
| Text | CoreText, in `text_system.rs` |
| Executors | Grand Central Dispatch, in `dispatcher.rs` |

The Metal device, shader library, pipelines, command queue, and atlas
are created once and shared by every window, so a second window opens
without compiling shaders. The workspace builds ev-gui with the
`runtime_shaders` feature: the shader source is embedded and compiled
when the app starts, on a thread of its own, and the first window
waits only for what is left. Without the feature, the build script
compiles the shaders with the Metal toolchain.

**Test** ([platform/test](../../crates/ev-gui/src/platform/test.rs)):
a headless platform for `#[ev_gui::test]`. Its window stores state and
draws nothing, its text system does no shaping, and its dispatcher is
deterministic. [Testing](testing.md) describes it.

### A panic under a callback

AppKit and Grand Central Dispatch call the macOS platform through
`extern "C"` functions, which Rust cannot unwind through: a panic that
reaches one aborts the process. The callbacks that run application
code have their bodies in `guard`, which catches the panic first
([callback_panic.rs](../../crates/ev-gui/src/platform/callback_panic.rs)):

| Callbacks | Run |
| --- | --- |
| Mouse, scroll, key, text input, and file drag events | Listeners, actions, and the input handler |
| The display link's frame, `displayLayer:`, and a frame's presented handler | Rendering, and the observers of presents |
| The window's move, resize, key status, close, and appearance events | The window's observers |
| Finish launching, reopen, will terminate, open URLs, menu actions and validation | The closures given to `Application` and `App` |
| The executors' tasks, on any thread | Every spawned future |

`ev_gui::on_callback_panic(fn() -> !)` sets, once per process, the
function that ends the process after such a panic; only the first one
counts. It runs once, after the panic hook, on the thread that
panicked, and must not return. ev-gui does not keep the window alive,
because the panic may have left entities and window state half
changed: from the first panic caught, every guarded callback returns
without running, so the function may show a modal alert, whose event
loop still calls them. A quit that `cx.quit()` queued earlier is
dropped, and a callback that panics on another thread meanwhile waits
for the process to end. With no function set, the panic aborts as before.

The test platform dispatches simulated input under the same guard, but
headless tests do not reach the `extern "C"` functions. A test with a
real window does; it needs a GUI session and runs only with
`-- --ignored` ([callback_panic.rs](../../crates/ev-gui/tests/callback_panic.rs)).

## Measuring presents

`ev_gui::observe_presents(fn)` registers one process-wide observer
that receives, for every presented frame, the seconds from commit to
the screen, or `None` when the system dropped the frame. Only the
first observer registered counts, and it may run on any thread.
`observe_presentations` reports submission and callback separately.
Until an observer is set, frames ask the display for nothing. Both are
in [presented.rs](../../crates/ev-gui/src/presented.rs).

Setting the environment variable `EV_GUI_MEASUREMENTS` to `1` or
`true` prints `frame duration: <time>` to stderr for each drawn frame.

## Related

- [Performance](performance.md): what these mechanisms save and how to
  measure.
- [Viewer internals](../ev-view/architecture.md)
