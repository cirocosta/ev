# App and entities

All state in an ev-gui program lives in one `App`, and you reach it
through a context. This page explains the contexts you are handed, how
entities hold state, how a change reaches the screen and other
entities, and how windows and views fit in. Read it when a callback
signature confuses you, or when a view does not redraw.

The code is in [app.rs](../../crates/ev-gui/src/app.rs),
[context.rs](../../crates/ev-gui/src/app/context.rs), and
[entity_map.rs](../../crates/ev-gui/src/app/entity_map.rs).

## Contexts

A context is a reference through which code reads and changes the
`App`. Which one you get depends on where the code runs.

| Context | You get it in | Notes |
| --- | --- | --- |
| `&mut App` | `Application::run`, event listeners, `cx.defer` | The whole application. |
| `&mut Context<T>` | `cx.new`, `entity.update`, `Render::render` | Derefs to `App`. Knows the entity being built or updated. |
| `&mut AsyncApp` | `cx.spawn` futures | Holds the `App` weakly. Its methods return `Result`. |
| `&mut AsyncWindowContext` | `window.spawn` futures | An `AsyncApp` plus a window handle. |
| `&mut TestAppContext`, `&mut VisualTestContext` | tests | See [Testing](testing.md). |

All of them implement the `AppContext` trait, so `cx.new(..)`,
`entity.update(cx, ..)`, and `entity.read_with(cx, ..)` work with any
of them. The return type follows the context: a plain value for `App`
and `Context<T>`, a `Result` for the async contexts, because the app
may be gone by the time the future runs.

`Window` is not a context. Callbacks that need one receive `&mut
Window` as a separate argument next to `cx`.

Import `ev_gui::prelude::*` to bring the context and element traits
into scope.

## Entities

An entity is a value the `App` owns. You hold a handle to it. Create
one with `cx.new`, then read and change it through the handle:

```rust
struct Draft {
    text: String,
}

fn entities(cx: &mut App) -> usize {
    let draft: Entity<Draft> = cx.new(|_cx| Draft { text: String::new() });

    let len = draft.read(cx).text.len();
    draft.update(cx, |draft, cx| {
        draft.text.push('a');
        cx.notify();
    });
    len
}
```

- `Entity<T>` is a strong handle. Cloning it increments a reference
  count. When the last strong handle drops, the `App` releases the
  value at the end of the current update, after it runs the callbacks
  registered with `cx.on_release`.
- `WeakEntity<T>` (from `entity.downgrade()` or `cx.weak_entity()`)
  does not keep the value alive. Its `update` and `read_with` return an
  error with the text `entity released` once the value is gone. Capture
  a weak handle in closures and tasks that the entity itself stores, or
  the entity keeps itself alive.
- `entity.read(cx)` needs `&App` and returns `&T`.
  `entity.update(cx, |value, cx| ..)` gives `&mut T` and a
  `Context<T>`.

During `update`, ev-gui moves the value out of the entity map. If the
closure, directly or through a callback, reads or updates the same
entity again, the program panics with `cannot update <type> while it
is already being updated` (or `cannot read ..`). When you need to act
on the same entity after the current update, use `cx.defer(..)` or
spawn a task.

## Updates and effects

Every change runs inside an update. `notify`, `emit`, and `defer` do
not call anything at once: each queues an effect. When the outermost
update ends, the `App` flushes the queue in the order the effects were
queued. An effect runs `notify` observers, delivers one emitted event,
or runs one deferred callback, and can queue more effects; the flush
continues until none are left. Before each effect, the flush releases
the entities whose last strong handle dropped.

Two rules follow. Observers and subscribers never run in the middle of
your closure; they run after the outermost update returns. And an
entity has at most one notification in the queue, so calling
`cx.notify()` three times in one update runs each observer once.

| Call | Effect |
| --- | --- |
| `cx.notify()` | Tells observers of this entity, and the windows that drew it, that it changed. |
| `cx.emit(event)` | Delivers a typed event to subscribers. The entity type must implement `EventEmitter<Event>`. |
| `cx.defer(\|cx\| ..)` | Runs the closure in the flush, in its turn: after the effects queued before it and before those queued after it. |
| `cx.on_next_update(\|cx\| ..)` | Runs the closure once after the next change: in the flush of the next outermost update, or of this one if it queued effects. |
| `cx.refresh_windows()` | Marks every window dirty and bypasses view caches for one frame. |

### Observe and subscribe

`observe` reacts to `notify`. `subscribe` reacts to `emit`. This
example follows `DirectorySession::new` in
[directory_session.rs](../../crates/ev-view/src/directory_session.rs):

```rust
pub struct Back;
impl EventEmitter<Back> for DirectorySession {}

// inside cx.new(|cx| { .. }) for DirectorySession
let edits = cx.observe(&path, |this: &mut Self, path, cx| {
    if this.error.is_some() && path.read(cx).text() != this.errant {
        this.error = None;
        cx.notify();
    }
});
let keys = cx.subscribe(&path, |this: &mut Self, _, event: &EditorEvent, cx| {
    match event {
        EditorEvent::Interrupt => cx.emit(Back),
        _ => {}
    }
});
```

Both return a `Subscription`. Dropping it cancels the callback, so
store it in the observing entity (the viewer keeps fields such as
`subscriptions: Vec<Subscription>`). Call `.detach()` to keep the
callback until the observed entity is released. The compiler warns
when you ignore a `Subscription`, because dropping it at once is almost
always a bug.

The callbacks hold the observer weakly. When the observer is released,
its callbacks are removed the next time they would run.

## Globals

A global is one value per type, stored in the `App`. Implement the
marker trait `Global` for the type, then use `cx.set_global(value)`,
`cx.global::<G>()`, `cx.try_global::<G>()`, and
`cx.update_global::<G, _>(|global, cx| ..)`. `cx.global` panics with
`no state of type <type> exists` when the global is unset.
`cx.observe_global::<G>(..)` on a `Context<T>` runs when the global is
set or updated.

The viewer uses globals for process-wide services, for example
`Panes` in [layout.rs](../../crates/ev-view/src/layout.rs). Prefer an
entity when more than one instance can exist.

## Windows

`cx.open_window(options, |window, cx| root_view)` creates a window,
builds its root view, draws one frame, and returns a
`WindowHandle<V>`. `WindowOptions` has five fields: `window_bounds`,
`titlebar`, `focus`, `show`, and `window_min_size`. The default shows
and focuses the window with a system title bar. When `window_bounds`
is `None`, the window takes the active window's bounds moved down 35
pixels, or, with no active window, at most 1536 by 864 pixels centered
on the primary display.

A handle is a copyable id, not a borrow. Use
`handle.update(cx, |root, window, cx| ..)` to run code with the root
view and the `Window`. While that closure runs, the window is checked
out of the `App`; a nested `update` of the same window returns the
error `window not found`. `window.remove_window()` closes the window
when the current update ends.

`window.defer(cx, ..)`, `window.on_next_frame(..)`, and
`window.spawn(cx, ..)` are the window-scoped forms of `cx.defer`,
frame callbacks, and `cx.spawn`.

## Views

A view is an entity whose type implements `Render`:

```rust
impl Render for Counter {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().child(format!("{}", self.count))
    }
}
```

`Entity<V>` where `V: Render` is itself an element, so a parent embeds
a child view with `.child(self.child.clone())`. `AnyView` is the
type-erased form (`AnyView::from(entity)`), for collections of views
of different types.

### When a view renders again

A draw starts at the window's root view and calls `render` on every
view it reaches. A view therefore renders on every frame of its
window, unless a cached ancestor, or the view itself, is reused.

`AnyView::cached(style)` opts a view into reuse. The parent lays the
view out from `style` alone, and the frame replays the view's previous
prepaint and paint when all of these hold:

- the view's bounds, clip (content mask), and inherited text style are
  the same as in the last frame;
- neither the view nor a view nested inside it called `cx.notify()`;
- the window is not refreshing (`window.refresh()`, a resize, or
  `cx.refresh_windows()`).

`cx.notify()` on a view marks that view and every view around it as
dirty, so the path from the root to the changed view renders and its
cached siblings are reused. A cached view that renders again also
renders every view inside it, cached or not.

Warning: a cached view that reads a plain entity (one that is not a
view) does not render again when that entity notifies. The
notification marks the window dirty, but only views are tracked as
dirty. Make the view observe the entity and notify itself, as
[settings.rs](../../crates/ev-view/src/settings.rs) does:

```rust
let subscription = cx.observe(&model, |_, _, cx| cx.notify());
```

The same applies to state outside any entity, such as an `Rc<Cell<..>>`
captured by a closure: ev-gui cannot see it change. Call `cx.notify()`
on the view that shows it.

Focus and hover have their own tracking. A view that calls
`focus_handle.is_focused(window)` during render is drawn again when
focus moves, and hover styles redraw the views whose hover changed.
The tests in
[invalidation_tests.rs](../../crates/ev-gui/src/window/invalidation_tests.rs)
show both.

## Quit

`cx.quit()` asks the platform to quit. Before the app exits, it runs
the callbacks registered with `cx.on_app_quit(|cx| async { .. })`,
closes every window, and then waits up to 100 ms in total for the
futures the callbacks returned (`SHUTDOWN_TIMEOUT`). Work that must
finish needs to complete within that time; when it does not, the app
logs `timed out waiting on app_will_quit` and exits anyway.

## Related

- [Elements and layout](elements-and-layout.md): what `render` returns.
- [Async](async.md): `cx.spawn` and tasks.
- [Rendering](rendering.md): what a frame does with dirty views.
