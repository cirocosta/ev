# Testing

The ev-gui user interface (UI) framework powers the viewer, ev's macOS
desktop app. Its headless tests need no Mac or window, so you can check
state changes, input dispatch, and redraws on Linux. A numeric seed controls
the random choice of which task runs next. Reusing it can help reproduce
task-ordering failures. Timers use simulated time; other time sources stay
real. Read the [ev-gui overview](README.md),
[Viewer overview](../ev-view/README.md), [Async](async.md), and
[Platform](platform.md) first.

## The pieces

| Piece | Source | Role |
| --- | --- | --- |
| `test-support` feature | [ev-gui/Cargo.toml](../../crates/ev-gui/Cargo.toml) | Compiles the test API |
| `TestPlatform`, `TestWindow` | [test/platform.rs](../../crates/ev-gui/src/platform/test/platform.rs), [test/window.rs](../../crates/ev-gui/src/platform/test/window.rs) | Replace the operating-system platform and window |
| `TestDispatcher` | [dispatcher.rs](../../crates/ev-gui/src/platform/test/dispatcher.rs) | Runs tasks on one thread, with seeded task choices and a fake clock |
| `#[ev_gui::test]` | [ev-gui-macros/src/test.rs](../../crates/ev-gui-macros/src/test.rs) | Builds contexts, runs seeds, and tears down |
| `TestAppContext` | [test_context.rs](../../crates/ev-gui/src/app/test_context.rs) | Provides an `App` you drive from the test |
| `VisualTestContext` | [test_context.rs](../../crates/ev-gui/src/app/test_context.rs) | Binds a test context to one window for drawing, input, and frames |

## Turning it on

The viewer enables the feature in its
[ev-view/Cargo.toml](../../crates/ev-view/Cargo.toml) dev-dependencies:

```toml
[dev-dependencies]
ev-gui = { workspace = true, features = ["test-support"] }
```

`test-support` enables `rand` and code gated on
`#[cfg(any(test, feature = "test-support"))]`: test contexts, clock controls,
`BackgroundExecutor::block_test`, and `debug_selector` bounds.

After the outermost update closure finishes, ev-gui flushes queued work
(effects), such as notifications and deferred closures. With `test-support`,
that flush also draws dirty windows (windows marked for redraw) before the
update returns. See [App and entities](app-and-entities.md) for effect timing,
[From notify to a dirty window](frames.md#from-notify-to-a-dirty-window)
for how `cx.notify()` schedules redraws, and
[app.rs](../../crates/ev-gui/src/app.rs) for the test-only draw.

Run commands from the repository root after installing the
[build prerequisites](../../README.md#build-and-install). For example:

```sh
cargo test -p ev-gui -- --nocapture
cargo test -p ev-view the_idle_check_sees_animations_and_timers -- --nocapture
```

## The #[ev_gui::test] macro

The macro takes no arguments. It wraps your function in a plain `#[test]`
that calls `run_test` in
[ev-gui/src/test.rs](../../crates/ev-gui/src/test.rs). For each seed, it builds
a `TestDispatcher` from `StdRng::seed_from_u64(seed)` and the requested
contexts. After the body returns, it runs until parked (no runnable tasks),
calls each context's `quit()`, and runs until parked again.

Use `&mut TestAppContext` for every parameter, synchronous or async. Each
gets its own context over the shared dispatcher. Other parameter types
fail to compile with "invalid function signature". An `async fn` test runs
through `executor.block_test(...)`.

By default, a test runs once with seed 0. `SEED=5 ITERATIONS=100` runs seeds
5 through 104. When `ITERATIONS` exceeds 1, the runner prints `seed = N`
before each iteration and `failing seed: N` on a panic. Replay one seed
with `SEED=N`, replacing `N` with the reported number:

```sh
SEED=5 ITERATIONS=100 cargo test -p ev-gui -- --nocapture
```

## The deterministic dispatcher

`TestDispatcher` implements `PlatformDispatcher`, the interface executors
use to schedule tasks and timers ([Async](async.md)), without worker
threads.
Foreground and background tasks enter queues. Each `tick()` uses the seeded
random-number generator to select a runnable task and runs it on the test
thread. Timers wait in due-time order on a fake clock that starts at zero;
`now()` returns the dispatcher's start instant plus fake elapsed time.

```mermaid
flowchart TD
    A["tick"] -->|check fake time| B["Move due timers into the background queue"]
    B -->|inspect queues| C{"Any runnable tasks?"}
    C -->|no| D["Return false: parked"]
    C -->|yes| E["Seeded choice of foreground or background task"]
    E -->|dispatch| F["Run on the test thread"]
```

Use these controls on `cx.executor()`; `run_until_parked()` also exists on
both test contexts:

- `run_until_parked()` ticks until nothing is runnable. It does not advance
  time, so future timers stay pending.
- `advance_clock(duration)` runs until parked, visits every timer deadline
  within the duration, runs until parked at each, and leaves the clock at
  the target time.
- `tick()` runs one task, or returns `false` when nothing is runnable.

Blocking calls behave differently under `TestDispatcher`.
`block_with_timeout` uses a random budget of 0 to 1000 ticks for a nonzero
timeout, not a wall-clock deadline. It ticks only background tasks and
returns `Err` if the future remains pending when the budget runs out.
A zero timeout or a dispatcher other than `TestDispatcher` returns `Err`
without polling; see [executor.rs](../../crates/ev-gui/src/executor.rs).

When a pending future has no eligible task or wakeup, `block_test` and
`block_with_timeout` advance to the next timer unless the tick budget has
run out. With no timer, they panic with "parked with nothing left to run",
plus any `set_waiting_hint` text.

A seed replays dispatcher choices when the same tasks become runnable in
the same order. Real time, external work, and other nondeterministic inputs
can still change the outcome.

## TestAppContext

`TestAppContext::build(dispatcher)` wires `TestPlatform` to `NoopTextSystem`,
the fake text backend. The macro normally builds it for you.
`TestAppContext::single()` creates a seed-0 context for a plain `#[test]`:
it runs once, ignores `SEED` and `ITERATIONS`, and gets no macro teardown.

The context implements `AppContext`, so you can create entities with
`cx.new(...)`, update them with `entity.update(cx, ...)`, and read them with
`read_with`. Its test-specific helpers include:

- `update(|cx: &mut App| ...)` and `read(...)` provide the app; `set_global`
  installs a global value.
- `add_window_view(|window, cx| view)` opens a 1920 x 1080 px window at
  origin (0, 0), matching the test display in
  [display.rs](../../crates/ev-gui/src/platform/test/display.rs). It returns
  `(Entity<V>, &mut VisualTestContext)`; shadow `cx` with the second value.
  `add_window` returns a `WindowHandle<V>`, and `add_empty_window()` returns
  a context over an empty root.
- `write_to_clipboard`, `read_from_clipboard`, `simulate_prompt_answer`,
  `has_pending_prompt`, `opened_url`, and `simulate_window_resize` drive
  platform fakes.

## VisualTestContext

A `VisualTestContext` dereferences to a `TestAppContext` and binds it to one
window. `cx.update(|window, cx| ...)` provides `&mut Window` and `&mut App`.

- Input: `simulate_keystrokes("cmd-c escape")` sends space-separated
  keystrokes through the keymap; `simulate_input("text")` types text.
  Mouse helpers include `simulate_click(point, modifiers)`,
  `simulate_mouse_move`, `simulate_mouse_down`, and `simulate_mouse_up`.
  Use `simulate_modifiers_change` for modifiers and `simulate_event(event)`
  for any `InputEvent`, such as `ScrollWheelEvent`.
  `dispatch_action(action)` targets the focused node. Each helper runs until
  parked afterward.
- Window: `simulate_resize` changes the size; `deactivate_window` removes
  active status.
- Drawing: `cx.update(|window, cx| window.draw(cx).clear())` draws a frame.
  `draw(origin, space, closure)` lays out, prepaints, and paints a single
  element outside a view (the element phases in [Elements](elements.md)),
  then refreshes the window.
- Geometry: `debug_bounds("name")` returns the last frame's bounds for an
  element tagged `.debug_selector(|| "name".into())`. The viewer uses these
  bounds to locate rows and buttons.
- View reuse: `cx.update(|_, cx| cx.view_renders(entity_id))` counts view
  renders. `App::view_renders` exists under `cfg(test)` or `test-support`.

`cx.redraw()` refreshes the window and draws every view again, including
cached views ([View caching](frames.md#view-caching)). Debug bounds survive
caching: `Window::reuse_paint` in
[src/window.rs](../../crates/ev-gui/src/window.rs) copies the view's recorded
bounds into the next frame, so `debug_bounds` needs no redraw first.

`TestWindow` models a display link, the operating-system callback that
requests frames ([The frame clock](frames.md#the-frame-clock)). Its
`FrameClock` stops when the frame callback wants no more frames and
restarts when the window asks again. `simulate_vsync()` simulates vertical
synchronization: it runs one frame callback if the clock runs and returns
whether it did. `frame_clock_starts()` counts how many times the clock
restarted after it stopped for lack of work. These model clock behavior,
not actual refresh timing;
[input_frames.rs](../../crates/ev-gui/src/window/input_frames.rs) uses both.

Draw a frame before mouse input: hit testing uses the last drawn frame's
hitboxes ([Hitboxes and hit testing](frames.md#hitboxes-and-hit-testing)).
`simulate_event` and the mouse and modifier helpers enter through
`TestWindow::simulate_input`, the platform input callback.

`simulate_events(events)` skips that callback and dispatches a burst of
`PlatformInput` values directly to `Window::dispatch_event` in one update,
before deferred effects or repaint. Use it to model macOS delivering
several scroll-wheel events before the next repaint. `simulate_events_with`
also calls a closure after each event so you can inspect state between them.

Keystrokes take a separate path. `simulate_keystrokes` and `simulate_input`
call `Window::dispatch_keystroke`, which sends `KeyDown` directly to
`Window::dispatch_event`. An unhandled keystroke with a character goes to
the focused input handler, standing in for the input method editor (IME).
Focus, key contexts, and dispatch phases from [Input](input.md) still apply.

## A real example: the idle check

The viewer's idle check in
[idle.rs](../../crates/ev-view/src/root/idle.rs) asserts that a window with
nothing running draws no frames and requests no animation. Unnecessary
timer notifications or animations would keep redrawing and drain the battery.
The helper excerpt uses frame and animation counters from
[perf.rs](../../crates/ev-view-ui/src/perf.rs):

```rust
fn idle(cx: &mut VisualTestContext) -> Counters {
    let before = perf::counters();
    cx.update(|window, cx| window.draw(cx).clear());
    let animated = perf::counters().animated - before.animated;
    let before = perf::counters();
    for _ in 0..IDLE_FRAMES {
        cx.executor().advance_clock(Duration::from_millis(16));
        cx.run_until_parked();
        // a key event draws the window first if it is dirty.
        cx.simulate_modifiers_change(Modifiers::default());
    }
    let after = perf::counters();
    Counters {
        frames: after.frames - before.frames,
        animated: animated + after.animated - before.animated,
    }
}
```

`IDLE_FRAMES` is 180 (`3 * 60`), about 3 s of 60 Hz frames; the loop
advances fake time 16 ms per frame, 2.88 s in all. The initial draw catches
animation requests; the loop catches timer-driven redraws. Each iteration
also sends a modifiers-changed key event, which draws a dirty window
before dispatch so its frame is counted, as a display link would.

The test `the_idle_check_sees_animations_and_timers` verifies the check
itself. Its `Busy` view either repeats an animation or holds a task that
notifies every 100 ms. The excerpt shows its opening and a later assertion:

```rust
#[ev_gui::test]
fn the_idle_check_sees_animations_and_timers(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| Busy {
        animate: true,
        _timer: None,
    });
    assert!(idle(cx).animated > 0, "an animation that runs always");
    // ...
    let frames = idle(cx).frames;
    assert!(
        (25..=35).contains(&frames),
        "a timer notifying 10 times a second for 3 s drew {frames} frames"
    );
}
```

The timer fires on the fake clock that `advance_clock` moves. Each
`notify` makes the window dirty, so the test-only effect-flush draw counts
a frame. This check detects unwanted redraws; it does not measure their
cost. Viewer animations go through `perf::animate` so the animation counter
can see them, and `animations_are_counted` enforces that routing.

## What headless tests prove, and what they do not

A headless pass establishes only the behavior its assertions cover.

| Area | Test-platform behavior | Limit |
| --- | --- | --- |
| Text | `NoopTextSystem` measures each character at 0.6 em, or 1.2 em for a UTF-16 surrogate pair, without font files or rasterized glyphs | Wrapping and widths use fake metrics, not real font layout |
| Graphics processing unit (GPU) | `TestWindow::draw` ignores the scene; `TestAtlas`, the stand-in for the texture atlas that caches glyph and image tiles ([Rendering](rendering.md)), stores tile metadata, not pixel data | No proof that Metal (Apple's GPU application programming interface) renders the scene correctly |
| Frames | Draws at effect flush or through `simulate_vsync` | No real display link, refresh rate, or frame timing |
| Time | Timers use fake time; `Instant::now()` stays real | `with_animation` progress does not follow `advance_clock` |
| Operating system | Fake clipboard, prompts, and `open_url`; `prompt_for_paths` is `unimplemented!()` | No native menus, IME, or permission checks |

The fake text metrics come from `NoopTextSystem` in
[src/platform.rs](../../crates/ev-gui/src/platform.rs); animation time comes
from [animation.rs](../../crates/ev-gui/src/elements/animation.rs). Headless
tests can check state transitions, dispatch, focus, layout arithmetic on fake
text, invalidation, and frame counts. They do not establish real font
metrics, frame cost, or what a user sees on screen.

On a Mac, `cargo test -p ev-gui` also runs unit tests in `platform/mac` and
`text_system` against CoreText, the macOS text engine, and Metal
(`MacTextSystem`, `MetalAtlas`).
Linux skips these tests. Examples live in
[text_system.rs](../../crates/ev-gui/src/platform/mac/text_system.rs),
[wrap_points.rs](../../crates/ev-gui/src/text_system/wrap_points.rs), and
[metal_atlas.rs](../../crates/ev-gui/src/platform/mac/metal_atlas.rs). The
atlas tests return early if no Metal device is available. Use
[Performance](performance.md) for real font and rendering measurements.

## Pitfalls and invariants

- `run_until_parked()` alone never advances time; use `advance_clock`.
- `App::quit()` does nothing on the test platform. The harness uses
  `TestAppContext::quit()`, which runs its cleanup hooks and `App::shutdown`;
  teardown does not prove that an application quit action works.
- Contexts returned by `add_window_view` stay allocated until
  `TestAppContext::quit()` frees them.
