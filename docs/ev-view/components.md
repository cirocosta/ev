# Shared UI components

The viewer is ev's macOS desktop app. Its `ev-view-ui` crate provides
shared user interface (UI) pieces for viewer surfaces (panes, rows, and
forms): colors, icons, controls, text input, selection, and performance
instrumentation. Read the [Viewer overview](README.md) first, and
[Elements](../ev-gui/elements.md) for the ev-gui building blocks.

## Mental model

A session is one unit of agent work, owned by the ev server, not the viewer.
Shared components handle presentation and interaction; keep session policy
(what a click or submit does) in the `ev-view` application crate.

The viewer has five crates: `ev-view`, `ev-view-document`, `ev-view-editor`,
`ev-view-terminal`, and `ev-view-ui`. The other four depend on `ev-view-ui`,
which depends on none of them. Among viewer crates, the editor and terminal
depend only on it. [The crate map](README.md#the-crate-map) shows the stack.
[main.rs](../../crates/ev-view/src/main.rs) imports modules from `ev-view-ui`
at the application crate root, so application code uses paths such as
`crate::theme` and `crate::icons`.

The public modules in [lib.rs](../../crates/ev-view-ui/src/lib.rs) are:

| Module | What it provides |
| --- | --- |
| `theme` | Light and dark palettes, fonts, shared metrics, and formatting helpers |
| `icons` | The `Icon` enum, `icon()`, and the `Assets` source for ev-gui |
| `border` | `single`, a border painted as one quad |
| `controls` | Buttons, focus traversal, tooltips, and a prepaint hook (after layout, before paint) |
| `editor` | `Editor`, the multiline prompt and form text input |
| `selection` | Read-only selection and copy across multiple texts |
| `perf` | Frame counters, counted animations, spans, and tracing |
| `bench` | Benchmark primitives, enabled by the `perf` feature |

## Theme

[theme.rs](../../crates/ev-view-ui/src/theme.rs) defines private `LIGHT` and
`DARK` palettes. The feed (the viewer surface showing one session) uses
`ground()` for its background; `panel()` colors side panes. `text()`,
`muted()`, and `accent()` also return `Rgba` colors. `fade(color, alpha)`
derives translucent variants. `diagram(role)` returns the color for a part
of a rendered Mermaid diagram, identified by an `ev_mermaid::Role`.

`set_appearance` stores the window's palette choice in thread-local state.
`EV_VIEW_THEME=light` or `EV_VIEW_THEME=dark` overrides it.
[main.rs](../../crates/ev-view/src/main.rs) sets it when the window opens and
refreshes on appearance changes; color functions read it during rendering.

```mermaid
flowchart LR
    A["Window appearance"] -->|selects| B["set_appearance"]
    E["EV_VIEW_THEME"] -->|overrides| B
    B -->|stores| C["Thread-local palette choice"]
    C -->|read by| D["Theme functions during render"]
    D -->|supply colors for| F["Redrawn window"]
```

Call theme functions inside `render`: a color stored in a struct field
keeps the old palette after an appearance change. A few colors sit outside
the palette table: `planning()` is violet and `goal()` is teal, both chosen
by `is_dark()`, while `on_attention()` is always white.

Shared fonts are `SANS` (IBM Plex Sans) and `MONO` (IBM Plex Mono).
`FONTS` bundles nine faces, including IBM Plex Serif; `setup_fonts` in
[main.rs](../../crates/ev-view/src/main.rs) registers them at startup.
Metrics cover bar heights and control insets (`BAR`, `TABS`, `CHROME`),
text sizes (`TEXT`, `SMALL`, `ACTIVITY_TEXT`), and column widths and insets
(`MEASURE`, `READING_MEASURE`, `READING_INSET`). Helpers such as `local`,
`ago`, `cost`, `tokens`, `duration`, and `bytes` format times, costs, and sizes.

## Icons

[icons.rs](../../crates/ev-view-ui/src/icons.rs) bundles Lucide Scalable
Vector Graphics (SVG) files into the binary. The `icons!` macro declares
each `Icon` variant beside its filename. To add an icon, add the variant
mapping and its SVG file in `crates/ev-view-ui/assets/icons`.

`icons::icon(Icon::Copy, 13., theme::faint())` returns an ev-gui `svg()`
element tinted with the supplied color. Install its `Assets` source with
`Application::new().with_assets(icons::Assets)`. It implements
`ev_gui::AssetSource`; `include_bytes!` makes missing files compile errors.
The `every_icon_loads` test checks each variant's bytes start with `<svg`.

## Borders as one quad

A quad is a rectangular drawing primitive. The `border::single(element)`
wrapper in [border.rs](../../crates/ev-view-ui/src/border.rs) paints a border
as one unmasked quad over the child. ev-gui normally paints four copies, each
masked (clipped) to one side. Each copy inserts into the scene's bounds
tree, a spatial index ([Rendering](../ev-gui/rendering.md)). One quad
reduces that work for redrawn rows. The wrapper removes the child's border
color but leaves its widths in place, preserving layout.

Use it only when the element has no opacity and its border does not change
on hover. A debug assertion checks the opacity restriction. Application
examples are in [cards.rs](../../crates/ev-view/src/cards.rs) and
[diff.rs](../../crates/ev-view/src/diff.rs).

## Controls

The button builders in [controls.rs](../../crates/ev-view-ui/src/controls.rs)
provide appearance and pointer behavior; you attach what a click does.
They return a `Stateful<Div>` (an ev-gui `div` with an element ID), so you
can chain ev-gui style and event methods.

| Helper | Use |
| --- | --- |
| `clickable(id)` | Pointer cursor and mouse-down propagation stop, so the press does not start a window drag |
| `button(id, primary)` | Filled page button when `primary`, otherwise outlined |
| `icon_button(id, icon, color)` | Quiet icon button |
| `panel_toggle(id, icon, open)` | Icon button with a selected fill while open |
| `link_button(id)` | Link-colored text that acts in place |
| `row_button(id, height)` | Clickable pane row with hover fill extending past the column |
| `drag_region(id)` | Window movement on drag and title-bar double-click behavior |
| `Tip(&'static str)` | A `Render` struct for a tooltip's label view |
| `tab_navigation(event, window, cx)` | Key handler: Tab and Shift-Tab move focus and stop propagation |
| `plain_tab_navigation(event, window, cx)` | The same, unless Cmd, Ctrl, or Option makes it another shortcut |
| `on_prepaint(child, hook)` | Returns `OnPrepaint`, calling the hook with child bounds before each child prepaint |

## The prompt editor

`Editor` in [editor.rs](../../crates/ev-view-ui/src/editor.rs) handles
wrapped multiline text, selection, the clipboard, input method editor
(IME) composition, and pasted images. It backs the composer (the viewer's
message input), search fields, and forms. The vim-style file editor is a
different component, described in [Documents](documents.md#the-file-editor).

`Editor` is an ev-gui entity, a state object managed by the application
context. It implements `EntityInputHandler` for input methods, `Focusable`,
and `EventEmitter<EditorEvent>`. Owners subscribe to requests rather than
hardcoding keys:

| `EditorEvent` | Request for the owner |
| --- | --- |
| `Send`, `Queue` | Submit or queue input, interpreted by the owner |
| `Interrupt` | Interrupt work or leave the input's context |
| `Complete`, `Move(isize)` | Accept or move through suggestions |
| `Pasted` | Retrieve queued images with `take_pasted` |
| `EditDraft` | Open the composer's draft in the file editor |

After `EditDraft`, the owning view uses `draft_snapshot()` to retain the
revision and text, then `apply_draft` to write edits back. Replacement fails
if the composer changed or IME composition is active.

Builders configure behavior and a key context, which chooses the bindings
that apply while the editor has focus:

- `single_line()` rejects an entire typed, pasted, or input-method
  insertion if it contains a control character, including a newline or tab.
- `secret()` masks text and refuses to copy it.
- `with_images()` accepts images only when the clipboard item has no text.
  Text takes precedence when both are present.
- `composer()` selects the `Editor Composer` key context; `find_input()` selects
  `Editor Find`. These modes exclude each other: the later call wins.
  Without either, the key context is `Editor`.

The [Where the bindings live](commands.md#where-the-bindings-live) table
lists the editing and submission keys for each context.

For a concrete owner, read `DirectorySession` in
[directory_session.rs](../../crates/ev-view/src/directory_session.rs).
It observes and subscribes to a single-line `Editor`, retaining both
`Subscription`s in the `_edits` array. Dropping them unsubscribes. Abridged:

```rust
let keys = cx.subscribe(
    &path,
    |this: &mut Self, _, event: &EditorEvent, cx| match event {
        EditorEvent::Send | EditorEvent::Queue => this.submit(cx),
        EditorEvent::Interrupt => cx.emit(Back),
        _ => {}
    },
);
```

A mention is an `@kind:label` token inserted by the owning view, such as a
project selected in a new session. `Mention { range, key }` attaches an
opaque key to its byte range. The editor never parses the key from text
and drops the mention when an edit overlaps it. Read
[Mentions in a new session](composer.md#mentions-in-a-new-session).

## Selection

[selection.rs](../../crates/ev-view-ui/src/selection.rs) lets a reader select
and copy across read-only paragraphs, lists, and tables, which have no editor.

`selection::scope(|selection| ...)` builds a `Scope`, a selection boundary,
and passes its `Selection` to the closure. Use `scope_as(id, ...)` for list
rows with stable identities. Register each text in reading order with
`selection.text(StyledText, content, Join)`. A `Join` controls copied
separators: `BLOCK` inserts a blank line, `LINE` a line break, `CELL` a tab,
and `item(...)` supplies list markers.

- A press lights its scope, as does returning focus, for example when its
  window becomes active again. A lit scope paints selection highlights;
  other scopes record text for hit tests. To bound highlight work, a
  thread-local list keeps the eight most recently lit scope IDs; lighting
  a ninth drops the oldest.
- Escape clears the selection. Cmd-C or Ctrl-C copies while the scope has
  focus. `Selection::dragged` lets links ignore the click ending a drag.
- `reserve` holds a text's place before its element exists;
  `reserve_shared` supplies a full immutable text index for a virtualized
  surface, which builds only visible elements. Rebuild a later block inside
  `selection.refill(range, ...)` to use its reserved slots. With a shared
  index, text exceeding those slots appears but cannot be selected.
- A fold clips content to a collapsed height, such as a shortened preview,
  rather than merely scrolling it out of view. Use `clip_height` for a
  local height or `clip_bounds` for an ancestor's fold. Within that fold,
  copying keeps only text laid out in the last frame. Unlaid-out text has
  no geometry to test against the fold.
- `scope_as_search` adds document-local search highlights through `Search`.

## Perf instrumentation

[perf.rs](../../crates/ev-view-ui/src/perf.rs) provides always-on counters
and opt-in tracing. `perf::frame_start` counts each root-view render;
`perf::counters()` returns `Counters { frames, animated }`. Read [A real
example: the idle check](../ev-gui/testing.md#a-real-example-the-idle-check)
for how headless tests use these counters.

Use `perf::animate` for animations and `perf::next_frame(window, view)` for
work spread over frames. Both count requested animation frames; a finished
one-shot animation stops counting. The `animations_are_counted` test in
[idle.rs](../../crates/ev-view/src/root/idle.rs) rejects direct
`with_animation(` and `request_animation_frame(` calls under
`crates/ev-view/src`, except in `idle.rs` and comment lines.

Tracing is off unless `EV_VIEW_TRACE` is set. It can include graphics
processing unit (GPU) telemetry. Its comma-separated outputs are:

| Value | Output |
| --- | --- |
| `1` or an unrecognized word | Text summaries on stderr: frame counts, phase times, view spans, and macOS display reports |
| `json` | Summaries as one JSON object per line on stderr |
| `signpost` | macOS `os_signpost` intervals for Instruments |
| `chrome:PATH` | Chrome trace event file for Perfetto, including frame instruction counts and GPU busy time when available |
| `presentations` | With an opened `chrome:PATH`, submission and callback records for each drawable (the Metal image rendered for presentation) in that trace |

A successfully opened `signpost` or `chrome:PATH` turns off stderr
summaries unless you also list `json`, `1`, or any unrecognized word.
Summaries flush at most once per 1 s when frames end or spans drop, not on
a periodic timer. An idle window prints nothing. Presentation records are
diagnostics, not proof of changing pixels or a measurement of GPU execution.
Zero timestamps from macOS presentation callbacks mean unavailable data.
Loss counters report discarded diagnostic records; a submission without
its matching callback (or the reverse) indicates incomplete coverage.
Records drain with later activity, so quitting or becoming idle can leave
the tail undrained.

Use `let _trace = perf::span(c"session");` to time a view's work until the
span drops. The `trace` feature also forwards ev-gui's `gui draw`,
`gui present`, and `gui event` spans. Startup records appear once per step:
`app`, `fonts`, `window`, `first frame`, `listing`, and `sessions drawn`.
Text mode prints `ev-view startup: STEP at N.Nms`; JSON mode writes one
object per step.

GPU time and signposts are macOS-only, with stubs in
[unavailable.rs](../../crates/ev-view-ui/src/perf/unavailable.rs) elsewhere.
Instruction counts in [cpu.rs](../../crates/ev-view-ui/src/perf/cpu.rs) are
zero off macOS or when the counter read fails.

## Bench primitives

With the `perf` feature,
[ev-view-ui/bench.rs](../../crates/ev-view-ui/src/bench.rs) supplies primitives
for the viewer's `ev-view perf` benchmark command.
[Performance runs](development.md#performance-runs) covers usage and gate rules.
The primitives are:

- `Case::new(name, budget_us, run)` defines a case and its 95th-percentile
  (p95) time budget. By default, the runner checks allocation and instruction
  counts against a recorded baseline and can fail on excessive growth.
  `allocs_vary(fraction)` sets allocation tolerance (default 1%); instruction
  tolerance is the larger of that fraction and 10%. `allocs_ungated()`
  reports counts without failing for work split across frames by a time budget.
- `Timer::start()` followed by `stop()` returns a `Sample` with elapsed
  time, thread-local allocation counts, and instruction counts. The
  counting allocator in [alloc.rs](../../crates/ev-view-ui/src/bench/alloc.rs)
  wraps mimalloc.
- `window` opens a hidden 1440 by 900 px window. `draw` times a frame;
  `render` also renders it offscreen and records GPU time; `represent`
  renders the last scene again without drawing a new frame. `close` closes
  the window.
- `sites`, enabled by `alloc-sites`, samples allocation call stacks when
  `EV_ALLOC_SITES=N` selects every Nth allocation.

The wrappers in
[ev-view-document/bench.rs](../../crates/ev-view-document/src/bench.rs)
wait for diagram layouts and raster tiles (pixel images) that background
tasks are still making, then start the `draw` and `render` timers. Their
samples exclude that background time. `first_frames` instead times opening
each hidden window and drawing its first frame, including that wait.

## Pitfalls and invariants

- Read theme colors during rendering, not when constructing a view.
- Use `perf::animate` or `perf::next_frame`, not `with_animation` or
  `request_animation_frame`; `animations_are_counted` enforces this.
- Keep controls policy-free; session behavior belongs in `ev-view`.
