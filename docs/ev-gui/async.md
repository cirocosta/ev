# Async

ev-gui runs all UI state on the main thread and gives you two
executors: one that runs futures on the main thread, where they can
touch entities, and one that runs futures on background threads. This
page explains how to spawn work on each, how results get back into
views, and how tasks are cancelled. Read it before you add a network
call, a file read, or a timer to a view.

The usual shape is: spawn a main-thread task from the view, hand slow
work to the background executor inside it, await the result, then
update the view. This example is from
[file_preview.rs](../../crates/ev-view-document/src/file_preview.rs),
shortened:

```rust
let parsing = cx.spawn(async move |this, cx| {
    let parsed = cx
        .background_executor()
        .spawn(async move { prepare(&content) })
        .await;
    let _ = this.update(cx, |preview, cx| {
        match parsed {
            Ok(blocks) => preview.set_blocks(blocks),
            Err(reason) => {
                preview.status = Some(format!("Preview unavailable: {reason}. Use Edit."));
            }
        }
        preview.parsing = None;
        cx.notify();
    });
});
```

`prepare` runs off the main thread, so the window keeps drawing. The
closure after it runs on the main thread, where it may change the view
and call `cx.notify()`. `set_blocks` stands for the assignments in the
real code. The view stores the task in its `parsing` field; see
[Tasks](#tasks) for why.

```mermaid
sequenceDiagram
    participant V as View
    participant F as Foreground task
    participant B as Background task
    V->>F: cx.spawn
    F->>B: background_executor().spawn
    Note over B: slow work, off the main thread
    B-->>F: result
    F->>V: this.update, then cx.notify()
    Note over V: the window draws on the next refresh
```

## The two executors

| Executor | Runs on | Future must be | Reach it with |
| --- | --- | --- | --- |
| Foreground | The main thread, between events | `'static` | `cx.spawn(..)`, `window.spawn(cx, ..)` |
| Background | A system thread pool | `Send + 'static` | `cx.background_executor().spawn(..)` |

On macOS both are Grand Central Dispatch queues: the main queue and a
global concurrent queue
([dispatcher.rs](../../crates/ev-gui/src/platform/mac/dispatcher.rs)).
Background tasks have no ordering guarantee. In tests one seeded
dispatcher runs both, one task at a time; see [Testing](testing.md).

A foreground future is not `Send`, so it can hold `Rc`, entity
handles, and other main-thread values across `await`. ev-gui checks at
run time that such a future is polled and dropped only on the thread
that spawned it, and panics with `local task polled by a thread that
didn't spawn it` (or `dropped by`) otherwise. Contexts exist only on
the main thread, so code that spawns through `cx` cannot get this
wrong.

The code is in [executor.rs](../../crates/ev-gui/src/executor.rs).

## Spawning

Which `spawn` you call decides what the closure receives:

| Call | Closure arguments |
| --- | --- |
| `cx.spawn(async move \|cx\| ..)` on `App` | `&mut AsyncApp` |
| `cx.spawn(async move \|this, cx\| ..)` on `Context<T>` | `WeakEntity<T>`, `&mut AsyncApp` |
| `window.spawn(cx, async move \|cx\| ..)` | `&mut AsyncWindowContext` |

All three take an async closure and return a `Task<R>`.

An `AsyncApp` holds the `App` weakly, because the future can outlive
it. Every access is therefore fallible:

- `cx.update(|cx| ..)` runs a closure with `&mut App` and returns
  `Result`. The error text is `app was released`.
- `entity.update(cx, ..)` and `entity.read_with(cx, ..)` return
  `Result` for the same reason.
- `this.update(cx, ..)` on a `WeakEntity` also fails with `entity
  released` when the entity is gone.

Treat an error as "the thing I was working for no longer exists" and
return. Each `update` is a complete update cycle: observers and
subscribers run before it returns, and the window is marked dirty if
you notified. Do not hold a reference into an entity across an
`await`; read what you need, await, then update again.

`Context::spawn` hands you a weak handle on purpose. If the task held a
strong `Entity<T>` and the entity stored the task, neither would ever
be released.

## Tasks

`Task<T>` is a future for the spawned work's result. Its rules:

- **Dropping a task cancels it.** The compiler warns when you ignore
  one (`#[must_use]`), because a task that is dropped at the end of
  the statement never does its work.
- `task.detach()` lets it run to completion with no way to get the
  result or to cancel it.
- `task.await` waits for the result from another future.
- `Task::ready(value)` is an already finished task, for functions that
  sometimes have the answer at hand.

Pick one of two patterns for a view:

1. Fire and forget: `cx.spawn(..).detach()`. Use it when the task
   checks for itself whether its result is still wanted, usually
   because `this.update` fails once the view is gone.
2. Owned: store the task in a field. Assigning a new task to the field
   drops and cancels the previous one, and releasing the view cancels
   the task with it. The preview above keeps `parsing:
   Option<Task<()>>`, and `Child` in
   [subagent.rs](../../crates/ev-view/src/subagent.rs) keeps `follow`
   the same way, so following another session stops the old stream.

### What cancellation does

A cancelled task stops at its next `await`: the future is dropped
there, which drops everything it owns, including tasks it was
awaiting. Code between two awaits always runs to the end. This has two
consequences.

A long synchronous computation in a background task does not stop when
its task is dropped. If the work must stop early, give it a flag to
check. The preview's image loader passes an `AtomicBool` into
`resources::load` for that reason.

Cleanup must live in `Drop` implementations, not after the last
`await`, because the code after an `await` may never run.

## Timers

`cx.background_executor().timer(duration)` returns a task that
completes after the duration. Await it inside a spawned task, as
`hide_later` does in
[toasts.rs](../../crates/ev-view/src/notify/toasts.rs):

```rust
fn hide_later(key: NotificationKey, after: Duration, cx: &mut Context<Self>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(after).await;
        let _ = this.update(cx, |toasts, cx| toasts.expire(&key, cx));
    })
}
```

The elapsed time can be longer than requested when other tasks are
running. A zero duration completes at once. Use
`cx.background_executor().now()` instead of `Instant::now()` for
deadlines you want tests to control: tests advance a fake clock.

A repeating timer is a loop around `timer(..).await` in a task the
view owns; `Elapsed::new` in
[compaction.rs](../../crates/ev-view/src/session/compaction.rs) is one.
A timer that notifies a view keeps its window drawing, so stop it when
nothing changes; the viewer's idle check fails otherwise (see
[Performance](performance.md)).

## Other ways to run later

Not everything needs a task.

| Call | Runs |
| --- | --- |
| `cx.defer(\|cx\| ..)` | After the current outermost update, in the effect flush, in queue order. Use it to act on an entity that is being updated right now. |
| `window.defer(cx, \|window, cx\| ..)` | The same, with the window. |
| `window.on_next_frame(\|window, cx\| ..)` | At the start of the window's next frame callback, before it draws. |
| `cx.on_next_update(\|cx\| ..)` | Once, after the next change to any entity. |

## Blocking and shutdown

`cx.background_executor().block_with_timeout(duration, future)` blocks
the calling thread until the future finishes or the time is up, and
returns the unfinished future in `Err` on timeout. Blocking the main
thread stops every window from drawing, so the framework uses it only
at shutdown: callbacks registered with `cx.on_app_quit` return futures
that the app waits on for at most 100 ms in total. In a test the
limit is not time: the call gives up after a seeded random number of
scheduler steps, up to 1000.

While the app waits for those futures, `cx.spawn` is an error: debug
builds panic with `Can't spawn on main thread after on_app_quit` and
release builds log it.

## Pitfalls

- A task dropped by accident: `cx.spawn(..);` with no `.detach()` and
  no field does nothing.
- A strong `Entity` captured by a task the entity owns: the entity is
  never released. Capture `WeakEntity`.
- Work on the wrong executor: parsing, decoding, and file or network
  I/O belong on the background executor. Anything that touches an
  entity, a window, or `Rc` state belongs on the foreground.
- Forgetting `cx.notify()` after the final update: the state changes
  and the window does not draw.

## Related

- [App and entities](app-and-entities.md): updates, effects, and weak
  handles.
- [Testing](testing.md): `run_until_parked`, `advance_clock`, and async
  tests.
