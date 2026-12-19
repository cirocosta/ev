# Computer control reference

This page lists what the `computer` tool returns, how long window handles
and refs live, the limits on every request, and what each platform needs
before the tool works. Read [computer control](computer.md) first for the
model of observing, acting, and delivery; this page does not repeat it.

The `computer` tool controls native desktop applications from an ev
session, through the operating system's accessibility API and, when asked
explicitly, through injected pointer and key events. It does not expose
iOS guest controls through Device Hub. See [iOS Simulator](computer.md#ios-simulator)
for device-scoped capture and input through `shell`.

## Result envelope

Every call returns one JSON object. A success has `data`; a failure has
`error`. Both carry `delivery` and `retry_safe`.

```json
{"ok": true, "action": "click",
 "data": {"delivery": "delivered_unverified", "retry_safe": false, "mechanism": "AX"}}
```

```json
{"ok": false, "action": "click",
 "error": {"code": "STALE_REF", "message": "snapshot expired; take a new snapshot",
           "delivery": "not_delivered", "retry_safe": true}}
```

Both are examples of the shape. In an error, `retry_safe` is `true` only
when `delivery` is `not_delivered`. An error can also carry `details`
(search counts, described below) and `posts_delivered` (input events
confirmed before a physical action failed). `action` is `null` when the
request named no known action.

| Code | Meaning |
| --- | --- |
| `INVALID_ARGS` | The request failed validation. Nothing ran. |
| `UNSUPPORTED` | The platform, toolkit, or control cannot do this. |
| `PERMISSION_DENIED` | An operating system permission is missing. |
| `NO_DESKTOP` | No graphical session, accessibility bus, or X11 display. |
| `WINDOW_NOT_FOUND` | Unknown or expired window handle, or the window is not visible. |
| `STALE_REF` | The ref, its generation, or its window is gone or changed. |
| `ELEMENT_NOT_FOUND` | A complete search matched nothing. |
| `LIMIT_EXCEEDED` | A bound on this page was hit, or a search stopped early with no match. |
| `AMBIGUOUS` | More than one native window matches the target. |
| `APP_NOT_FOUND` | `launch` found no installed application for `app`. |
| `TIMEOUT` | `timeout_ms` elapsed. |
| `CANCELLED` | The turn was interrupted. |
| `ACTION_FAILED` | The native call failed, or a guard rejected it. |
| `INTERNAL` | The helper process or ev itself failed. |

When a timeout or cancellation interrupts a call into the native helper,
ev terminates the helper and discards every window handle and ref of the
session. The same happens when a physical action cannot release an input
it pressed (`held state uncertain`). The next call starts a new helper;
begin again from `windows`.

## Windows and handles

`windows` and `wait_window` return rows with `window` (the handle),
`app`, `title`, `title_truncated`, and `bounds` (`x`, `y`, `width`,
`height`). The result also has `evicted_windows`, `complete`,
`truncated`, and `reason`. A `windows` result also has `listing`, an id
for the set of windows it read.

Two instances of one application share `app` and often `title`. The
row's `pid` (the owning process) and `app_path` tell them apart.
`app_path` is the app bundle on macOS when the process has one, else its
executable; on Linux it is the executable that `/proc/<pid>/exe` names,
also after a rebuild replaced the file. On Linux, `pid` is the process
that owns the window's accessibility bus connection. A row omits either
field when the platform does not report it, and omits `app_path` when it
exceeds 1024 bytes or is not UTF-8.

A session keeps at most 256 handles. Listing a new window when the table
is full evicts the oldest handle and names it in `evicted_windows`. A
listing reads at most 256 windows. `wait_window` returns the windows that
satisfy every filter it was given. `match` on `wait_window` is `exact`
(the default) or `contains`, which ignores case; it applies to `app`,
`title`, and `app_path`. `pid` compares exactly.

`newer_than` takes a `listing` id and keeps only windows that listing
did not read, such as the window of an application launched after it.
Every window the listing read counts, including rows that the output
limit left out. A session keeps the last four listings. An unknown or
older listing fails with `STALE_REF`, and so does every listing after a
helper reset, because the new helper gives every window a new native
identity.

Physical actions in window space compare the window's current bounds
with the bounds from the last listing. After a window moves or resizes,
call `windows` again before the next `physical_click`, `physical_drag`,
or `physical_scroll`.

## Observation results

`snapshot`, `find`, and the search form of `wait` return:

| Field | Meaning |
| --- | --- |
| `generation` | Identifier shared by every ref in this result. |
| `evicted_generations` | Older generations dropped to make room. Their refs are stale. |
| `nodes` | The rows. |
| `visited`, `returned` | Controls walked, and rows returned. |
| `complete`, `truncated` | Whether the walk covered everything in scope. |
| `reason` | Why it stopped early: `depth_limit`, `node_limit`, `output_limit`, `TIMEOUT`, `CANCELLED`, or the error code of a child that could not be read. Otherwise `null`. |
| `child_offset`, `next_child_offset` | Paging only. `next_child_offset` is `null` after the last child. |

A truncated result can still hold valid refs. `complete` describes the
walk; it does not say that a returned match is the only one.

Each row has `ref`, `depth`, `role`, `name`, `children`,
`name_truncated`, `value`, `states`, and `actions`. With
`projection: "compact"`, a row omits `name_truncated` when false, `value`
when null, and `states` or `actions` when empty. `get` always returns the
full form, plus `app`, `title`, `title_truncated`, and `bounds`.

- `name` is cut at 512 bytes and then ends in `...`, with
  `name_truncated: true`. An `exact` match never matches a truncated
  name; `contains` searches the part that was kept.
- `role` is a lowercase name with underscores, such as `button`,
  `check_box`, `text`, `menu_item`, or `window`. The names come from the
  platform, so the same kind of control can have different roles on macOS
  and Linux. Read them from a `snapshot` before you use `role` in `find`.
  A `role` filter follows `match` like `name` does: exact by default.
- `value` is `null` for a protected field (a password field) and for a
  value over 4096 bytes. `type` and `set_value` on a protected field fail
  with `UNSUPPORTED`.
- `states` holds booleans for the states that apply: `enabled`,
  `visible`, `checked`, `expanded`, `selected`, `focused`. The `state`
  filter takes one of these names, or the name with a leading `!` for
  false. A control that does not report the state never matches.
- `actions` lists the semantic actions the control supports.

`mode` on `snapshot` is `skeleton`, `subtree`, or `interactive`.
`subtree` starts at `root`, a ref from the same window. `interactive`
returns only rows that have children or an action other than
`focus_element` and `scroll_into_view`.

To page through a control with many direct children, send `snapshot`
with `mode: "subtree"`, `root`, and `child_offset: 0`, then repeat with
each `next_child_offset`. Paging reads one level (`depth` must be 1) and
needs `max_nodes` of at least 2.

When `find` matches nothing, it fails. The code is `ELEMENT_NOT_FOUND`
after a complete walk, and `LIMIT_EXCEEDED`, `TIMEOUT`, `CANCELLED`, or
`PERMISSION_DENIED` after an incomplete one. `details` carries `visited`,
`returned`, `complete`, `truncated`, and `reason`.

`wait` polls about every 40 ms under one `timeout_ms`. The search form
returns the first observation that has a match. The ref form reads that
one control on each poll and returns its node data when `value` (compared
with `match`) and `state` both hold; it accepts no search fields. A
changed control fails at once with `STALE_REF`. On timeout, `details` or
the message describes the last poll only.

## Action results

A successful action returns `delivery` and `retry_safe`, described in
[computer control](computer.md), and these fields when they apply:

| Field | Meaning |
| --- | --- |
| `mechanism` | How the request was dispatched, for example `AX`, `CGEvent`, `X11 XTEST`, `LaunchServices`, or `GIO desktop entry`. |
| `posts_delivered` | Physical actions and `release_input`: the number of input events that were confirmed. |
| `cleanup` | Physical actions: `complete` when every button and key that the action pressed was released. |
| `pointer_moved` | `true` for `physical_click`, `physical_drag`, and `physical_scroll`; `false` for `press` and `physical_type`. |
| `skipped_waypoints` | `physical_drag`: waypoints that were not delivered while the drag continued. Absent when there are none. |
| `unverified_drop` | `physical_drag` with `unverified_drop: true`: `true`, because ev released the button without checking that the drop point belongs to the window. Absent otherwise. |
| `already_satisfied`, `at_boundary` | The action dispatched nothing because the control was already in the requested state. |
| `released`, `unreleased`, `already_released` | `release_input`: the inputs it released, the held keys it reports but does not release, or a clean probe. |

## Screenshots

`screenshot` attaches a PNG named `Computer screenshot` and returns its
geometry. ev re-encodes the capture, which removes metadata.

| Field | Meaning |
| --- | --- |
| `scope` | macOS: `isolated_window` or `display`. Linux: `visible_screen_region` or `desktop`. |
| `origin` | Screen position of the image's top-left corner. |
| `logical_width`, `logical_height` | Size in the unit of `coordinate_space`. |
| `coordinate_space` | `screen_points` on macOS, `screen_pixels` on Linux. |
| `pixel_width`, `pixel_height` | Size of the PNG. |
| `pixels_per_point_x`, `pixels_per_point_y` | Divide an image pixel by this to get a point for `physical_click`. Always 1 on Linux. |
| `timestamp_unix_ms` | Capture time. |

On macOS, a window capture contains that window alone, and a capture
without `window` covers the main display only. On Linux, a window capture
is a crop of the screen where the window is, so it can show other
windows that overlap it. A capture fails with `STALE_REF` when the window
geometry changes during it.

## Limits

| Item | Bound |
| --- | --- |
| Request size | 16 KiB of JSON |
| `timeout_ms` | 1 to 30000, default 10000 |
| `text` | 4096 bytes |
| `app_path` | 1,024 UTF-8 bytes |
| `name`, `app`, `title`, `value` | 512 bytes each |
| Other string fields | 128 bytes each |
| `depth` | `snapshot`: default 3, maximum 20. `find` and `wait`: default 20, maximum 50 |
| `max_nodes` | 1 to 500 controls visited per observation or per poll, default 500 |
| Rows in one result | about 60 KiB of JSON |
| `steps` | 1 to 10, default 1 |
| `count` (clicks) | 1 or 2, default 1 |
| `points` | 2 to 16 waypoints |
| `x`, `y` | finite, within +/-100000 |
| Retained refs | 8 generations, 4000 entries in total |
| Window handles | 256 |
| Screenshot | 16 MiB, 8192 pixels per side, 16 megapixels |
| `release_input` | 40 releases per call |

Strings must not be empty or contain a NUL byte; the one exception is an
empty `text` for `set_value`. A `null` field or a field that the action
does not take fails with `INVALID_ARGS`.

## Keys

`press` takes one key with up to four distinct modifiers, joined by `+`.
Case does not matter.

| Kind | Names |
| --- | --- |
| Modifiers | `Cmd`, `Shift`, `Option` or `Alt`, `Control` or `Ctrl` |
| Named keys | `Enter`, `Tab`, `Escape`, `Space`, `Backspace`, `Delete`, `Home`, `End`, `PageUp`, `PageDown`, `Left`, `Right`, `Up`, `Down`, `F1` to `F12` |
| Characters | letters, digits, and ``- = [ ] \ ; ' , . / ` `` |

## macOS setup

- Install the Xcode command-line tools. On the first `computer` call, the
  server compiles a small Swift helper with `/usr/bin/xcrun swiftc` into
  a private temporary directory and reuses it until the server exits.
- Grant Accessibility. Without it, calls fail with `PERMISSION_DENIED`
  and `grant Accessibility to ev's responsible terminal/app; no prompt
  was requested`.
- Grant Screen Recording for `screenshot` and `record`. Reading controls
  does not need it. Without it, `screenshot` fails with `grant Screen
  Recording for capture; no prompt requested`.
- Physical actions and `release_input` also need permission to post
  events; without it they fail with `event posting permission
  unavailable`.

ev never opens a permission prompt. Ask the model to run `diagnostics`:
its `permissions` object reports `accessibility`, `screen_capture`,
`post_events`, and `gui_session` as booleans.

`launch` takes a bundle identifier, such as `com.apple.TextEdit`, and
starts it with `/usr/bin/open -b`. `close_app` asks the application that
owns the window to quit. Screenshots use `/usr/sbin/screencapture`.

## Linux setup

- Run the server inside a graphical login session. Without a session
  D-Bus, calls fail with `no session bus; run in a graphical login
  session`.
- Enable the accessibility bus (AT-SPI). Without it, calls fail with
  `accessibility bus unavailable; enable toolkit accessibility`.
- Use X11 for physical actions, `press`, `screenshot`, `focus_window`,
  and `close_app`. When `XDG_SESSION_TYPE` is `wayland`, they fail with
  `global Wayland input/capture is unavailable; no portal session was
  requested`. Input injection uses the XTEST extension.
- Install `gio` for `launch`.

`diagnostics` reports `session_type`, `accessibility_bus_connected`, and
an `x11` object with `connected` and `xtest_available`.

Platform differences to expect:

- `launch` takes a desktop-entry filename such as `org.gnome.gedit.desktop`
  and looks for it in the `applications` directories of `XDG_DATA_DIRS`
  and `XDG_DATA_HOME`.
- `close_app` sends `WM_DELETE_WINDOW` to the one window, and fails with
  `window has no graceful close protocol` when the window lacks it.
- `focus_window` and the `window` guard on `press` and `physical_type`
  rely on the window manager's `_NET_ACTIVE_WINDOW`.
- `type` needs a GTK or Qt application; others fail with `unknown toolkit
  text units; use explicit physical_type`.
- `scroll` needs a ref to a scrollbar control.

## Source

- [request.rs](../crates/ev-computer/src/desktop/request.rs): actions,
  required and optional fields, bounds, and the schema.
- [mod.rs](../crates/ev-computer/src/desktop/mod.rs): handles, refs, the
  tree walk, and the envelope.
- [sequence.rs](../crates/ev-computer/src/desktop/sequence.rs) and
  [recovery.rs](../crates/ev-computer/src/desktop/recovery.rs): physical
  event delivery, cleanup, and `release_input`.
- [macos.rs](../crates/ev-computer/src/desktop/macos.rs) with the Swift
  helper in [assets](../crates/ev-computer/assets), and
  [linux.rs](../crates/ev-computer/src/desktop/linux.rs).
- [tools.rs](../crates/ev-live/src/row/tools.rs): the wording the
  viewer shows for each action.
- [CONTRIBUTING.md](../CONTRIBUTING.md): the surfaces to update together
  when the tool changes.
