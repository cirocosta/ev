# Testing with ev-gui

You will learn how ev-gui runs UI code headlessly and deterministically: the
`test-support` feature, the test platform and its seeded dispatcher, the
`#[gpui::test]` macro, `TestAppContext` and `VisualTestContext`, simulated
input and frames, and leak detection. The last sections show a real ev-view
test and spell out what a headless pass does and does not prove. The
executor model this builds on is in [async.md](async.md); the platform
traits are in [platform.md](platform.md).

## The pieces

| Piece | Where | Role |
| --- | --- | --- |
| `test-support` feature | [Cargo.toml](../../crates/ev-gui/Cargo.toml) | compiles the test-only API |
| `TestPlatform`, `TestWindow` | [platform/test](../../crates/ev-gui/src/platform/test/platform.rs) | a platform with no OS behind it |
| `TestDispatcher` | [dispatcher.rs](../../crates/ev-gui/src/platform/test/dispatcher.rs) | one thread, seeded task order, fake clock |
| `#[gpui::test]` | [test.rs](../../crates/ev-gui-macros/src/test.rs) | builds contexts, runs seeds, tears down |
| `TestAppContext` | [test_context.rs](../../crates/ev-gui/src/app/test_context.rs) | an `App` you drive from the test |
| `VisualTestContext` | same file | one window: draw, input, vsync |

## Turning it on

Viewer crates enable the feature only for their tests:

```toml
# from crates/ev-view/Cargo.toml
[dev-dependencies]
# a headless window for the idle and breathing checks
gpui = { workspace = true, features = ["test-support"] }
```

`test-support` turns on `leak-detection`, `rand` and the test features of
the vendored helper crates. Code gated on `#[cfg(any(test, feature =
"test-support"))]` includes `TestAppContext`, `BackgroundExecutor::block_test`
and the clock controls, `debug_selector` bounds, and one behavior change: at
the end of every effect flush, the app draws each window whose invalidator
is dirty ([app.rs](../../crates/ev-gui/src/app.rs)). That is why a test sees
the result of `cx.notify()` as soon as its update returns.

## The #[gpui::test] macro

The macro wraps your function in a plain `#[test]` that calls
`gpui::run_test` ([test.rs](../../crates/ev-gui/src/test.rs)). For each
seed it builds a `TestDispatcher` from `StdRng::seed_from_u64(seed)`, makes
the contexts your parameters ask for, runs the body, then tears down: run
until parked, forbid parking, `quit()`, run until parked again.

Parameters it understands:

| Parameter | Sync test | Async test |
| --- | --- | --- |
| `&mut TestAppContext` (one per parameter, sharing one dispatcher) | yes | yes |
| `&mut App` | yes | no |
| `StdRng` seeded with the run's seed | yes | yes |
| `BackgroundExecutor` | no | yes |

An `async fn` test runs through `executor.block_test(...)`. Arguments:
`seed = N`, `seeds(a, b)`, `iterations = N` (seeds `0..N`),
`retries = N`, and `on_failure = "path::to::fn"`. The `SEED` and
`ITERATIONS` environment variables override them, and a run of several
seeds prints `failing seed: N` so you can replay one exactly. Several
`TestAppContext` parameters model several clients, as Zed's collaboration
tests do; ev-view uses one.

## The deterministic dispatcher

`TestDispatcher` implements `PlatformDispatcher` without threads. Spawned
foreground and background tasks go into queues; `tick()` picks one at random
from the seeded RNG and runs it on the test thread. Timers from
`dispatch_after` wait in a list sorted by due time on a fake clock that
starts at zero, and `now()` returns start time plus fake time.

```mermaid
flowchart TD
    A["tick"] --> B["move timers due at fake time into the background queue"]
    B --> C{"any runnable?"}
    C -->|no| D["return false: parked"]
    C -->|yes| E["seeded choice: a foreground or a background task"]
    E --> F["run it on the test thread"]
```

The controls you use, on `cx.executor()` or the contexts:

- `run_until_parked()` ticks until nothing is runnable. It does not move the
  clock, so pending timers stay pending.
- `advance_clock(duration)` runs until parked, fires every timer due within
  `duration` in order (running until parked after each), and leaves the
  clock at the target time.
- `tick()` runs one task; `simulate_random_delay()` yields a seeded number
  of times; `deprioritize(label)` runs labeled tasks last; `rng()` returns
  the seeded RNG.
- While an async test or `block` waits on a future and nothing can run,
  the executor jumps the clock to the next timer, but only while parking is
  forbidden (the default). With no timer left it panics with "parked with
  nothing left to run", plus the `set_waiting_hint` text. `allow_parking()`
  makes it park the thread instead, so a test can wait for work outside
  ev-gui, such as real disk I/O; ev-view never needs it.

Because one RNG orders every task, an interleaving bug that a seed exposes
recurs on every run of that seed.

## TestAppContext

`TestAppContext::build(dispatcher, name)` wires a `TestPlatform`, a
`FakeHttpClient` that answers 404, and a `TextSystem` over `NoopTextSystem`.
You mostly get it from the macro. It implements `AppContext`, so
`cx.new(...)`, `entity.update(cx, ...)` and `read_with` work as in app code.

- `update(|cx: &mut App| ...)` and `read(...)` give the `App`; globals have
  `set_global`, `update_global`, `read_global`, `has_global`.
- `add_window_view(|window, cx| view)` opens a window the size of the test
  display and returns `(Entity<V>, &mut VisualTestContext)`; shadow `cx`
  with the second value. `add_window` returns a `WindowHandle<V>`;
  `add_empty_window()` returns a context over an empty root.
- `spawn`, `to_async()`, `run_until_parked()`, `executor()`.
- Platform fakes: `write_to_clipboard`, `read_from_clipboard`,
  `simulate_prompt_answer`, `has_pending_prompt`, `opened_url`,
  `simulate_new_path_selection`, `simulate_window_resize`.
- Observation helpers: `cx.notifications(&entity)` and
  `cx.events(&entity)` return streams; `entity.next_notification(cx)`,
  `entity.next_event(cx)` and `entity.condition(cx, predicate)` are futures
  for async tests.

## VisualTestContext

A `VisualTestContext` is a `TestAppContext` (through `Deref`) bound to one
window. `cx.update(|window, cx| ...)` gives you `&mut Window` and
`&mut App`.

- Input: `simulate_keystrokes("cmd-c escape")` (space-separated keystrokes
  through the keymap), `simulate_input("text")`, `simulate_click(point,
  modifiers)`, `simulate_mouse_move`, `simulate_mouse_down`,
  `simulate_mouse_up`, `simulate_modifiers_change`, and
  `simulate_event(event)` for any `InputEvent`, such as a
  `ScrollWheelEvent`. `dispatch_action(action)` sends an action to the
  focused node. Each runs until parked afterwards.
- Window: `simulate_resize`, `deactivate_window`, `simulate_close`,
  `window_title`.
- Drawing: `cx.update(|window, cx| window.draw(cx).clear())` draws one
  frame now. `draw(origin, space, |window, cx| element)` lays out, prepaints
  and paints a single element outside any view, then refreshes the window.
- Geometry: `debug_bounds("name")` returns the last frame's bounds of the
  element tagged `.debug_selector(|| "name".into())`, which ev-view uses to
  find rows and buttons to click.
- Frame clock: `TestWindow` models the macOS display link with a
  `FrameClock` that stops when the frame callback wants no more frames and
  starts when the window asks again. `simulate_vsync()` runs one frame if
  the clock runs and returns whether it did; `frame_clock_starts()` counts
  restarts, each a risk of a missed refresh slot
  ([tooltip_tests.rs](../../crates/ev-gui/src/window/tooltip_tests.rs) uses
  both).

Mouse events need a drawn frame first, because hit testing uses the last
frame's hitboxes. `simulate_event` and the mouse and modifier helpers enter
through the window's platform input callback (`TestWindow::simulate_input`).
Keystrokes skip it: `simulate_keystrokes` and `simulate_input` call
`Window::dispatch_keystroke`, which sends a `KeyDown` straight to
`Window::dispatch_event`; an unhandled keystroke with a character goes to
the focused input handler, standing in for the IME. Focus, key contexts
and dispatch phases from [input.md](input.md) all apply.

## Leak detection

With `leak-detection` on, every strong entity handle records a `HandleId`
in a `LeakDetector` ([entity_map.rs](../../crates/ev-gui/src/app/entity_map.rs)).
`weak.assert_released()` on a `WeakEntity` or `AnyWeakEntity` panics if any
strong handle to that entity is alive, printing one line per leaked
handle. Set `LEAK_BACKTRACE=1` to record a backtrace when each handle is
created and print where the leaked ones came from. It is opt-in per test;
nothing checks for leaks automatically at teardown.

## A real example: the idle check

[idle.rs](../../crates/ev-view/src/root/idle.rs) asserts that a window with
nothing running draws no frames. Its helper advances simulated time and
reads ev-view's frame counters from
[perf.rs](../../crates/ev-view-ui/src/perf.rs):

```rust
// from crates/ev-view/src/root/idle.rs
fn idle(cx: &mut VisualTestContext) -> Counters {
    // a frame of its own: an animation that runs always counts here.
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

`IDLE_FRAMES` is 180, three seconds at 16 ms. The test of the check itself
proves it can fail, once for an animation and once for a timer:

```rust
// from crates/ev-view/src/root/idle.rs
#[gpui::test]
fn the_idle_check_sees_animations_and_timers(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| Busy {
        animate: true,
        _timer: None,
    });
    assert!(idle(cx).animated > 0, "an animation that runs always");
    let (_, cx) = cx.add_window_view(|_, cx| Busy {
        animate: false,
        _timer: Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        })),
    });
    let frames = idle(cx).frames;
    assert!(
        (25..=35).contains(&frames),
        "a timer notifying 10 times a second for 3 s drew {frames} frames"
    );
}
```

The timer fires on the fake clock that `advance_clock` moves, and each
`notify` makes the window dirty, so the effect-flush draw counts a frame.
Nothing sleeps; the test is deterministic for a given seed. ev-gui's own
tests use the lower-level `draw` plus `simulate_event`, as in
`test_reset_after_paint_before_scroll` in
[list.rs](../../crates/ev-gui/src/elements/list.rs), which draws a
`ListState`, resets it, and checks that a `ScrollWheelEvent` arriving before
the next paint leaves the scroll top at row 0.

The viewer crates hold hundreds of `#[gpui::test]` functions; most follow
the pattern above: `add_window_view`, update entities, draw, simulate input,
assert on entity state, the clipboard, or `debug_bounds`.

## What headless tests prove, and what they do not

The test platform is a model, not macOS.

| Area | In tests | Consequence |
| --- | --- | --- |
| Text | `NoopTextSystem`: every glyph 0.6 em wide (1.2 for UTF-16 pairs), no font files, no rasterized glyphs | wrapping and widths are fake; never assert pixel widths of real text |
| GPU | `TestWindow::draw` ignores the scene; `TestAtlas` stores tile sizes only | no proof of rendering, shaders, or batching |
| Frames | drawn at effect flush, or by `simulate_vsync` | no real display link, refresh rate, or frame timing |
| Time | fake clock for timers; `Instant::now()` stays real | `with_animation` progress does not follow `advance_clock` |
| OS | fake clipboard, prompts and save-path picker; `prompt_for_paths` is `unimplemented!()` | no AppKit menus, IME, or permissions |

So a headless pass shows that state transitions, dispatch, focus, layout
arithmetic on fake text, invalidation and frame counts behave as written.
It does not show real font metrics, frame cost, or anything a user sees on
screen. That is why `ev-view perf` draws through the macOS platform with
CoreText instead; [bench.rs](../../crates/ev-view/src/bench.rs) says the
test platform "shapes no text, so it would hide the cost of text". The
contributing guide states the rule: Linux headless tests do not establish
real font or frame performance (see [performance.md](performance.md)).

## Pitfalls

- A test that awaits something only real time can deliver panics with
  "parked with nothing left to run". Model the time with executor timers.
- `run_until_parked()` alone never fires a timer; use `advance_clock`.
- Simulate mouse input only after a frame is drawn, or no hitbox matches.
- Contexts returned by `add_window_view` live until the test ends
  (`VisualTestContext::into_mut` frees them at quit), so a test that opens
  many windows keeps them all.
