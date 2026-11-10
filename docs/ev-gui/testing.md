# Testing

ev-gui has a headless test platform: windows that exist only in
memory, a deterministic scheduler, and a fake clock. With it a test
builds real views, sends them keystrokes and clicks, draws frames, and
inspects state, on Linux as well as macOS and without a display. This
page explains how to write such a test and, as important, what a
passing headless test does not tell you.

A complete test, modeled on
[press_tests.rs](../../crates/ev-gui/src/window/press_tests.rs):

```rust
use ev_gui::{
    Context, IntoElement, Modifiers, Render, TestAppContext, Window, div,
    point, prelude::*, px,
};

struct Counter {
    count: usize,
}

impl Render for Counter {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("counter")
            .size_full()
            .on_click(cx.listener(|this, _, _, cx| {
                this.count += 1;
                cx.notify();
            }))
    }
}

#[ev_gui::test]
fn a_click_counts(cx: &mut TestAppContext) {
    let (counter, cx) = cx.add_window_view(|_, _| Counter { count: 0 });
    cx.simulate_click(point(px(10.), px(10.)), Modifiers::default());
    assert_eq!(counter.read_with(cx, |counter, _| counter.count), 1);
}
```

## Run the tests

```sh
cargo test -p ev-gui -p ev-gui-layout
make view-test    # the viewer crates, which hold most view tests
make test         # the whole workspace
```

Inside ev-gui the test support compiles under `cfg(test)`. Another
crate enables it with the `test-support` feature in its
dev-dependencies, as the viewer crates do:

```text
ev-gui = { workspace = true, features = ["test-support"] }
```

## The test macro

`#[ev_gui::test]` wraps a function in a `#[test]`. It builds one
`TestAppContext` for each `&mut TestAppContext` parameter, runs the
function, runs the scheduler until nothing is left, and quits the app.
The macro takes no arguments, and any other parameter type is the
compile error `invalid function signature`.

The function may be `async`. The macro then blocks on it with the test
scheduler, so `.await` on tasks and timers works:

```rust
#[ev_gui::test]
async fn it_loads(cx: &mut TestAppContext) { /* .. */ }
```

Several `TestAppContext` parameters give you several apps that share
one scheduler, for tests of two clients talking to each other.

Two environment variables control scheduling:

| Variable | Default | Effect |
| --- | --- | --- |
| `SEED` | `0` | Seed of the first run. |
| `ITERATIONS` | `1` | Number of runs, with seeds `SEED`, `SEED + 1`, and so on. |

With more than one iteration, each run prints `seed = N` and a failing
run prints `failing seed: N`. To reproduce it, run the test again with
`SEED=N`.

## The scheduler and the clock

In a test, the foreground and background executors are one
`TestDispatcher`
([dispatcher.rs](../../crates/ev-gui/src/platform/test/dispatcher.rs)).
Nothing runs on another thread. Spawned tasks wait in queues until the
test runs them, one at a time, and the seeded random generator picks
which queue goes next. A test that passes with every seed does not
depend on the order in which background work finishes.

| Call | Effect |
| --- | --- |
| `cx.run_until_parked()` | Runs tasks until none is ready. Call it after starting async work and before asserting. |
| `cx.executor().advance_clock(duration)` | Moves the fake clock forward, running timers that come due and the tasks they wake. |
| `cx.executor().tick()` | Runs one task; returns false if none was ready. |
| `cx.executor().set_waiting_hint(..)` | Adds detail to the panic below. |

Time does not pass by itself. `run_until_parked` leaves a pending
`timer(..)` pending until the test advances the clock. The one
exception is an async test that awaits while no task is ready: the
scheduler then jumps the clock to the next timer.
`cx.background_executor().now()` returns the fake time;
`Instant::now()` does not.

An async test that awaits something no task will ever complete panics
with `parked with nothing left to run`. That is a deadlock in the
test or the code, reported instead of a hang.

## The two contexts

`TestAppContext` stands in for the `App`
([test_context.rs](../../crates/ev-gui/src/app/test_context.rs)).
`cx.update(|cx| ..)` gives `&mut App`, `cx.new(..)` creates entities
(import `ev_gui::prelude::*`, or the compiler reports `method new is
private`), and `cx.add_window_view(|window, cx| view)` opens a window
and returns its root view with a `VisualTestContext`. It also runs the
scheduler until parked, so tasks that the view spawned in its
constructor have run when it returns.

`VisualTestContext` is a `TestAppContext` bound to one window. Shadow
the first context with it, as the example does. It adds
`cx.update(|window, cx| ..)` and the input simulators:

| Call | Sends |
| --- | --- |
| `simulate_keystrokes("cmd-p escape")` | Keystrokes separated by one space each, through binding and key dispatch; a key that nothing handles and that types a character goes to the window's input handler as text. |
| `simulate_input("hello")` | One keystroke per character. |
| `simulate_click(position, modifiers)` | Left mouse down and up. |
| `simulate_mouse_move`, `simulate_mouse_down`, `simulate_mouse_up` | Single mouse events. |
| `simulate_event(event)` | Any input event, for example a `ScrollWheelEvent`. |
| `simulate_modifiers_change(modifiers)` | A modifier key change. |
| `dispatch_action(action)` | An action to the focused element. |
| `simulate_resize(size)` | A window resize. |
| `simulate_vsync()` | One display refresh; returns whether the frame clock was running. |

The key, mouse, and event simulators run the scheduler until parked
before they return.

Facts about the test window that tests rely on: the display is 1920 by
1080, `add_window_view` opens the window at that size, the scale
factor is 2.0, the appearance is light, and the window is not active
until the test calls `window.activate_window()`.

## Drawing in tests

`add_window_view` draws the first frame. After that, test builds draw
every dirty window at the end of each update's effect flush, so state
changed through `entity.update(cx, ..)` followed by `cx.notify()` is
on "screen" when the call returns. Tests that count draws call
`cx.update(|window, cx| window.draw(cx).clear())` to draw explicitly.

To find an element, tag it with
`.debug_selector(|| "save-button".into())` and ask for
`cx.debug_bounds("save-button")`, which returns its bounds in the last
frame. Click its center to exercise the real hit testing. Bounds are
recorded only for views that painted, not for cached views that were
reused; `cx.redraw()` forces every view to paint. Outside test builds
`debug_selector` compiles to nothing.

`cx.update(|_, cx| cx.view_renders(view.entity_id()))` returns how
many times a view rendered. Compare the count before and after an
interaction to prove that a change redraws only what it should. The
frame clock tests use `simulate_vsync` and `frame_clock_starts` to
prove that an idle window stops asking for frames.

Warning: the fake clock does not cover everything. The frame clock's
grace periods (1 s after input, 250 ms after a draw) and
`with_animation` read the real clock. Right after a draw,
`simulate_vsync` therefore still returns true; assert on render counts
instead, as the animation recipe below does.

Other helpers: `write_to_clipboard` and `read_from_clipboard`,
`opened_url`, `simulate_prompt_answer`, and `has_pending_prompt`
replace the system services with in-memory ones.

## Recipes

Each test below passes on Linux. The views are the ones shown on the
linked pages.

A key binding and focus ([Input](input.md#focus)). Here `log` is a
field in which the view's action handlers record their names:

```rust
#[ev_gui::test]
fn a_bound_key_reaches_the_focused_view(cx: &mut TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    let (editor, cx) = cx.add_window_view(|_, cx| DraftEditor::new(cx));

    // nothing is focused yet, so the binding's context is not on the path.
    cx.simulate_keystrokes("cmd-enter");
    assert!(editor.read_with(cx, |editor, _| editor.log.is_empty()));

    cx.update(|window, cx| window.focus(&editor.focus_handle(cx)));
    cx.simulate_keystrokes("cmd-enter cmd-w");
    assert_eq!(editor.read_with(cx, |editor, _| editor.log.clone()), ["save", "close"]);
}
```

A click on a list row
([Elements and layout](elements-and-layout.md#lists)):

```rust
#[ev_gui::test]
fn a_row_click_reaches_its_row(cx: &mut TestAppContext) {
    let (rows, cx) = cx.add_window_view(|_, _| Rows { clicked: Vec::new() });
    let row = cx.debug_bounds("row-1").unwrap();
    cx.simulate_click(row.center(), Modifiers::default());
    assert_eq!(rows.read_with(cx, |rows, _| rows.clicked.clone()), [1]);
}
```

A background task that updates a view, and a timer
([Async](async.md)). The task runs only when the test runs the
scheduler, and the timer only when the test moves the clock. `show`
stores the task that `hide_later` returns for a five-second delay:

```rust
#[ev_gui::test]
fn a_background_result_updates_the_view(cx: &mut TestAppContext) {
    let preview = cx.new(|cx| Preview::new("a\nb".into(), cx));
    assert!(preview.read_with(cx, |preview, _| preview.blocks.is_empty()));
    cx.run_until_parked();
    assert_eq!(preview.read_with(cx, |preview, _| preview.blocks.clone()), ["a", "b"]);
}

#[ev_gui::test]
fn a_toast_hides_after_five_seconds(cx: &mut TestAppContext) {
    let toasts = cx.new(|_| Toasts { shown: Vec::new(), hiding: Vec::new() });
    toasts.update(cx, |toasts, cx| toasts.show(NotificationKey(1), cx));
    cx.run_until_parked();
    assert_eq!(toasts.read_with(cx, |toasts, _| toasts.shown.len()), 1);
    cx.executor().advance_clock(Duration::from_secs(5));
    assert_eq!(toasts.read_with(cx, |toasts, _| toasts.shown.len()), 0);
}
```

An animation that stops ([Rendering](rendering.md#animation)):

```rust
#[ev_gui::test]
fn an_animation_stops(cx: &mut TestAppContext) {
    let (pulse, cx) = cx.add_window_view(|_, _| Pulse { frames_left: 3 });
    let renders = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| cx.view_renders(pulse.entity_id()))
    };
    for _ in 0..10 {
        cx.simulate_vsync();
    }
    assert_eq!(pulse.read_with(cx, |pulse, _| pulse.frames_left), 0);
    let settled = renders(cx);
    for _ in 0..10 {
        cx.simulate_vsync();
    }
    assert_eq!(renders(cx), settled, "the view kept asking for frames");
}
```

## What headless tests do not prove

The test platform replaces everything below the scene. A headless test
exercises entities, effects, rendering to elements, layout, hit
testing, focus, key and action dispatch, view caching, and task
scheduling. It does not exercise the following.

| Not covered | Because |
| --- | --- |
| Pixels | `TestWindow::draw` does nothing. No shader runs and no primitive is rasterized. A scene that is wrong but well formed passes. |
| Real text metrics | The test text system loads no font. Every font resolves to the same id and every character advances 0.6 of the font size (1.2 outside the Basic Multilingual Plane, such as most emoji), so line breaks, widths, and truncation differ from CoreText. This is true on macOS too. |
| The cost of text | No shaping happens, so a test cannot show that a view is slow. The perf cases run on the macOS platform for this reason. |
| AppKit input | Events enter as `PlatformInput` values. The translation from `NSEvent`, the system input method, dead keys, and menu key equivalents are not involved. |
| Frame timing | A vsync happens only when the test calls `simulate_vsync`. Display link behavior and variable refresh are simulated by the test, not observed. |
| Native windows | Window chrome and system dialogs are stubs. Minimizing, zooming, and the file dialog panic with `not implemented` if a test reaches them. |
| The macOS backend itself | `platform/mac` compiles only on macOS. A Linux run does not even type-check it. |

So: a green run on Linux proves the logic above the platform boundary.
A change to `platform/mac`, to shaders, to text shaping, or to
anything a reader must see needs a build and a look on a Mac, and a
change that could cost frame time needs `ev-view perf`; see
[Performance](performance.md).

## Related

- [Async](async.md): tasks and timers under test.
- [Input](input.md): what the simulators dispatch.
- [Build, test, and measure the viewer](../ev-view/development.md)
