# Shared UI components

`ev-view-ui` ([lib.rs](../../crates/ev-view-ui/src/lib.rs)) is the bottom
of the viewer's crate stack: the theme, icons, a few controls, the prompt
text box, read-only text selection, and the instrumentation that keeps the
viewer fast and idle. This page shows what each module offers, why it is
built the way it is, and how application code uses it.

The dependency direction is one way: `ev-view` uses `ev-view-document`,
`ev-view-editor`, and `ev-view-ui`; `ev-view-document` uses the editor and
the UI crate; `ev-view-editor` uses only the UI crate. Keep session and card
policy in the application, not here (see
[CONTRIBUTING.md](../../CONTRIBUTING.md)). The application re-exports these
modules by name in [main.rs](../../crates/ev-view/src/main.rs), so viewer
code writes `crate::theme` or `crate::editor`.

| Module | What it gives you |
|---|---|
| `theme` | light and dark palettes, fonts, type scale, formatting helpers |
| `icons` | the `Icon` enum, `icon()`, and the `Assets` source for ev-gui |
| `border` | `single`, a border painted as one quad |
| `controls` | `button`, `icon_button`, `link_button`, `row_button`, and friends |
| `editor` | `Editor`, the multi-line prompt and form text box |
| `selection` | focused, read-only selection and copy across many texts |
| `perf` | frame counters, `animate`, `span`, and `EV_VIEW_TRACE` tracing |
| `bench` | shared benchmark primitives (only with the `perf` feature) |

## Theme

[theme.rs](../../crates/ev-view-ui/src/theme.rs) holds two warm palettes
in private `LIGHT` and `DARK` constants, with named roles such as `ground`
(transcript background), `panel`, `raised`, `hover`, `border`, `text`,
`muted`, `faint`, `accent`, `link`, `code`, `bubble` (your own messages),
`added`, `removed`, `danger`, `attention`, `model`, `tool`, and diagram
roles. Callers never touch the tables: each role is a public function that
returns an `Rgba`, for example `theme::muted()`, and helpers such as
`fade(color, alpha)` derive variants.

The mental model is "the palette is a per-frame global". `set_appearance`
stores a thread-local `IS_DARK` flag, and every color function reads it when
called. [main.rs](../../crates/ev-view/src/main.rs) sets it when the window
opens and again from `observe_window_appearance`, then calls
`window.refresh()`, so the next frame redraws in the new palette. The
`EV_VIEW_THEME` environment variable (`light` or `dark`) overrides the
system appearance, which is handy for screenshots.

Two consequences follow:

- Call theme functions inside `render`. A color stored in a struct field
  keeps the old palette after the system switches appearance.
- A few colors do not depend on the palette table: `planning()` (violet)
  and `on_attention()` (white). `diagram(Role)` maps `ev_mermaid::Role`
  values onto palette roles so diagrams follow the theme too.

The module also fixes shared metrics: `SANS` and `MONO` (IBM Plex Sans and
Mono), `FONTS` (nine bundled faces, Serif included, loaded by `setup` in
the application's `main.rs`),
`BAR`, `TABS`, `TEXT`, `SMALL`, `MEASURE`, `READING_MEASURE`, and
`READING_INSET`. Formatting helpers (`local`, `ago`, `cost`, `tokens`,
`duration`, `bytes`) live here too, so every view prints times and sizes
the same way.

## Icons

[icons.rs](../../crates/ev-view-ui/src/icons.rs) bundles Lucide SVGs from
[assets/icons](../../crates/ev-view-ui/assets/icons) into the binary. The
`icons!` macro declares each `Icon` variant next to its file name, so adding
an icon is one line plus the SVG file. `icons::icon(Icon::Copy, 13.,
theme::faint())` returns an ev-gui `svg()` element tinted with the given color.
`Assets` implements `ev_gui::AssetSource`; the app installs it with
`Application::new().with_assets(icons::Assets)`. `include_bytes!` makes a
missing file a compile error, and a unit test checks that every variant
loads as SVG.

## Borders as one quad

ev-gui paints an element's border as four masked copies of its quad, and each
copy costs a bounds-tree insert in the scene. Transcript rows that hang from
a rule paint thousands of these a second.
[border.rs](../../crates/ev-view-ui/src/border.rs) offers
`border::single(element)`: it takes the border color off the element, so
the element paints no border of its own, and paints the border once,
unmasked, over the child. The widths stay on the element, so layout does
not change. It is only for elements without
opacity and without a border that changes on hover (a debug assertion checks
opacity). Cards and diffs use it, for example in
[cards.rs](../../crates/ev-view/src/cards.rs) and
[diff.rs](../../crates/ev-view/src/diff.rs).

## Controls

[controls.rs](../../crates/ev-view-ui/src/controls.rs) holds controls with
no knowledge of navigation or sessions. The functions return a
`Stateful<Div>`, so callers keep chaining ev-gui's fluent style and event
methods.

| Function | Use |
|---|---|
| `clickable(id)` | base: pointer cursor, and it swallows the mouse down so a click never starts a window drag |
| `button(id, primary)` | page button: filled when `primary`, otherwise outlined |
| `icon_button(id, icon, color)` | quiet icon button |
| `panel_toggle(id, icon, open)` | icon button with a selected fill while its panel is open |
| `link_button(id)` | link-colored text that acts in place |
| `row_button(id, height)` | a clickable pane row whose hover fill reaches past the column |
| `drag_region(id)` | moves the window on drag, zooms on double click |
| `Tip(&'static str)` | a `Render` struct, not a function: the hover label view a tooltip shows |

### Example: a button and a text field in a real form

`DirectorySession`
([directory_session.rs](../../crates/ev-view/src/directory_session.rs)) is
the "use an existing directory" form. It creates a single-line `Editor` and
subscribes to its events:

```rust
// crates/ev-view/src/directory_session.rs (abridged)
let path = cx.new(|cx| Editor::new("~/work/repo or an absolute path", cx).single_line());
// Enter and Cmd-Enter start the session; Esc leaves the form.
let keys = cx.subscribe(&path, |this: &mut Self, _, event: &EditorEvent, cx| match event {
    EditorEvent::Send | EditorEvent::Queue => this.submit(cx),
    EditorEvent::Interrupt => cx.emit(Back),
    _ => {}
});
```

Its `render` draws the field with `forms::input` and the actions with
`button` (re-exported through `crate::cards`):

```rust
// crates/ev-view/src/directory_session.rs (abridged)
.child(
    button("start-directory", false)
        .child("Start in directory")
        .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
)
```

The id (`"start-directory"`) keys the element's state and hit testing. The
form's tests find the sibling `start-general` button through its
`debug_selector` and press it with `simulate_click`. The control knows
nothing about sessions; `submit` reads `self.path.read(cx).text()` and the
view decides what to do.

## The prompt editor

ev-gui ships no text box. `Editor`
([editor.rs](../../crates/ev-view-ui/src/editor.rs)) handles wrapped
multi-line text, selection, the clipboard, input methods (marked text), and pasted images. It backs the
composer, search boxes, and form fields. The vim-style file editor
is a different component; see [documents](documents.md#the-file-editor).

It is an ev-gui entity that implements `EntityInputHandler` (for IME),
`Focusable`, and `EventEmitter<EditorEvent>`. Owners react to events
rather than keys:

| `EditorEvent` | Meaning |
|---|---|
| `Send` | Enter: send now |
| `Queue` | Cmd-Enter: send for the next turn |
| `Interrupt` | Esc: stop the running turn |
| `Complete`, `Move(isize)` | Tab and arrows while suggestions show |
| `Pasted` | an image arrived; call `take_pasted` |
| `EditDraft` | open this draft in the file editor |

Builder methods choose a mode: `single_line()` rejects newlines from typing,
paste, and input methods; `secret()` masks the text and refuses to copy it;
`with_images()` accepts image paste; `composer()` switches to the
`Editor Composer` key context. `editor::bindings()` binds the editing keys
in the `Editor` context and binds Enter, Shift-Enter, Cmd-Enter, and Escape
only in `Editor && !Composer`; the composer's send keys come from the
customizable shortcut catalog instead (see [commands](commands.md)).

Mentions are `Mention { range, key }`: an opaque identity attached to a
byte range, never parsed back out of the text, and dropped when an edit
overlaps it. Dictation runs as a reversible transaction pinned to a
generation ([editor/dictating.rs](../../crates/ev-view-ui/src/editor/dictating.rs)),
and `apply_draft` refuses to overwrite a composer whose revision changed
since the draft editor opened. The [composer](composer.md) page covers how
the application uses these.

## Selection

Answers and tool output are read-only, but you still want to drag across
paragraphs, lists, and tables and copy the result.
[selection.rs](../../crates/ev-view-ui/src/selection.rs) provides this
without making every text an editor.

The model: `selection::scope(|selection| ...)` (or `scope_as(id, ...)` for
rows of a list) builds a `Scope` element and hands its `Selection` to the
closure. Each text inside registers itself in reading order with
`selection.text(StyledText, content, Join)`. A `Join` says how it joins the
copy: `Join::BLOCK` (blank line), `Join::LINE` (line break), `Join::CELL`
(tab), or `Join::item(...)` for list markers.

Behavior worth knowing:

- Only the scopes where a press began recently are "lit" (at most 8, one
  per window that holds a selection). Other scopes draw texts as they are
  and only record them for hit tests, which keeps frames cheap. A scope
  lights again when focus returns to it without a press, as when its window
  becomes active.
- Escape clears the selection; `cmd-c` or `ctrl-c` copies when the scope
  has focus.
- `reserve` holds a place for a text whose element is not built yet, and
  `reserve_shared` for all of a scope's texts, so a virtualized column (see
  [documents](documents.md)) still copies in order. A block built later must
  reserve the texts held for it: one more shows but cannot be selected. Under a
  fold, a copy keeps only text laid out in the last frame: the fold cannot
  place the rest.
- `scope_as_search` adds document-local search highlights (`Search`);
  `Selection::dragged` lets link handlers ignore the click that ends a drag.

## Perf instrumentation

[perf.rs](../../crates/ev-view-ui/src/perf.rs) has two layers.

Counters run in every build. `perf::frame_start` counts a frame each time
the root view renders, and `perf::counters()` returns `Counters { frames,
animated }`. The idle check in
[root/idle.rs](../../crates/ev-view/src/root/idle.rs) advances a headless
window through three seconds of 16 ms frames and asserts that a window with
nothing running draws no frames.

That is why every animation goes through `perf::animate`:

```rust
// crates/ev-view/src/root/idle.rs (test view)
let pulse = Animation::new(Duration::from_secs(2)).repeat();
perf::animate(dot, "pulse", pulse, ev_gui::Styled::opacity).into_any_element()
```

`animate` wraps ev-gui's `with_animation` and counts each frame the animation
asks for (a finished one-shot stops counting). An animation left running in
an idle window then fails the check instead of quietly spending battery.
`perf::next_frame(window, view)` does the same for work spread over frames.
CONTRIBUTING requires `perf::animate` for viewer animations.

Tracing is off unless `EV_VIEW_TRACE` is set to a comma-separated list:

- `1` (or any other word): a line a second on stderr with frame counts,
  phase times (`layout`, `prepaint`, `paint`), per-view spans, and on macOS
  the frames the display showed and dropped, with their time from commit
  to the screen; `json` writes the same as JSON lines.
- `signpost`: `os_signpost` intervals for Instruments.
- `chrome:PATH`: a Chrome trace event file for Perfetto, with instructions
  retired per frame and GPU busy time.

Views mark their own spans with `let _trace = perf::span(c"session");`;
the span records when it drops. Building with the `trace` feature also
forwards ev-gui's `gui draw`, `gui present`, and `gui event` spans. With
tracing on, startup steps (fonts, window, first frame, first listing) print
once with their time since `main`. GPU time and signposts are macOS only;
[perf/unavailable.rs](../../crates/ev-view-ui/src/perf/unavailable.rs)
stubs them elsewhere.

## Bench primitives

With the `perf` feature,
[bench.rs](../../crates/ev-view-ui/src/bench.rs) supplies the pieces that
`ev-view perf` uses:

- `Case::new(name, budget_us, run)`: a named case with a p95 budget;
  `allocs_vary` and `allocs_ungated` relax the allocation gate.
- `Timer::start()` and `stop()` return a `Sample`: wall time, allocations
  from the counting allocator
  ([bench/alloc.rs](../../crates/ev-view-ui/src/bench/alloc.rs), which wraps
  mimalloc), and instructions retired.
- `window`, `draw`, `render`, and `represent` open a hidden 1440x900 window
  and time real frames through it; `close` closes it.
- `sites` (feature `alloc-sites`) samples allocation call stacks when
  `EV_ALLOC_SITES=N` is set.

[ev-view-document/src/bench.rs](../../crates/ev-view-document/src/bench.rs)
wraps `draw` and `render`, and adds `first_frames`, to wait for diagram tiles
first, so worker time is not charged to the frame. [development](development.md)
explains how to run the cases and read their results.

## Invariants

- Colors come from `theme` at render time; never hardcode a palette value in
  a view unless it is meant to ignore appearance.
- Animations use `perf::animate` or `perf::next_frame`, or the idle check
  cannot see them.
- Controls stay policy-free. If a control needs a session, it belongs in
  `ev-view`, not here.
