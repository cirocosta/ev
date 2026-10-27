# Platform

This page describes the seam between ev-gui and the operating system:
the `Platform` and `PlatformWindow` traits, the smaller traits around
them, how a backend is chosen at build and run time, how the macOS
backend implements each piece on AppKit, and how the test platform
stands in for it. It ends with what being macOS-only means for building
and testing on Linux.

Everything above the seam (`App`, `Window`, elements, the scene) is
platform-neutral; everything below talks to one OS. Because the seam is
a set of object-safe traits, the same app code runs against real
windows or against a fake that records what it was asked to do.

## The seam

```mermaid
flowchart TD
    App["App"] --> P["dyn Platform"]
    Win["Window"] --> PW["dyn PlatformWindow"]
    P --> MP["MacPlatform"]
    P --> TP["TestPlatform"]
    PW --> MW["MacWindow"]
    PW --> TW["TestWindow"]
    P --> D["PlatformDispatcher"]
    P --> T["PlatformTextSystem"]
    PW --> A["PlatformAtlas"]
    P --> DS["PlatformDisplay"]
```

All of these are declared in
[platform.rs](../../crates/ev-gui/src/platform.rs). `Platform`,
`PlatformWindow`, `PlatformTextSystem` and `PlatformAtlas` are
`pub(crate)`: you use them through `App` and `Window`, not directly.

## Choosing a backend

The choice is made by `cfg` gates, then by which constructor runs:

- `mod mac` compiles only with `#[cfg(target_os = "macos")]`;
  `mod test` only with `#[cfg(any(test, feature = "test-support"))]`.
- `current_platform(headless)` returns `MacPlatform::new(headless)` on
  macOS. On any other OS it panics with "nanogpui runs only on macOS;
  use the test platform elsewhere" (nanogpui was the fork's name).
- `Application::new()` and `Application::headless()` in
  [app.rs](../../crates/ev-gui/src/app.rs) call `current_platform`.
  Headless mode still uses `MacPlatform`; its `run` calls the launch
  callback at once and spins `CFRunLoopRun`.
- Tests never call `current_platform`. `TestAppContext::build` in
  [test_context.rs](../../crates/ev-gui/src/app/test_context.rs)
  constructs `TestPlatform::new(..)` directly, so `#[gpui::test]`
  tests run on any OS.

The macOS dependencies (cocoa, metal, core-text, font-kit, ...) are
under `[target.'cfg(target_os = "macos")'.dependencies]` in
[Cargo.toml](../../crates/ev-gui/Cargo.toml), and
[build.rs](../../crates/ev-gui/build.rs) does nothing off macOS. On
macOS it generates the GCD bindings from
[dispatch.h](../../crates/ev-gui/src/platform/mac/dispatch.h) with
bindgen, `scene.h` with cbindgen, and the shaders (see
[rendering.md](rendering.md)).

## The `Platform` trait

`Platform` is the application-wide half. A backend implements:

| Area | Methods |
| --- | --- |
| Core services | `background_executor`, `foreground_executor`, `text_system` |
| Lifecycle | `run`, `quit`, `restart`, `activate`, `hide`, `hide_other_apps`, `unhide_other_apps`, `on_quit`, `on_reopen` |
| Windows and screens | `open_window`, `active_window`, `window_stack`, `displays`, `primary_display`, `window_appearance` |
| URLs and files | `open_url`, `on_open_urls`, `register_url_scheme`, `prompt_for_paths`, `prompt_for_new_path`, `can_select_mixed_files_and_dirs`, `reveal_path`, `open_with_system` |
| Menus | `set_menus`, `get_menus`, `set_dock_menu`, `add_recent_document`, `on_app_menu_action`, `on_will_open_app_menu`, `on_validate_app_menu_command` |
| System services | `set_cursor_style`, `should_auto_hide_scrollbars`, clipboard read/write, credentials read/write/delete, `app_path`, `path_for_auxiliary_executable` |
| Keyboard | `keyboard_layout`, `keyboard_mapper`, `on_keyboard_layout_change` |

A few methods have defaults (`window_stack`, `get_menus`,
`perform_dock_menu_action`, `add_recent_document`, `update_jump_list`,
`compositor_name`). Callbacks are registered once, by the `App`, and
the platform calls them later from the main thread.

## The `PlatformWindow` trait

`Window::new` in [window.rs](../../crates/ev-gui/src/window.rs) asks
the platform for a `Box<dyn PlatformWindow>` with `open_window`, then
registers its callbacks on it. A backend window provides:

- **State queries:** `bounds`, `window_bounds`, `content_size`,
  `scale_factor`, `appearance`, `display`, `mouse_position`,
  `modifiers`, `capslock`, `is_active`, `is_hovered`, `is_fullscreen`.
- **Commands:** `resize`, `set_title`, `activate`, `minimize`, `zoom`,
  `toggle_fullscreen`, `set_background_appearance`, `prompt`.
- **Text input:** `set_input_handler` / `take_input_handler` (the IME
  bridge, see [input.md](input.md)) and `update_ime_position`.
- **Event callbacks:** `on_input`, `on_active_status_change`,
  `on_hover_status_change`, `on_resize`, `on_moved`,
  `on_should_close`, `on_close`, `on_appearance_changed`,
  `on_hit_test_window_control`.
- **Frames:** `on_request_frame`, `frame_requester`, `draw(scene)`,
  `draw_offscreen`, `completed_frame`, `sprite_atlas`, `gpu_specs`.

The frame contract is the important one. The callback given to
`on_request_frame` runs when the display is ready for a frame. It
receives `RequestFrameOptions` (`require_presentation`, `force_render`,
`steady_refresh`) and returns whether it wants another frame. A backend
may stop its clock when the answer is no; the closure returned by
`frame_requester` starts it again, and the window's invalidator (the
`WindowInvalidator` that tracks dirty state; see
[frames.md](frames.md#from-notify-to-a-dirty-window)) calls it when
something becomes dirty. [frames.md](frames.md) covers the `Window` side.

The trait also has methods with empty defaults: macOS window tabs
(`tabbed_windows`, `merge_all_windows`, ...) and a block commented
"Linux specific methods" (`request_decorations`, `start_window_move`,
...), left from upstream gpui's Linux backends.

## Other platform traits

See [async.md](async.md), [text.md](text.md) and
[rendering.md](rendering.md) for the details of each.

| Trait | macOS | Test |
| --- | --- | --- |
| `PlatformDispatcher` | `MacDispatcher`: GCD `dispatch_async_f` on the high-priority global queue or the main queue, `dispatch_after_f` for timers | `TestDispatcher`, a seeded deterministic scheduler |
| `PlatformTextSystem` | `MacTextSystem` (CoreText, font-kit) | `NoopTextSystem` |
| `PlatformAtlas` | `MetalAtlas`, shared by all windows | `TestAtlas` |
| `PlatformDisplay` | `MacDisplay`, a `CGDirectDisplayID` | `TestDisplay`, 1920x1080 |
| `PlatformKeyboardLayout`, `PlatformKeyboardMapper` | `MacKeyboardLayout`, `MacKeyboardMapper` | `TestKeyboardLayout`, `DummyKeyboardMapper` |

## The macOS backend

The code in [platform/mac](../../crates/ev-gui/src/platform/mac) uses
the `cocoa` and `objc` crates. Objective-C classes are declared at load
time (`ClassDecl` in `#[ctor]` functions); their methods are
`extern "C"` functions that find the Rust state through an ivar.

### Application

[mac/platform.rs](../../crates/ev-gui/src/platform/mac/platform.rs)
registers `GPUIApplication` (an `NSApplication` subclass) and
`GPUIApplicationDelegate`, whose methods handle launch, reopen,
termination, open URLs, menu items, menu validation, the dock menu and
keyboard layout changes. `MacPlatformState` (behind a `Mutex`) holds
the executors, text system, pasteboard, callbacks and the renderer
`Context` shared by every window.

`run` stores the launch callback, installs the delegate and calls
`NSApplication::run`. `applicationDidFinishLaunching:` sets the regular
activation policy, subscribes to keyboard selection changes and calls
the callback, which is where your `Application::run` closure starts.
`applicationWillFinishLaunching:` also turns off AppKit's
`NSAutoFillHeuristicControllerEnabled` default, which the code notes
causes slowdown and high CPU use.

Every delegate method follows one discipline: take the callback out of
the state, drop the lock, call it, put it back. The callback usually
calls back into the platform, and holding the lock would deadlock.

### Menus

You describe menus with the types in
[app_menu.rs](../../crates/ev-gui/src/platform/app_menu.rs) and install
them with `cx.set_menus(..)`, as the viewer does in
[main.rs](../../crates/ev-view/src/main.rs):

```rust
// illustrative
cx.set_menus(vec![Menu {
    name: "ev".into(),
    items: vec![MenuItem::action("Quit", Quit)],
}]);
```

`MenuItem` is `Separator`, `Action { name, action, os_action }`,
`Submenu(Menu)` or `SystemMenu(OsMenu)`. `MacPlatform::create_menu_item`
builds an `NSMenuItem` per item and stores the action at the index
given by the item's tag. For the shortcut it picks one binding: the
first (earliest) binding for the action whose context predicate matches a
default context holding `Workspace`, `Pane` and `Editor`, or the first
binding if none matches. The menu shows it only if that binding is a
single keystroke; a chord gets no shortcut. An
`OsAction` (cut, copy, paste, select all) maps to the standard
selector, so system panels such as the save dialog get the usual key
commands. A menu named "Window" becomes the windows menu.

`init_app_menus` wires the callbacks: choosing an item dispatches its
action (`cx.dispatch_action`), validation asks
`cx.is_action_available`, and opening a menu clears pending keystrokes.

### Windows

[mac/window.rs](../../crates/ev-gui/src/platform/mac/window.rs)
registers `GPUIWindow` (`NSWindow`), `GPUIPanel` (`NSPanel`, used for
`WindowKind::PopUp`) and `GPUIView` (`NSView`). The view receives
key, mouse, scroll and `NSTextInputClient` messages, and its
`makeBackingLayer` returns the renderer's `CAMetalLayer`. The state is
an `Arc<Mutex<MacWindowState>>` stored on both objects.

AppKit's origin is the bottom left; ev-gui's is the top left.
`MacWindowState::bounds` and `convert_mouse_position` flip y using the
screen or content height.

### The frame clock

```mermaid
sequenceDiagram
    participant CV as "CVDisplayLink thread"
    participant Q as "GCD main queue"
    participant V as "GPUIView step"
    participant W as "Window frame callback"
    CV->>Q: dispatch_source_merge_data
    Q->>V: step (coalesced)
    V->>W: callback(RequestFrameOptions)
    W-->>V: wants another frame?
    V->>CV: stop link when no
```

[display_link.rs](../../crates/ev-gui/src/platform/mac/display_link.rs)
wraps a `CVDisplayLink`. Its callback runs on a CoreVideo thread and
only merges a count into a GCD data-add source on the main queue, so
the real work, `step`, runs on the main thread and missed refreshes
coalesce into one call. `step` passes `steady_refresh` (true when the
screen's shortest and longest refresh intervals match, so not
ProMotion), and stops the link and marks it paused when the window
wants no more frames. `frame_requester` starts it again.

The link runs only while the window is visible
(`windowDidChangeOcclusionState:`). Input that arrives while it is
paused draws a frame at once (`frame_if_idle`) rather than a refresh
later. `displayLayer:`, AppKit asking for content as on a bounds
change, draws synchronously with `presents_with_transaction` on.

### Events and keyboard

`PlatformInput::from_native` in
[events.rs](../../crates/ev-gui/src/platform/mac/events.rs) converts an
`NSEvent` into key, modifier, mouse, scroll and navigation events
(mouse buttons 3 and 4, and swipes from some mice, become
`MouseButton::Navigate` back and forward). The window
turns control-click into a right click. Key events have a careful path
in `dispatch_key_event`: macOS sends a key equivalent and then the same
key down, so the second is dropped; while IME text is being composed
the key goes to the input context first. See [input.md](input.md).

[keyboard.rs](../../crates/ev-gui/src/platform/mac/keyboard.rs) names
the layout via Text Input Sources and holds key equivalent tables for
layouts where some ASCII keys need Option, so shortcuts stay reachable.
The mapper is rebuilt when the layout changes.

### Displays and appearance

[display.rs](../../crates/ev-gui/src/platform/mac/display.rs) lists
screens with `CGGetActiveDisplayList`; the primary display is the first
`NSScreen`, the one with the menu bar. `WindowAppearance::from_native`
([window_appearance.rs](../../crates/ev-gui/src/platform/mac/window_appearance.rs))
maps `NSAppearance` names to `Light`, `Dark`, `VibrantLight` or
`VibrantDark`, defaulting to `Light`.

## The test platform

[platform/test](../../crates/ev-gui/src/platform/test) implements the
same traits in memory; [testing.md](testing.md) shows how to use it
through `TestAppContext` and `VisualTestContext`.

- `TestPlatform` holds the executors, a `NoopTextSystem`, one
  `TestDisplay`, an in-memory clipboard and cursor, and queues of
  prompts that a test answers with `simulate_prompt_answer` or
  `simulate_new_path_selection`. `open_url` records the URL.
  Credentials are no-ops. Several methods (`run`, `hide`,
  `prompt_for_paths`, `reveal_path`, `open_with_system`, ...) are
  `unimplemented!()` and panic if app code reaches them in a test.
- `TestWindow` reports scale factor 2.0 and a light appearance, `draw`
  does nothing, and its atlas only hands out ids. Tests drive it with
  `simulate_resize`, `simulate_input` and `simulate_vsync`, which models
  the macOS display link: it runs the frame callback while the clock
  runs and stops it when the callback wants no more frames;
  `frame_requester` restarts it and `frame_clock_starts` counts that.

## Living with macOS only

Upstream gpui also has Linux and Windows backends; ev-gui keeps only
macOS and the test platform. Traces remain: the "Linux specific"
methods, `cfg_attr(target_os = "linux", ..)` attributes, and Windows
and GNOME fonts in the fallback stack. In practice:

- The viewer runs only on macOS. The [Makefile](../../Makefile) says
  "the viewer runs on macOS only; Linux is the server", installs the
  viewer only on Darwin, and `make build` skips it.
- ev-gui and the viewer crates still compile on Linux, and
  `cargo test --workspace` (`make test`) runs their tests there on the
  test platform. `make test-short` excludes the viewer crates.
- On Linux, anything that reaches `current_platform`, including
  `Application::new()` and the free function `background_executor()`,
  panics. Opening an `ev-view` window there fails the same way.
- Text in tests is measured by `NoopTextSystem`, on every OS, so tests
  cannot catch font-specific layout. `TestWindow::draw` does nothing, so
  tests check the `Scene` but not the Metal renderer; `ev-view perf`
  measures that on a Mac.
