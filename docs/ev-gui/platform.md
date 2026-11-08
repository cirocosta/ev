# Platform

The platform layer connects ev-gui, ev's user interface framework, to the
operating system. It lets the same application state and rendering logic
use native macOS windows or in-memory test windows. Read the
[ev-gui overview](README.md), [App and entities](app-and-entities.md), and
[Frames](frames.md) first.

## Mental model

`App` owns application-wide state. `Window` coordinates the elements and
scene for one window. A scene collects the primitives the renderer draws;
see [Rendering](rendering.md). The platform boundary separates that work
from native services: `Platform` provides application services, and
`PlatformWindow` provides window services. Application code uses `App`
and `Window` rather than implementing these internal traits.

```mermaid
flowchart TD
    App["App"] -->|uses| P["dyn Platform"]
    Win["Window"] -->|uses| PW["dyn PlatformWindow"]
    P -->|opens| PW
    P -->|macOS implementation| MP["MacPlatform"]
    P -->|test implementation| TP["TestPlatform"]
    PW -->|macOS implementation| MW["MacWindow"]
    PW -->|test implementation| TW["TestWindow"]
```

The traits live in [platform.rs](../../crates/ev-gui/src/platform.rs).
`Platform`, `PlatformWindow`, `PlatformTextSystem`, and `PlatformAtlas`
are `pub(crate)`, so they are not public extension points.

## Choosing a backend

- `mod mac` compiles only on macOS. `mod test` compiles only for tests or
  with the `test-support` feature.
- `Application::new()` calls `current_platform()`, which constructs
  `MacPlatform` on macOS. Elsewhere it panics with
  `ev-gui runs only on macOS; use the test platform elsewhere`.
- `TestAppContext::build` constructs `TestPlatform` directly, bypassing
  `current_platform()`. Tests using `#[ev_gui::test]` can therefore run
  without a native windowing backend.

The constructors are in [app.rs](../../crates/ev-gui/src/app.rs) and
[test_context.rs](../../crates/ev-gui/src/app/test_context.rs).
macOS-only dependencies, including `cocoa`, `metal`, and `core-text`, are
declared in [Cargo.toml](../../crates/ev-gui/Cargo.toml).

The build script does nothing off macOS. On macOS,
[build.rs](../../crates/ev-gui/build.rs) generates Grand Central Dispatch
(GCD) bindings from
[dispatch.h](../../crates/ev-gui/src/platform/mac/dispatch.h) with `bindgen`
and a `scene.h` header with `cbindgen`. It also prepares Metal shaders;
[Rendering](rendering.md) explains the renderer and shader build modes.

## The `Platform` trait

`Platform` supplies application-wide services:

| Area | Methods |
| --- | --- |
| Execution and text | `background_executor`, `foreground_executor`, `text_system` |
| Lifecycle | `run`, `quit`, `activate`, `on_quit`, `on_reopen` |
| Windows and screens | `open_window`, `active_window`, `displays`, `primary_display` |
| URLs and files | `open_url`, `prompt_for_paths` |
| Menus | `set_menus`, `on_app_menu_action`, `on_validate_app_menu_command` |
| System services | `set_cursor_style`, `write_to_clipboard`, `read_from_clipboard` |

`App` registers callbacks for menu actions and shutdown. The macOS
platform invokes them from native application events on the main thread.

## The `PlatformWindow` trait

`Window::new` in [window.rs](../../crates/ev-gui/src/window.rs) calls
`Platform::open_window` to obtain a `Box<dyn PlatformWindow>`, then
registers callbacks on it. The window contract includes:

- State queries: `bounds`, `content_size`, `scale_factor`, `appearance`,
  `display`, `mouse_position`, `modifiers`, `capslock`, and `is_active`.
- Commands: `activate`, `minimize`, `zoom`, `toggle_fullscreen`,
  `set_opaque_background`, and `prompt`. The titlebar hooks
  `titlebar_double_click` and `start_window_move` have empty defaults;
  implementations can override them.
- Text input: `set_input_handler` and `take_input_handler` bridge the
  input method editor (IME). See [Input](input.md).
- Event callbacks: `on_input`, `on_active_status_change`, `on_resize`,
  `on_moved`, `on_should_close`, `on_close`, and `on_appearance_changed`.
- Frames: `on_request_frame`, `frame_requester`, `draw`, `draw_offscreen`,
  `completed_frame`, and `sprite_atlas`.

The callback registered with `on_request_frame` receives
`RequestFrameOptions` and returns whether the window wants another frame.
A backend can stop its clock when the callback returns `false`. The
closure returned by `frame_requester` restarts it. `WindowInvalidator`,
the object that tracks dirty state, calls that closure when work needs a
frame; see
[From notify to a dirty window](frames.md#from-notify-to-a-dirty-window).

## Other platform traits

The platform boundary also covers scheduling, text, texture storage, and
displays. An atlas stores images and glyphs for rendering.

| Trait | macOS implementation | Test implementation |
| --- | --- | --- |
| `PlatformDispatcher` | `MacDispatcher`: GCD main and high-priority global queues, with delayed dispatch for timers | `TestDispatcher`: a seeded deterministic scheduler |
| `PlatformTextSystem` | `MacTextSystem`: CoreText and `font-kit` | `NoopTextSystem` |
| `PlatformAtlas` | `MetalAtlas` | `TestAtlas` |
| `PlatformDisplay` | `MacDisplay`: a `CGDirectDisplayID` | `TestDisplay`: 1920 by 1080 px |

Read [Async](async.md), [Text](text.md), and [Rendering](rendering.md).

## The macOS backend

The native implementation uses the `cocoa` and `objc` crates to call
AppKit, the macOS application and window framework. It registers
Objective-C classes at load time with `ClassDecl` in `#[ctor]` functions.
Their `extern "C"` methods retrieve Rust state through an instance
variable on the native object.

### Application

[mac/platform.rs](../../crates/ev-gui/src/platform/mac/platform.rs)
registers `EvGuiApplication`, an `NSApplication` subclass, and
`EvGuiApplicationDelegate`. The delegate handles launch, reopen,
termination, menu actions, and menu validation. It also answers
`application:openURLs:`, but no callback is registered for incoming URLs,
so it drops them. This differs from `open_url`, which asks macOS to open
an outgoing URL.

`MacPlatformState`, behind a mutex, holds the executors, text system,
pasteboard, callbacks, and renderer context shared by the windows.
`run` calls `prepare_shaders`, which starts shader preparation on a
separate thread. It then stores the launch callback, installs the
delegate, and calls `NSApplication::run`.
`applicationDidFinishLaunching:` sets the regular activation policy and
runs the callback, starting the closure passed to `Application::run`.

`applicationWillFinishLaunching:` sets
`NSAutoFillHeuristicControllerEnabled` to false because AppKit's autofill
heuristic controller causes slowdowns and high processor use. It leaves
an explicit user value in place.

Delegate methods that invoke stored callbacks take them out of the
state and release the mutex before calling them. This lets a callback
call back into the platform without deadlocking. Reusable callbacks go
back into the state afterward; the one-shot launch callback does not.

### Menus

Install `Menu` and `MenuItem` values from
[app_menu.rs](../../crates/ev-gui/src/platform/app_menu.rs) with
`cx.set_menus(..)`. The viewer, ev's macOS desktop app (see
[Viewer overview](../ev-view/README.md)), does this in
[main.rs](../../crates/ev-view/src/main.rs). This illustrative excerpt
assumes a `Quit` action is defined:

```rust
cx.set_menus(vec![Menu {
    name: "ev".into(),
    items: vec![MenuItem::action("Quit", Quit)],
}]);
```

`MenuItem` is either `Separator` or `Action { name, action }`.
`MacPlatform::create_menu_item` builds an `NSMenuItem` whose tag indexes
the stored actions. Its shortcut uses the earliest key binding whose
context predicate (the condition for where it applies; see
[Input](input.md)) matches a default context of `Workspace`, `Pane`, and
`Editor`, or the first binding if none matches. A menu named `"Window"`
becomes the native windows menu.

`init_app_menus` connects menu selection to `cx.dispatch_action` and
validation to `cx.is_action_available`.

### Windows

[mac/window.rs](../../crates/ev-gui/src/platform/mac/window.rs)
registers `EvGuiWindow` (`NSWindow`) and `EvGuiView` (`NSView`). The view
receives key, mouse, scroll, and `NSTextInputClient` messages. Its
`makeBackingLayer` returns the renderer's `CAMetalLayer`. Both native
objects reference the same mutex-protected `MacWindowState`.

AppKit's origin is at the bottom left; ev-gui's is at the top left.
`MacWindowState::bounds` and `convert_mouse_position` flip the y
coordinate using the screen or content height.

### The frame clock

A display link schedules work at the display's refresh cadence.
[display_link.rs](../../crates/ev-gui/src/platform/mac/display_link.rs)
wraps `CVDisplayLink`. Its CoreVideo-thread callback merges a count into
a GCD data-add source on the main queue. It coalesces refresh requests,
so `step`, the view's display-link callback, runs on the main thread.

```mermaid
sequenceDiagram
    participant CV as CVDisplayLink thread
    participant Q as GCD main queue
    participant V as EvGuiView step
    participant W as Window frame callback
    CV->>Q: Merge refresh request
    Q->>V: Run step with coalesced requests
    V->>W: Call with RequestFrameOptions
    W-->>V: Return whether more frames are wanted
    opt No more frames wanted
        V->>CV: Stop display link
    end
```

`step` passes two fields in `RequestFrameOptions`:

- `steady_refresh` reports a fixed-rate display by comparing its shortest
  and longest refresh intervals. Variable-rate displays such as
  ProMotion do not report a steady refresh rate.
- `reduced_power` is true in Low Power Mode or a serious or critical
  thermal state. The backend caches this system query and reads it at
  most once per 1 s.

The window uses these fields to decide when to present a scene; that
policy lives in [Input frames](frames.md#input-frames).

When the callback wants no more frames, `step` stops the link and marks
it paused. `frame_requester` restarts a link paused for idleness. The
backend also stops the link when the window is hidden and starts it
when the window becomes visible, through
`windowDidChangeOcclusionState:`.

Input arriving while the clock is paused runs `frame_if_idle`, which
draws immediately rather than waiting for a display-link callback.
When AppKit asks the view to redraw its layer (`displayLayer:`), the view
draws synchronously with the renderer's `presents_with_transaction` flag
set. This presents the new frame in the same Core Animation transaction
as a window change, such as resized bounds.

### Events and keyboard

`PlatformInput::from_native` in
[events.rs](../../crates/ev-gui/src/platform/mac/events.rs) converts
`NSEvent` values into key, modifier, mouse, scroll, and navigation events.
Mouse buttons 3 and 4, and swipes from some mice, become
`MouseButton::Navigate` back and forward events. The window converts a
Ctrl-click into a right click.

Certain keystrokes arrive first as a key equivalent, AppKit's
`performKeyEquivalent:` shortcut message, then again as a key-down event
if unhandled. ev-gui converts both into `KeyDown`, so `dispatch_key_event`
remembers the key equivalent and drops a matching key down to avoid
processing it twice. During IME composition it sends keys to the input
context first. See [Input](input.md) for framework dispatch and text input.

### Displays and appearance

`MacDisplay` in [display.rs](../../crates/ev-gui/src/platform/mac/display.rs)
lists screens with `CGGetActiveDisplayList`. It takes the primary display,
the one with the menu bar, from the first `NSScreen`.
`WindowAppearance::from_native` in
[window_appearance.rs](../../crates/ev-gui/src/platform/mac/window_appearance.rs)
maps native appearance names to `Light`, `Dark`, `VibrantLight`, or
`VibrantDark`, defaulting to `Light` for an unknown name.

## The test platform

Use the in-memory test platform through `TestAppContext` and
`VisualTestContext`; [Testing](testing.md) shows how.

`TestPlatform` in
[test/platform.rs](../../crates/ev-gui/src/platform/test/platform.rs)
holds the executors, a `NoopTextSystem`, one `TestDisplay`, an in-memory
clipboard and cursor, and a queue of prompts. Tests answer those prompts
with `simulate_prompt_answer`; `open_url` records the requested URL.
Its `quit` and `on_quit` methods do nothing, so `App::quit()` neither exits
nor invokes quit callbacks. `TestAppContext::quit` ends a test by running
its own cleanup hooks and calling `App::shutdown`.

`TestWindow` in
[test/window.rs](../../crates/ev-gui/src/platform/test/window.rs)
reports scale factor 2.0 and a light appearance. Its `draw` does nothing;
`TestAtlas` assigns tile and texture IDs without storing pixel data.
Drive it with `simulate_resize`, `simulate_input`, and `simulate_vsync`.
The clock stops when the frame callback wants no more frames.
`frame_requester` restarts it; `frame_clock_starts` counts restarts.

## Pitfalls and invariants

- ev-gui has only macOS and test platforms. The fallback font stack in
  [text_system.rs](../../crates/ev-gui/src/text_system.rs) names Windows,
  GNOME, and KDE fonts, but those names do not imply windowing support.
- The viewer runs only on macOS. The [Makefile](../../Makefile) enables
  its default installation only on Darwin. Linux can build the crates
  and run headless tests with `make test`; `make test-short` excludes the
  viewer crates. Calling `Application::new()` on Linux panics.
- The test platform is not a complete operating-system simulation.
  `TestPlatform::run`, `prompt_for_paths`, and `on_reopen` panic, as do
  `TestWindow::minimize`, `zoom`, and `start_window_move`.
- Read [What headless
  tests prove](testing.md#what-headless-tests-prove-and-what-they-do-not)
  for the limits of test-platform checks and the macOS-native exceptions.
- On macOS, `make view-perf` includes off-screen `render.*` cases that
  report graphics processing unit (GPU) time; see [Performance](performance.md).
