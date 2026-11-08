# App and entities

ev-gui is the Rust user interface (UI) framework for ev's macOS viewer.
`App` owns application state; an `Entity<T>` is a typed, reference-counted
handle into it. This split lets you change state without conflicting
borrows and signal redraws. Read the [ev-gui overview](README.md) first.

## Mental model

A UI is a graph: a sidebar knows its rows, a row calls back into the
sidebar, and both watch a shared model. `App` holds entity values in typed
slots; your code holds handles, not pointers to those values. Access needs
an `App` reference, so the framework controls mutable access and callbacks.
`App` references are conventionally named `cx`. In entity `new` and `update`
callbacks, `cx` is a `Context<T>`: an `&mut App` scoped to that entity (see
[Contexts and the AppContext trait](#contexts-and-the-appcontext-trait)).

Entity updates move values out of their slots, so closures can use `&mut T`
and the context together. Calling `cx.notify()` or `cx.emit(event)` queues
an effect: work that waits for the outermost update closure to finish
(updates can nest) and entities to return to their slots. Running the queue
is a flush. Observers can then read changed entities without borrow conflicts.

## Application and App

`Application` is the startup wrapper around `Rc<AppCell>`, which contains a
`RefCell<App>`. Configure it, then call `run`:

| Call | Effect |
| --- | --- |
| `Application::new()` | builds the app with the macOS platform; asserts the main thread |
| `.with_assets(source)` | sets the source of application assets |
| `.run(\|cx: &mut App\| ..)` | starts the platform loop; calls you once launched |

`App` owns the entity map, windows, globals, subscriber sets, effect queue,
keymap, global action listeners (`global_action_listeners`), and the
foreground and background executors (see [Async](async.md)). The startup
wrapper and these fields are in [app.rs](../../crates/ev-gui/src/app.rs).

## Entities

An entity is an application-owned value addressed by a handle.
`cx.new(|cx: &mut Context<T>| T)` reserves a slot, runs your closure, moves
the value into the `EntityMap`, and returns an `Entity<T>`.

| Type | What it is |
| --- | --- |
| `EntityId` | a `slotmap` key, unique across the app |
| `AnyEntity` | a strong handle: ID, `TypeId`, and a weak pointer to the reference-count storage |
| `Entity<T>` | `AnyEntity` plus a type marker; dereferences to `AnyEntity` |
| `WeakEntity<T>` | a non-retaining handle; `upgrade()` returns `Option<Entity<T>>` |

The handle does not point at `T`. `EntityRefCounts` holds a
`SlotMap<EntityId, AtomicUsize>` of counts and a list of dropped IDs, both
protected by a `parking_lot::RwLock`. Cloning a strong handle increments
its count. Dropping it decrements the count, and the last drop adds the ID
to the dropped list. The value stays in the map until a flush releases it.
A weak handle cannot resurrect it in between: `upgrade` returns `None`
when the count is zero, even before cleanup.

Because ownership is counted, two entities holding strong handles to each
other are never released. Use `WeakEntity` for back-references. The handle,
lease, and cleanup implementations are in
[entity_map.rs](../../crates/ev-gui/src/app/entity_map.rs).

## Leases: how update works

`entity.update(cx, |state, cx| ..)` calls `App::update_entity`. It takes a
*lease*: `EntityMap::lease` removes the boxed value from the map and wraps
it in a `Lease<T>` on the stack. While your closure runs, the map no longer
contains that value, so the closure can use `&mut T` and the context
together without aliasing. `end_lease` puts the value back.

Reading or updating that entity through a handle while it is leased
panics: `double_lease_panic` reports that it cannot read or update the type
while it is already being updated. A `Lease` dropped without `end_lease`
also panics unless the thread is already unwinding.

`update` does not notify automatically. Call `cx.notify()` after a change
that observers or rendered views need to see. The other access methods
have different notification behavior:

| Call | Behavior |
| --- | --- |
| `entity.read(cx)` | borrows `&T` in place, tied to `&App` |
| `entity.read_with(cx, \|state, cx\| ..)` | reads through an `AppContext` closure |
| `entity.write(cx, value)` | replaces the value and notifies automatically |
| `entity.as_mut(cx)` | returns an `EntityBorrow` guard; dropping it notifies, ends the lease, and finishes the update |

Use `as_mut` with an `App` or entity `Context`. It panics on test contexts
and returns an error on async contexts. In those contexts, call `update`
and borrow through the `App` passed to its closure instead.

## Contexts and the AppContext trait

`Context<'_, T>` pairs an `&mut App` with the `WeakEntity<T>` it is for.
It dereferences to `App` and adds entity-scoped methods such as `entity`,
`weak_entity`, `notify`, `emit`, `spawn`, `listener`, `observe`, `subscribe`,
and `on_release`. `subscribe_in` also gives its callback the `Window`.
These methods are in [context.rs](../../crates/ev-gui/src/app/context.rs).

`AppContext` lets generic code use `Entity::update`, `read_with`, and `new`
across contexts. Its `Result<T>` distinguishes direct and fallible access:

| Implementor | `Result<T>` | Why |
| --- | --- | --- |
| `App`, `Context<T>` | `T` | you hold the app |
| `TestAppContext`, `VisualTestContext` | `T` | tests own the app |
| `AsyncApp`, `AsyncWindowContext` | `anyhow::Result<T>` | they hold a weak app pointer |

`VisualContext` adds window operations (`update_window_entity`).
`BorrowAppContext` gives contexts that mutably borrow `App` the methods
`set_global` and `update_global`. These traits are in
[lib.rs](../../crates/ev-gui/src/lib.rs). Read [Async](async.md) for access
across await points and [Testing](testing.md) for test contexts.

## Notify, observe, subscribe, and emit

There are two ways to announce change from an entity context:

- `cx.notify()` says the entity's state changed. Register an observer with
  `cx.observe(&entity, |this, entity, cx| ..)` to receive a handle to it.
- `cx.emit(event)` queues a typed event. The emitter type must declare
  `impl EventEmitter<Event> for T {}`. Register a subscriber with
  `cx.subscribe(&entity, |this, entity, event: &Event, cx| ..)` to receive
  events of that type, matched by `TypeId`.

`observe` and `subscribe` register callbacks; they do not announce a change.
The callbacks receive the observing entity's mutable state as `this`.
If the callback changes that state, call `cx.notify()` there too when views
or observers need to see it.

## The effect queue

`notify`, `emit`, `defer`, global writes, `refresh_windows`, and entity
creation queue work in `App::pending_effects` rather than calling observers
or subscribers inline.

| Effect | Queued by | Applied as |
| --- | --- | --- |
| `Notify` | `notify`, subject to [redraw tracking](#how-windows-learn-what-to-redraw) | run the entity's observers |
| `Emit` | `emit` | run event listeners whose event type matches |
| `NotifyGlobalObservers` | global writes | run observers for the global's type |
| `Defer` | `cx.defer(f)`, new observers activating (see [Subscriptions](#subscriptions)) | run the closure `f` later in the flush |
| `RefreshWindows` | `refresh_windows`, `bind_keys`, `clear_key_bindings` | mark every window dirty and refreshing |
| `EntityCreated` | `new` | drop the queued strong handle, which keeps the new entity alive until the flush reaches this effect |

Entity creation and updates, window updates, `open_window`,
`AsyncApp::update`, and test-context updates go through `App::update`.
It counts nesting in `pending_updates`. Effects flush when the outermost
update closure finishes, after every entity is back in its slot and before
that update call returns. Nested updates and updates inside a flush do not
start a flush. The `Application::run` callback is not an update: effects it
queues outside one, such as a `set_global` call, wait for the next update.

```mermaid
sequenceDiagram
    participant U as Caller
    participant A as App
    participant C as Update closure
    participant Q as Effect queue
    U->>A: entity.update
    A->>A: Lease entity
    A->>C: Run closure
    C->>Q: cx.notify() queues Notify
    C-->>A: Closure finishes
    A->>A: Return entity to its slot
    A->>A: Finish outermost update and flush
    loop Until the queue is empty
        A->>A: Release dropped entities and focus handles
        A->>Q: Pop front effect
        Q-->>A: Notify
        A->>A: Run active observers
    end
    A-->>U: update returns
```

Deferring callbacks lets observers read the changed entity after its lease
ends. The queue processes effects in first-in, first-out order, including
effects queued by callbacks in the same flush. Pending entity notifications
are coalesced by ID, and global notifications by type. Repeated `notify`
calls before an entity's pending notification runs share one effect. Once
that effect starts, a callback can queue another notification for it.

`emit` is not coalesced: each call queues its own event. Queuing does not
guarantee delivery. A subscriber dropped before dispatch, or still inactive,
receives nothing. Dropping a subscription during dispatch may still let its
callback run for that event. Releasing the emitter removes its event
listeners before processing the next effect.

`App::on_next_update` schedules a callback once in the next outermost
update's flush, so work can wait for a change without a timer. Call it
during an update. If that update queues effects, the callback runs in the
same update's flush instead, because those effects may still change state.
A callback registered during a flush waits for the next update.

In builds with `test-support`, `flush_effects` also draws dirty windows when
the queue drains, then processes any effects those draws queue. Production
windows draw on the platform's frame callback. [Frames](frames.md) explains
that path. Update nesting and effect processing are in
[app.rs](../../crates/ev-gui/src/app.rs).

## Releasing entities

`release_dropped_entities` runs at the top of each flush iteration. For each
dropped ID, it removes the entity's observers and event listeners, calls
its release listeners with `&mut T`, and then drops the value. Register a
release listener with `cx.on_release` for cleanup tied to the entity's
lifetime. Releasing one entity can drop handles to others; cleanup repeats
until there are no dropped entities left.

## How windows learn what to redraw

Views do not need to observe the models they render. `EntityMap::read`,
`lease`, and `insert` record the IDs they touch in `accessed_entities`, so
an entity created during a draw also counts as accessed by that window.
`Window::draw` clears the set at the start and records the accessed entities
near the end. `App::record_entities_accessed` maps each ID to the windows
that accessed it.

`App::notify(id)` uses this mapping. If no window accessed the entity, it
queues a `Notify`. Otherwise, it calls each window's invalidator, the object
that tracks dirty views and requests a redraw. An invalidator records the
view and, when its window is not drawing, marks the window dirty, queues a
`Notify`, and wakes the [frame clock](frames.md#the-frame-clock) if it is idle.

A window that is mid-draw records the view but neither marks the window
dirty nor queues a `Notify` for this call. Another tracked window that is
not drawing can still queue one, and an earlier pending notification can
still run. Do not rely on notifications during drawing to reach observers.
The per-window rule is in [window.rs](../../crates/ev-gui/src/window.rs).

`App::detect_accessed_entities` captures accesses inside one callback so
cached views can track dependencies. Each capture starts with an empty set:
an entity read earlier in the frame still counts if read again. Afterward
it merges captured IDs back into the frame's accessed set, even if the
callback unwinds. `capture_*` tests in [app.rs](../../crates/ev-gui/src/app.rs)
cover nested captures and panics. [View caching](frames.md#view-caching) in
Frames shows how cached views use these captures.

## Globals

A global is one value per type, stored in `globals_by_type`. Mark its type
with `impl Global for T {}`; the marker trait is in
[global.rs](../../crates/ev-gui/src/global.rs).

| Call | Behavior |
| --- | --- |
| `cx.set_global(v)` | insert or replace; queue a global notification |
| `cx.global::<G>()`, `cx.try_global::<G>()` | read; `global` panics if unset, while `try_global` returns `None` |
| `cx.update_global(\|g, cx\| ..)` | lease `G` out of the map, then restore and notify |
| `cx.default_global::<G>()` | insert `G::default()` if missing; always queue a notification |
| `cx.remove_global::<G>()` | remove the value and queue a notification; panic if unset |
| `cx.observe_global::<G>(\|this, cx\| ..)` | on `Context<T>` only; run after notifications for `G` |

During `update_global`, the global is out of the map. Calling `global` or
`update_global` on it panics; `try_global` returns `None`, and `has_global`
returns `false`. Global writes queue effects but do not establish an update
boundary themselves. Use them within an update to flush their notifications.

## Subscriptions

A `Subscription` is a handle that controls a callback's lifetime. Methods
such as `observe`, `subscribe`, `on_release`, `on_blur`, `on_app_quit`, and
`intercept_keystrokes` return one. Keep the handle to keep the callback:

- Dropping it removes the callback after any current dispatch finishes.
  A view can store subscriptions in a `Vec<Subscription>` so they live as
  long as the view.
- Calling `detach()` gives up cancellation through that handle. Detached
  entity observers and event subscribers stop when the observed entity is
  released. With `Context::observe` and `Context::subscribe`, they also
  stop when the observing entity is released.

`on_action` and `on_next_update` return nothing, so there is no subscription
to drop or detach for them.

Entity observers, event subscribers, and global observers activate through
`defer`. They miss effects ahead of their activation in the queue. Release
listeners, quit observers, keystroke interceptors, and window activation
and appearance observers activate immediately. Adding or dropping
subscriptions inside callbacks is supported: `SubscriberSet::retain`
merges additions and removes dropped subscriptions after invoking callbacks.
The handle and subscriber storage are in
[subscription.rs](../../crates/ev-gui/src/subscription.rs).

## Pitfalls and invariants

- Never read or update an entity through a handle inside its own `update`.
  Pass data down, or use `cx.defer` for a second step after the lease ends.
- Do not access a leased global through `global` or `update_global`. Use
  the value passed to the `update_global` closure.
- A window is out of `App::windows` while it updates. Updating it again
  returns `window not found`; `read_window` panics with
  `attempted to read a window that is already on the stack`.
- A mid-draw window does not queue a `Notify` for an entity it tracks.
  Only another non-drawing tracked window or a pending effect can deliver
  the notification to observers.
- Dropping the last strong entity handle makes weak upgrades fail
  immediately, but the app releases the value only during an effect flush.
