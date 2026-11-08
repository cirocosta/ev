# Async

The macOS viewer builds on ev-gui, ev's Rust UI framework. Two executors
keep input and frames moving while views wait: a foreground executor on
the main thread that can reach `App`, and a background thread pool that
cannot. Read the [ev-gui overview](README.md) and
[App and entities](app-and-entities.md) first.

## Mental model

An executor schedules polls of a future, the Rust value that represents
work that may not be ready yet. A future yields at an `await` when it must
wait; a waker tells the executor to poll it again when it can proceed.
Async code does not automatically run on another thread.

UI state lives in one `App` behind an `Rc<RefCell<..>>` on the main thread.
See [App and entities](app-and-entities.md#application-and-app) for that
ownership boundary. Views must wait for sockets, files, and timers without
holding up that thread:

| Executor | Runs | Future bound | Can access `App` |
| --- | --- | --- | --- |
| `ForegroundExecutor` | on the main thread, between frames and events | `'static`, need not be `Send` | yes, through `AsyncApp` between awaits |
| `BackgroundExecutor` | on a thread pool | `Send + 'static` | no |

`AsyncApp` is a handle to the app that a foreground task can hold across
awaits. [Async contexts](#async-contexts) covers it.

`Send` permits moving a value to another thread. The `'static` bound rules
out borrowing short-lived local state into a task. Both executors wrap
`async-task` in [executor.rs](../../crates/ev-gui/src/executor.rs).
Spawning creates a `Runnable`, which polls the future when run, and a
`Task`, which lets you await or cancel it. The `PlatformDispatcher` trait
in [platform.rs](../../crates/ev-gui/src/platform.rs) routes runnables to
the platform's queues.

On macOS, that routing uses Grand Central Dispatch (GCD):

```mermaid
flowchart LR
    F["ForegroundExecutor::spawn"] -->|schedule| M["dispatch_on_main_thread"]
    B["BackgroundExecutor::spawn"] -->|schedule| D["dispatch"]
    T["BackgroundExecutor::timer"] -->|schedule after delay| A["dispatch_after"]
    M -->|enqueue| MQ["GCD main queue"]
    D -->|enqueue| GQ["GCD global queue"]
    A -->|enqueue when due| GQ
    MQ -->|run| R["Runnable::run polls the future"]
    GQ -->|run| R
```

A wakeup reschedules the runnable through the same executor, so a
foreground future stays on the main thread.

## Tasks and cancellation

`Task<T>` is a `Future<Output = T>` marked `#[must_use]`. It holds either
a ready value from `Task::ready(value)` or a spawned `async_task::Task`.

- Dropping a spawned task cancels it. Its future is not polled again. The
  executor drops the future on its own queue after any poll in progress
  finishes, so foreground futures are dropped on the main thread. Dropping
  the handle need not release captured resources immediately.
- `detach()` lets the task continue without retaining a handle to its
  output. It does not move a foreground task to the background executor.
- `.await` waits for the output.

Store a task in the struct whose lifetime should bound the work. Replacing
or dropping its field cancels it. Detach only to let work outlive that
handle. These rules apply to both executors and timers.

## Spawning from contexts

`App`, `Context<T>`, and `Window` are the synchronous UI contexts described
in [App and entities](app-and-entities.md). Their `spawn` methods use the
foreground executor and pass Rust async closures (`AsyncFnOnce`) an async
context that can live across awaits. The background executor takes a future:

| Call | Executor | Input supplied to the async closure |
| --- | --- | --- |
| `App::spawn(async move \|cx\| ..)` | foreground | `&mut AsyncApp` |
| `Context::<T>::spawn(async move \|this, cx\| ..)` | foreground | `WeakEntity<T>`, `&mut AsyncApp` |
| `Window::spawn(cx, async move \|cx\| ..)` | foreground | `&mut AsyncWindowContext` |
| `cx.background_executor().spawn(fut)` | background | no closure; it takes a `Send + 'static` future |

`Context::spawn` supplies a `WeakEntity<T>`, which does not keep its entity
alive. A view can own the task without keeping itself alive. Spawning
schedules the future, not an inline poll. On macOS, its first foreground
poll runs on a later turn of the main queue, after the update returns.

Implementation: [app.rs](../../crates/ev-gui/src/app.rs),
[context.rs](../../crates/ev-gui/src/app/context.rs), and
[window.rs](../../crates/ev-gui/src/window.rs).

## Async contexts

`AsyncApp` is a cloneable context that can live across `await` points. It
holds `Weak<AppCell>`, a weak pointer to the app's shared cell wrapping
`RefCell<App>` (see [Mental model](#mental-model)), and the
`BackgroundExecutor`, not a foreground executor. It has no `spawn`: use
`cx.update(|cx| cx.spawn(..))` to start more foreground work from a task.
It cannot lend you `&mut App` across an await: events and frames need access
in between. Each access upgrades the weak pointer and borrows the app for
that call.

`AsyncApp` implements `AppContext`, the trait that lets generic code read
and update entities through different contexts. The trait has an associated
`Result<T>` type. For `AsyncApp` it is `anyhow::Result<T>`, so every access
can fail. Access fails with "app was released" if the app is gone.
`WeakEntity::update(cx, ..)` also fails if the entity is gone, flattening
either failure into one `Result<R>`. Ignore that result with `let _ =` only
when losing the target is acceptable.

Use `AsyncApp::update` or an entity update for short synchronous changes.
[App and entities](app-and-entities.md) explains effect timing.
`AppContext::as_mut`, which lends out a borrowed entity, always returns an
error on an async context: that borrow cannot outlive one synchronous call.
Use `update` instead. `AsyncApp::update_window` uses `try_borrow_mut`, so
calling it while the app is already borrowed returns an error instead of
panicking.

`AsyncWindowContext` combines an `AsyncApp` with an `AnyWindowHandle`.
Its `update(|window, cx| ..)` accesses that window and fails if it has
closed. It also implements `VisualContext`, the trait for window-specific
entity operations such as `update_window_entity`. Both context traits are
defined in [lib.rs](../../crates/ev-gui/src/lib.rs).

Implementation:
[async_context.rs](../../crates/ev-gui/src/app/async_context.rs) and
[entity_map.rs](../../crates/ev-gui/src/app/entity_map.rs).

## Bringing results back to the foreground

Run blocking work in the background, then apply its result through a weak
entity handle on the foreground executor. The viewer's `ev-view` crate
wraps this order in `off_main` in
[feed.rs](../../crates/ev-view/src/feed.rs):

```rust
let work = cx.background_executor().spawn(async move { work() });
cx.spawn(async move |this, cx| {
    let result = work.await;
    let _ = this.update(cx, |view, cx| done(view, result, cx));
})
```

Here `work` is a `Send + 'static` closure, its output is also
`Send + 'static`, and `done` applies the result to the entity. The helper
returns the foreground `Task<()>`; the caller must store or detach it.
Background work is scheduled before the foreground task, so it need not
wait for that task's first poll to start.

```mermaid
sequenceDiagram
    participant V as View on main thread
    participant BG as Background task
    participant FG as Foreground task
    V->>BG: background_executor().spawn(work)
    V->>FG: cx.spawn, then return the task
    FG->>BG: Await the task handle
    Note over V: Frames and input keep running between polls
    BG-->>FG: Result ready, wake foreground task
    FG->>V: this.update(cx, done)
```

[Architecture](../ev-view/architecture.md#how-results-reach-the-ui)
explains how the viewer uses this helper.

## Timers

`BackgroundExecutor::timer(duration)` returns a `Task<()>` that completes
no earlier than the delay, possibly later if other work delays it. It
schedules an empty future through `dispatch_after`; zero returns
`Task::ready(())`. Dropping it cancels the wait. `BackgroundExecutor::now()`
reads the dispatcher's clock, which tests control. Both methods live in
[executor.rs](../../crates/ev-gui/src/executor.rs).

The viewer's toast stack, which shows short-lived notifications, stores a
task in each expiring toast. Removing the toast drops its task and cancels
the wait. This is `Toasts::hide_later` in
[toasts.rs](../../crates/ev-view/src/notify/toasts.rs):

```rust
fn hide_later(key: NotificationKey, after: Duration, cx: &mut Context<Self>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(after).await;
        let _ = this.update(cx, |toasts, cx| toasts.expire(&key, cx));
    })
}
```

Work that waits for a change needs no continuously running timer. The
workbench, the viewer's columns and tabs, uses one 750 ms save tick, then
waits for `App::on_next_update` before arming another. This excerpt from
`Root::start_workbench_writer` in
[persistence.rs](../../crates/ev-view/src/root/persistence.rs) runs inside
the foreground task that `start_workbench_writer` stores in
`root.persistence.timer`:

```rust
cx.background_executor().timer(Duration::from_millis(750)).await;
let _ = this.update(cx, |root, cx| {
    if let Some(ticking) = root.persistence.timer.take() {
        ticking.detach();
    }
    root.save_workbench(cx);
    let root = cx.weak_entity();
    cx.on_next_update(move |cx| {
        let _ = root.update(cx, Self::start_workbench_writer);
    });
});
```

The task detaches its own handle before arranging the next tick, so taking
that handle does not cancel the task while it is still running.

## The macOS dispatcher

`MacDispatcher` in
[mac/dispatcher.rs](../../crates/ev-gui/src/platform/mac/dispatcher.rs)
passes each runnable to GCD as a raw pointer. A C-compatible `trampoline`
turns it back into a `Runnable` and runs it:

| Method | Platform operation |
| --- | --- |
| `dispatch` | `dispatch_async_f` on the global queue |
| `dispatch_on_main_thread` | `dispatch_async_f` on the main queue |
| `dispatch_after` | `dispatch_after_f` with a deadline on the global queue |
| `is_main_thread` | `[NSThread isMainThread]` |

The framework exposes no task priorities: background work and timers use
the global queue at `DISPATCH_QUEUE_PRIORITY_HIGH`. A long synchronous
foreground poll delays input and frames. An `await` yields only while its
future is pending; put blocking work on the background executor.

## Blocking

Outside test builds, with the ev-gui `test-support` Cargo feature disabled
(see [Testing](testing.md)),
`BackgroundExecutor::block_with_timeout(d, fut)` polls a future on the
current thread and parks between wakeups. It returns
`Ok(output)` on completion or `Err(unfinished_future)` on timeout. A zero
duration returns `Err` without polling. The timeout cannot interrupt a
synchronous poll. `App::shutdown` uses this function to give `on_app_quit`
futures `SHUTDOWN_TIMEOUT` (100 ms).

Implementation: [executor.rs](../../crates/ev-gui/src/executor.rs) and
[app.rs](../../crates/ev-gui/src/app.rs).

## The test dispatcher

`TestDispatcher` in
[test/dispatcher.rs](../../crates/ev-gui/src/platform/test/dispatcher.rs)
runs tasks on the test's own thread. A seeded random number generator
chooses their order:

- `dispatch` queues background work. `dispatch_on_main_thread` uses a
  separate foreground queue for each dispatcher clone; each test app context
  holds its own clone. `dispatch_after` queues timers by fake-clock deadline.
- `tick` moves due timers to the background queue, picks foreground or
  background work with probability weighted by queue lengths, and runs one
  runnable. It sets `is_main_thread` to match the chosen queue.
- `run_until_parked` runs ready tasks until none remain. Timers whose
  deadlines have not arrived stay queued.
- `advance_clock(d)` runs until parked, moves through each timer deadline
  up to `now + d`, and runs the work made ready there. It never sleeps.

`#[ev_gui::test]` runs `ITERATIONS` consecutive seeds (default 1), starting
at `SEED` (default 0). With multiple iterations, failure prints
`failing seed: N`; rerun with `SEED=N` for that scheduling order. The macro in
[ev-gui-macros/src/test.rs](../../crates/ev-gui-macros/src/test.rs)
calls `run_test` in [ev-gui/src/test.rs](../../crates/ev-gui/src/test.rs).

With `test-support` on, `block_with_timeout` and `block_test`, which runs an
async test body, both require a `TestDispatcher` and never wait for external
threads or sockets:

| Function | Runs | Budget | With a real dispatcher |
| --- | --- | --- | --- |
| `block_with_timeout` | background tasks only | random `0..=1000` ticks for a nonzero duration, not elapsed time | returns `Err` without polling |
| `block_test` | foreground and background tasks | none | panics |

When no eligible work is ready, both advance the fake clock to the next
timer. If a future is still pending with no runnable, timer, or wakeup left
before the budget runs out, the test panics with "parked with nothing left
to run". [Testing](testing.md) covers test contexts and headless limits.

## Pitfalls and invariants

- Store or detach every task you want to run. An unretained task is
  canceled when its handle drops; `#[must_use]` warns about this.
- Do not capture a strong `Entity<T>` of a view in its own long-running
  task. Use the supplied `WeakEntity<T>` so the view can be released.
- `ForegroundExecutor` is `!Send`, so it cannot move to another thread. Its
  futures panic if polled or dropped on a thread other than the one that
  spawned them.
- `App::spawn` panics in debug builds while `App::shutdown` waits for quit
  futures; release builds log the error. Do not spawn foreground work in
  that phase.
- Do not block the main thread waiting for work that requires the main
  queue. The queue needs that thread to return to its run loop.
