# Async

This page explains how ev-gui runs futures. You will learn the two
executors and why there are two, what a `Task` is and how dropping it
cancels work, how `cx.spawn` lets a future reach UI state across
`await` points, how the macOS dispatcher maps all of this onto Grand
Central Dispatch, and how the test dispatcher makes async tests
deterministic. Read [app-and-entities.md](app-and-entities.md) first:
async code is a client of the same `App`.

## Why two executors

UI state lives in one `App` behind an `Rc<RefCell<..>>` on the main
thread ([app-and-entities.md](app-and-entities.md#application-and-app)).
Nothing in it is `Send`. Yet views must wait for sockets, files and
timers without freezing the window. ev-gui splits async work in two:

| Executor | Runs | Future bound | Can touch `App` |
| --- | --- | --- | --- |
| `ForegroundExecutor` | on the main thread, between frames and events | `'static`, need not be `Send` | yes, through `AsyncApp` between awaits |
| `BackgroundExecutor` | on a thread pool | `Send + 'static` | no |

Both are thin layers in [executor.rs](../../crates/ev-gui/src/executor.rs)
over the `async-task` crate. Spawning creates an `async_task::Runnable`
and its `Task`; scheduling the runnable hands it to the
`PlatformDispatcher` ([platform.rs](../../crates/ev-gui/src/platform.rs)):

```rust
// platform.rs, without the test-only `as_test`
pub trait PlatformDispatcher: Send + Sync {
    fn is_main_thread(&self) -> bool;
    fn dispatch(&self, runnable: Runnable, label: Option<TaskLabel>);
    fn dispatch_on_main_thread(&self, runnable: Runnable);
    fn dispatch_after(&self, duration: Duration, runnable: Runnable);
    fn now(&self) -> Instant { Instant::now() }
}
```

```mermaid
flowchart LR
    %% macOS; the test dispatcher replaces the GCD queues
    F["ForegroundExecutor::spawn"] --> M["dispatch_on_main_thread"]
    B["BackgroundExecutor::spawn"] --> D["dispatch"]
    T["BackgroundExecutor::timer"] --> A["dispatch_after"]
    M --> MQ["GCD main queue"]
    D --> GQ["GCD global queue, high priority"]
    A --> GQ
    MQ --> R["trampoline: Runnable::run polls the future"]
    GQ --> R
```

A waker that fires reschedules the same runnable through the same
path, so a foreground future is always polled on the main thread.

## Tasks

`Task<T>` is `#[must_use]` and is itself a `Future<Output = T>`. It is
either `Ready(Option<T>)` (from `Task::ready(value)`) or a spawned
`async_task::Task`.

- **Dropping a task cancels it.** The future is never polled again
  and is dropped (after the current poll, if one is running).
- **`detach()`** lets it run to completion with no one waiting.
- **`detach_and_log_err(cx)`**, for `Task<Result<T, E>>`, detaches and
  logs an error with the caller's source location.
- **`.await`** waits for the output.

Because dropping cancels, the usual way to own async work is to store
the task in the struct that cares about it. When the struct goes, the
work goes. The machine view cancels an old health poll by replacing it
([machine.rs](../../crates/ev-view/src/machine.rs)):

```rust
// old health answers must not finish this new check.
self.poll = Task::ready(());
self.refresh_task = Some(cx.spawn(async move |this, cx| { /* ... */ }));
```

## Spawning from contexts

You rarely call an executor directly. Contexts wrap them and give the
future a context it can hold across awaits. The closures are Rust
async closures (`AsyncFnOnce`).

| Call | Executor | The closure receives |
| --- | --- | --- |
| `App::spawn(async move \|cx\| ..)` | foreground | `&mut AsyncApp` |
| `Context::<T>::spawn(async move \|this, cx\| ..)` | foreground | `WeakEntity<T>`, `&mut AsyncApp` |
| `Context::<T>::spawn_in(window, async move \|this, cx\| ..)` | foreground | `WeakEntity<T>`, `&mut AsyncWindowContext` |
| `Window::spawn(cx, async move \|cx\| ..)` | foreground | `&mut AsyncWindowContext` |
| `AsyncApp::spawn`, `AsyncWindowContext::spawn` | foreground | a clone of the context |
| `cx.background_spawn(fut)` (`AppContext`) | background | nothing; `fut` must be `Send` |
| `cx.background_executor().spawn(fut)` | background | nothing |

`Context::spawn` passes a `WeakEntity`, not an `Entity`, on purpose:
a long-running future must not keep its own view alive. Spawning only
schedules the future; its first poll happens on a later turn of the
main queue, after the current update has returned.

## AsyncApp and AsyncWindowContext

`AsyncApp` ([async_context.rs](../../crates/ev-gui/src/app/async_context.rs))
is `Clone` and `'static`. It holds a `Weak<AppCell>` and both
executors. It cannot lend you `&mut App` across an await, because the
app must stay borrowable by events and frames in between. Instead each
call upgrades the weak pointer, borrows the app for the duration of
the call, and returns:

- `AppContext::Result<T>` is `anyhow::Result<T>`; "app was released" is
  the error once the app is gone.
- `AsyncApp::update(|cx| ..)` and every entity update run inside
  `App::update`, so effects flush when the call returns.
- `WeakEntity::update(cx, ..)` flattens both failures (entity released,
  app released) into one `Result<R>`.
- `as_mut` always fails: a `GpuiBorrow` cannot outlive the call.
- `update_window` uses `try_borrow_mut`, so a reentrant call returns an
  error instead of panicking.

`AsyncWindowContext` is an `AsyncApp` plus an `AnyWindowHandle`. Its
`update(|window, cx| ..)` updates that window and fails if the window
closed. It also implements `VisualContext`.

The resulting shape: do pure work in the background, then come back to
the foreground and apply the result through a weak handle. This is the
restore path in
[work_project_manager.rs](../../crates/ev-view/src/work_project_manager.rs),
abridged:

```rust
cx.spawn(async move |this, cx| {
    let result = cx.background_executor().spawn(async move {
        // blocking client calls, off the main thread
        place.client.work_projects().map_err(|e| e.to_string())
    }).await;
    let _ = this.update(cx, |this, cx| {
        this.pending = false;
        // apply `result`, maybe cx.emit(Changed { .. })
        cx.notify();
    });
}).detach();
```

```mermaid
sequenceDiagram
    participant V as view on main thread
    participant FG as foreground task
    participant BG as background task
    V->>FG: cx.spawn, then return
    FG->>BG: background_executor().spawn
    Note over V: frames and input keep running
    BG-->>FG: result, waker schedules FG on the main queue
    FG->>V: this.update(cx, ..) leases the view
    V->>V: cx.notify() redraws on the next frame
```

Ignoring the `Result` of `this.update` (`let _ =`) is the idiom for
"the view may be gone by now, and that is fine".

## Timers

`BackgroundExecutor::timer(duration)` returns a `Task<()>` that
completes after `duration`. It spawns an empty future whose runnable
goes through `dispatch_after`; a zero duration returns
`Task::ready(())`. Like any task, dropping it cancels the wait.
`BackgroundExecutor::now()` returns the dispatcher's clock, which tests
control.

The toast stack hides a toast later and keeps the task in the toast, so
closing the toast early cancels the timer
([notify/toasts.rs](../../crates/ev-view/src/notify/toasts.rs)):

```rust
fn hide_later(key: Key, after: Duration, cx: &mut Context<Self>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(after).await;
        let _ = this.update(cx, |toasts, cx| toasts.expire(&key, cx));
    })
}
```

A periodic job is a loop that ends when its entity does. The workbench
writer saves every 750 ms until `this.update` fails
([root/persistence.rs](../../crates/ev-view/src/root/persistence.rs)):

```rust
loop {
    cx.background_executor().timer(Duration::from_millis(750)).await;
    if this.update(cx, super::Root::save_workbench).is_err() {
        break;
    }
}
```

ev-gui also re-exports `smol::Timer` as `gpui::Timer`.
[connect_machine.rs](../../crates/ev-view/src/connect_machine.rs) uses
`gpui::Timer::after`. That timer runs on smol's own clock, not on the
dispatcher, so test clock controls such as `advance_clock` do not move
it.

## Priorities

There are none beyond one fixed choice. The macOS dispatcher sends all
background work and all timers to the global queue at
`DISPATCH_QUEUE_PRIORITY_HIGH`, and ignores the `TaskLabel` argument.
`BackgroundExecutor::spawn_labeled` and `TaskLabel` exist so tests can
`deprioritize` a labeled task; nothing in ev-view uses them.

## The macOS dispatcher

`MacDispatcher` ([platform/mac/dispatcher.rs](../../crates/ev-gui/src/platform/mac/dispatcher.rs))
is a unit struct. Each method converts the runnable to a raw pointer
and calls a GCD function with an `extern "C" fn trampoline` that turns
it back into a `Runnable` and runs it:

| Method | GCD call |
| --- | --- |
| `dispatch` | `dispatch_async_f` on `dispatch_get_global_queue(HIGH)` |
| `dispatch_on_main_thread` | `dispatch_async_f` on the main queue |
| `dispatch_after` | `dispatch_after_f` with `dispatch_time(NOW, nanos)` on the global queue |
| `is_main_thread` | `[NSThread isMainThread]` |

The GCD bindings are generated by `bindgen` from
[dispatch.h](../../crates/ev-gui/src/platform/mac/dispatch.h) in
[build.rs](../../crates/ev-gui/build.rs). The main queue is drained by
the AppKit run loop that `Application::run` starts, so foreground
tasks interleave with input events. Window frames arrive the same way:
the display link merges into a dispatch source on the main queue
([display_link.rs](../../crates/ev-gui/src/platform/mac/display_link.rs)).
A long synchronous poll of a foreground future therefore delays
frames; keep blocking work in the background.

## The test dispatcher

`TestDispatcher` ([platform/test/dispatcher.rs](../../crates/ev-gui/src/platform/test/dispatcher.rs))
runs everything on the test's own thread, in an order chosen by a
seeded `StdRng`:

- `dispatch` pushes to a `background` list, `dispatch_on_main_thread`
  to a per-dispatcher `foreground` queue, `dispatch_after` to a
  `delayed` list sorted by deadline on a fake clock.
- `tick` moves due timers to `background`, then picks foreground or
  background at random, weighted by queue lengths, and runs one
  runnable, setting `is_main_thread` to match.
- `run_until_parked` ticks until nothing is ready. Timers that are not
  due stay queued.
- `advance_clock(d)` runs until parked, moves the clock to each due
  timer in turn, and finally to `now + d`. It never sleeps.

`#[gpui::test]` builds the dispatcher from a seed: 0 by default, the
`SEED` environment variable, or `seed`/`seeds`/`iterations` arguments
(see `run_test` in [test.rs](../../crates/ev-gui/src/test.rs)). The
same seed gives the same interleaving, so a failing seed reproduces.
With `test-support`, `block_with_timeout` counts a random number of
ticks (`set_block_on_ticks`, default `0..=1000`) instead of time,
`block` advances the fake clock to the next timer when nothing else
can run, and `num_cpus()` returns 4. An editor test moves time explicitly
([mapping_tests.rs](../../crates/ev-view-editor/src/file_editor/mapping_tests.rs)):

```rust
cx.executor().advance_clock(Duration::from_millis(199));
```

See [testing.md](testing.md) for the test contexts themselves.

## Blocking

`BackgroundExecutor::block(fut)` polls a future on the current thread,
parking between wakeups; `block_with_timeout(d, fut)` gives up after
`d` and returns the unfinished future as `Err`. `App::shutdown` uses
it to give `on_app_quit` futures `SHUTDOWN_TIMEOUT` (100 ms).
`scoped(|scope| ..)` is an `async fn`: it spawns borrowing futures and
returns a future that completes once all of them finish.

## Pitfalls

- A `Task` you neither store nor detach is cancelled at once; the
  `#[must_use]` warning is the hint.
- Never hold an `Entity<T>` of the spawning view inside its own
  long-running task; use the `WeakEntity` you are given.
- `ForegroundExecutor` is `!Send`, and its futures check at run time
  that they are polled and dropped on the thread that spawned them
  ("local task polled by a thread that didn't spawn it").
- While the app shuts down, `App::foreground_executor()` panics, and
  `App::spawn` panics in debug builds (it logs in release).
- Blocking the main thread on work that needs the main queue cannot
  finish: the queue only drains when the main thread returns to the
  run loop.
- In tests, a future waiting on something outside the dispatcher (a
  real thread, a socket) makes `block` panic with "parked with nothing
  left to run" unless the test calls `allow_parking()`.
