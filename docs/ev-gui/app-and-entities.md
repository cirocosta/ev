# App and entities

This page explains how ev-gui stores state and how state changes travel.
You will learn what `App` owns, what an `Entity<T>` really is, how
`update` hands you `&mut T` and `&mut App` at once, how `notify`,
`observe`, `subscribe` and `emit` work, why their callbacks run later,
and which mistakes panic. The code is in
[app.rs](../../crates/ev-gui/src/app.rs) and
[app/](../../crates/ev-gui/src/app);
[_ownership_and_data_flow.rs](../../crates/ev-gui/src/_ownership_and_data_flow.rs)
holds upstream's tutorial of the same ideas.

## Why one owner

A UI is a graph: a sidebar knows its rows, a row calls back into the
sidebar, both watch a shared model. In Rust that usually ends in
`Rc<RefCell<..>>` everywhere and runtime borrow panics far from their
cause. gpui answers with a single owner. `App` holds every piece of
state in typed slots, and your code holds only ids with a type tag.
To touch state you must present the owner, so the borrow checker sees
one `&mut App` at a time, and the framework controls when callbacks run.

## Application and App

`Application` is the startup wrapper around `Rc<AppCell>`, a struct
wrapping a `RefCell<App>`. You configure it, then call `run`:

| Call | Effect |
| --- | --- |
| `Application::new()` | builds the app with the macOS platform; asserts the main thread |
| `Application::headless()` | the same, but `run` calls you at once and spins a bare run loop instead of `NSApplication`; windows are not blocked |
| `.with_assets(source)` | sets the `AssetSource`, also used by the SVG renderer |
| `.with_http_client(client)` | replaces the default `NullHttpClient` |
| `.run(\|cx: &mut App\| ..)` | starts the platform loop; calls you once launched |

`App` owns, among other things, `entities: EntityMap`, `windows`,
`globals_by_type`, the subscriber sets (`observers`, `event_listeners`,
`release_listeners`, `global_observers`, ...), `pending_effects`, the
keymap, the action registry and both executors.

## Entities

`cx.new(|cx: &mut Context<T>| T)` reserves a slot, runs your closure,
moves the value into the `EntityMap`, and returns an `Entity<T>`.

| Type | What it is |
| --- | --- |
| `EntityId` | a `slotmap` key, unique across the app |
| `AnyEntity` | a strong handle: id, `TypeId`, and a weak pointer to the ref counts |
| `Entity<T>` | `AnyEntity` plus `PhantomData<fn(T) -> T>`; derefs to `AnyEntity` |
| `WeakEntity<T>` | a weak handle; `upgrade()` returns `Option<Entity<T>>` |
| `Reservation<T>` | from `reserve_entity`, so you know the id before `insert_entity` |

The handle does not point at `T`. It is a reference count in
`EntityRefCounts` ([entity_map.rs](../../crates/ev-gui/src/app/entity_map.rs)):
a `SlotMap<EntityId, AtomicUsize>` behind a `parking_lot::RwLock`.
Cloning increments; dropping decrements, and the last drop pushes the
id onto `dropped_entity_ids`. The value stays in the map until the app
next flushes effects (below). A `WeakEntity` cannot resurrect it in
between: `upgrade` uses `atomic_incr_if_not_zero`, and the test
`test_entity_map_weak_upgrade_before_cleanup` pins that behavior.
Because ownership is counted, two entities holding strong handles to
each other are never released; hold back-references as `WeakEntity`.

## Leases: how update works

`entity.update(cx, |state, cx| ..)` calls `App::update_entity` (the
`Context` it builds is covered [below](#contexts-and-the-appcontext-trait)):

```rust
// app.rs, AppContext for App
self.update(|cx| {
    let mut entity = cx.entities.lease(handle);
    let result = update(&mut entity, &mut Context::new_context(cx, handle.downgrade()));
    cx.entities.end_lease(entity);
    result
})
```

`EntityMap::lease` removes the boxed value from the map and wraps it in
a `Lease<T>` on the stack. While the closure runs, the map no longer
contains that entity, so the closure can take `&mut T` and `&mut App`
together without aliasing. `end_lease` puts it back.

The price is reentrancy. Reading or updating an entity that is
currently leased finds an empty slot and panics through
`double_lease_panic`: "cannot update `T` while it is already being
updated" (or "cannot read"). A `Lease` dropped without `end_lease`
panics too, unless the thread is already unwinding.

`read` borrows in place: `entity.read(cx)` returns `&T` tied to `&App`.
`read_with(cx, |state, cx| ..)` does the same through `AppContext`.
`entity.write(cx, value)` replaces the value and notifies.
`entity.as_mut(cx)` returns a `GpuiBorrow` guard; dropping it notifies,
ends the lease and finishes the update.

## Contexts and the AppContext trait

Inside `update` and `new` you get a `Context<'_, T>`: an `&mut App`
plus the `WeakEntity<T>` it is for. It derefs to `App` and adds
entity-scoped services ([context.rs](../../crates/ev-gui/src/app/context.rs)):
`entity()`, `weak_entity()`, `notify()`, `emit()`, `spawn()`,
`listener()`, `observe*`, `subscribe*`, `on_release`, `on_app_quit`.
The `_in` variants (`observe_in`, `subscribe_in`, `spawn_in`, ...)
also hand the callback the `Window`.

The `AppContext` trait in [gpui.rs](../../crates/ev-gui/src/gpui.rs)
lets generic code (`Entity::update`, `read_with`, `new`) run on any
context. Its associated `Result<T>` says whether the operation can fail:

| Implementor | `Result<T>` | Why |
| --- | --- | --- |
| `App`, `Context<T>` | `T` | you hold the app |
| `TestAppContext`, `VisualTestContext` | `T` | tests own the app |
| `AsyncApp`, `AsyncWindowContext` | `anyhow::Result<T>` | they hold a weak app pointer ([async.md](async.md)) |

`VisualContext` adds window operations (`update_window_entity`,
`new_window_entity`, `focus`). `BorrowAppContext` gives anything that
borrows `App` `set_global`, `update_global` and `update_default_global`.

## Notify, observe, subscribe, emit

There are two ways to announce change:

- `cx.notify()` says "my state changed". Observers registered with
  `cx.observe(&entity, |this, entity, cx| ..)` run with a handle to it.
- `cx.emit(event)` sends a typed event. The emitter type must declare
  `impl EventEmitter<Event> for T {}`; subscribers registered with
  `cx.subscribe(&entity, |this, entity, event: &Event, cx| ..)` run for
  that event type only (matched by `TypeId`).

The viewer uses both. `Root` subscribes to typed page events
([root/directory.rs](../../crates/ev-view/src/root/directory.rs)), and
follows the voice hub by notifying itself on its events:

```rust
// crates/ev-view/src/root.rs
self.subscriptions
    .push(cx.subscribe(&hub, |_, _, e: &VoiceEvent, cx| {
        if *e == VoiceEvent::Changed {
            cx.notify();
        }
    }));
```

## The effect queue

`notify`, `emit`, `defer`, global writes, `refresh_windows` and entity
creation do not run callbacks. They push an `Effect` onto
`App::pending_effects`:

| Effect | Pushed by | Applied as |
| --- | --- | --- |
| `Notify` | `notify` | run `observers` of the entity |
| `Emit` | `emit` | run `event_listeners` whose event type matches |
| `NotifyGlobalObservers` | `set_global`, `global_mut`, `update_global`, ... | run `global_observers` |
| `Defer` | `defer`, observer activation | call the closure |
| `RefreshWindows` | `refresh_windows` | mark every window dirty |
| `EntityCreated` | `new` | run `observe_new` callbacks for the type |

Entity `new` and `update`, window updates, `open_window`,
`AsyncApp::update` and the test contexts' `update` all go through
`App::update`, which counts nesting in `pending_updates`.
`finish_update` flushes only when the outermost update ends and no
flush is running. (The `run` callback itself is not an update.)

```mermaid
sequenceDiagram
    participant U as your code
    participant A as App
    participant Q as pending_effects
    U->>A: entity.update (depth 1)
    A->>A: lease entity, run closure
    U->>Q: cx.notify() pushes Notify
    U->>A: other.update (depth 2), returns without flushing
    A->>A: end lease
    A->>Q: depth 1 ends, flush_effects
    loop until the queue is empty
        A->>A: release dropped entities and focus handles
        Q->>A: pop front effect
        A->>U: run observer (nested updates queue more effects)
    end
    A-->>U: update returns
```

Why defer instead of calling observers on the spot:

- **No double leases.** An observer usually updates its own entity and
  reads the one that changed. Run inline, either may still be leased up
  the stack. After the outermost update, every lease has ended. `defer`
  documents this: it lets "entities that are currently on the stack"
  return to the app.
- **Coalescing.** `push_effect` drops a `Notify` for an entity that
  already has one pending (`pending_notifications`), and the same for
  globals. Ten `notify` calls in one update run each observer once.
  `emit` is not coalesced; every event is delivered.
- **Order.** The queue is FIFO and effects queued by callbacks run in
  the same flush, so when a top-level `update` returns, all observers
  have run.

In builds with `test-support`, when the queue drains `flush_effects`
also draws every dirty window and loops again if that queued more. In
production, windows draw on the platform's frame callback instead
([frames.md](frames.md)).

## Releasing entities

`release_dropped_entities` runs at the top of every flush iteration.
For each dropped id it removes the entity's observers and event
listeners, calls its release listeners with `&mut T`, and then drops
the value. Register a release listener with `cx.on_release` for the
entity itself (as
[session/attaching.rs](../../crates/ev-view/src/session/attaching.rs)
does to free resources), `cx.observe_release(&other, ..)` for another
entity, or the `App` and `_in` variants.

## How windows learn what to redraw

Views do not need to observe the models they render. `EntityMap::read`,
`lease` and `insert` record every id they touch in `accessed_entities`,
so an entity created during a draw also counts as read by that window.
`Window::draw` clears that set when it starts and, when it ends, calls
`App::record_entities_accessed`, which maps each id to the window's
`WindowInvalidator` in `window_invalidators_by_entity`.

`App::notify(id)` then takes one of two paths. If no window read the
entity, it queues a `Notify`. If some did, it calls
`invalidate_view` on each window's invalidator, which marks the view
dirty, sets the window dirty, queues the `Notify`, and (an ev change)
wakes an idle display link. If the window is mid-draw,
`invalidate_view` records the view but neither dirties the window nor
queues the `Notify`, so observers of that entity do not run.

`App::detect_accessed_entities` captures the reads made inside one
callback; cached views use it to remember their dependencies. Upstream
computed the capture as "accessed after minus accessed before", which
missed entities already read earlier in the frame. Commit `87adcb54`
captures from an empty set and restores the union afterwards, even on
unwind; the tests at the bottom of `app.rs` cover nested captures and
panics. [frames.md](frames.md) covers the rest of the redraw path.

## Globals

A global is one value per type, stored in `globals_by_type`. Mark the
type with `impl Global for T {}` ([global.rs](../../crates/ev-gui/src/global.rs)).

| Call | Behavior |
| --- | --- |
| `cx.set_global(v)` | insert or replace; queues a global notification |
| `cx.global::<G>()` / `try_global` | read; `global` panics if unset |
| `cx.global_mut::<G>()` | `&mut G`; queues a notification |
| `cx.update_global(\|g, cx\| ..)` | leases `G` out of the map, then restores and notifies |
| `cx.default_global::<G>()` | inserts `G::default()` if missing; always queues a notification |
| `cx.observe_global::<G>(\|cx\| ..)` | runs after notifications for `G` |

The `ReadGlobal` and `UpdateGlobal` blanket traits let you write
`Cache::global(cx)` and `Cache::update_global(cx, ..)`. `update_global`
is a lease like `update`: the global is out of the map while the
closure runs, so reading or updating it again inside panics. Note that
`remove_global`'s doc comment says it does not notify observers, but
the code queues a notification.

## Subscriptions

Every `observe*`, `subscribe*` and `on_*` call returns a
`Subscription` ([subscription.rs](../../crates/ev-gui/src/subscription.rs)),
which is `#[must_use]`:

- **Drop it** and the callback is removed. Viewer types keep them in a
  `subscriptions: Vec<Subscription>` field so they live as long as the
  view.
- **`detach()` it** and the callback lives until it is removed: when
  the observed entity is released, or when the callback returns
  `false`. The `Context` variants return `false` once the observing
  entity cannot be upgraded. `Subscription::join(a, b)` combines two.

`SubscriberSet::insert` returns the subscription inert plus an
activation closure. Entity observers, event subscribers and global
observers activate through `defer`, so they miss effects that were
queued before them in the same flush. Release, new-entity and
keyboard-layout listeners activate immediately. Subscribing or
unsubscribing from inside a callback is safe: `retain` merges
subscribers added meanwhile and removes those dropped meanwhile.

## Pitfalls and invariants

- Never read or update an entity from inside its own `update`, and
  never update a global from inside its own `update_global`. Pass data
  down, or `cx.defer` the second step.
- A window is also taken out of `App::windows` while it updates.
  Updating it again returns a "window not found" error; `read_window`
  panics with "attempted to read a window that is already on the
  stack".
- `notify` from inside `render`, `prepaint` or `paint`, on an entity the
  drawing window has read, queues no `Notify`: its observers never run.
- Dropped entities are freed only at the next flush. With the
  `leak-detection` feature, `AnyWeakEntity::assert_released` reports
  leaked handles; set `LEAK_BACKTRACE` to see where each was made
  ([testing.md](testing.md)).
