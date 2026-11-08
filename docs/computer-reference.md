# Computer control reference

This is the reference companion to [Computer control](computer.md), which you
should read first. It explains results, element references, request bounds,
and platform setup so you can distinguish dispatched input from verified
application state.

## Results, refs and bounds

An executed `computer` request returns one JavaScript Object Notation (JSON)
envelope. Success contains `data`; failure contains `error` with `code`,
`message`, `delivery`, and `retry_safe`.
Mutations usually report `delivery:"delivered_unverified"`: native dispatch
succeeded, but the tool does not establish application or business completion.
Verify with `get`, another observation, or an independent readback before
continuing. Reads and verified no-ops use `not_delivered` and `retry_safe:true`.

After partial delivery, cancellation, or a lost native reply, an action can
report `uncertain` with `retry_safe:false`. Inspect state before another
mutation. No operation automatically replays input or switches mechanisms.
A lost tool response supplies no trustworthy envelope. A rejection before tool
execution belongs to the infrastructure, not the computer result contract.

A ref such as `@GENERATION:INDEX` names an element retained from an observation
within one session, a unit of agent work owned by the ev server. Refs are
transient: `Computer` retains at most 8 snapshot generations and 4000 entries,
evicting the oldest generations first. New observations report evictions. `get`,
actions, and window discovery do not create generations. Window handles use a
separate map capped at 256 handles. Filters can omit an element's row without
removing its retained entry.

Backend or helper reset and session close invalidate native identities. A lost
observation response may have evicted earlier maps. Expired or invalid element
refs return `STALE_REF`; the tool never silently rematches by name. Observe
windows and elements again after a reset. The public failure envelope does
not expose the internal `reset` flag.

| Bound | Default and ceiling |
| --- | --- |
| Public request | 16 KiB maximum |
| String fields | `text`: 4 KiB of UTF-8; `name`, `app`, `title`, `value`: 512 UTF-8 bytes; all others: 128 UTF-8 bytes |
| Empty strings and null bytes | Null bytes (NUL) are rejected; only `set_value` accepts empty `text` |
| Snapshot depth | Default 3, maximum 20, minimum 1 |
| Search depth | Default 20, maximum 50, minimum 1 |
| Traversal visits | `max_nodes`: default and maximum 500 per observation or wait poll, minimum 1; explicit paging requires at least 2 |
| Formatted observation output | 64 KiB ceiling, with row admission reserving envelope space |
| Request deadline including lock acquisition | `timeout_ms`: default 10000 ms, maximum 30000 ms, minimum 1 ms |
| Image admission | 16 MiB input, 8192 pixels per dimension, 16 megapixels; re-encoded PNG at most 16 MiB |
| Retained identities | At most 8 snapshot generations, 4000 entries, and 256 window handles |

Limits and action-conditioned validation live in `Request::parse` and
`Request::schema` in [request.rs](../crates/ev-computer/src/desktop/request.rs).
Envelope construction, retention, and ref resolution live in `Computer` in
[mod.rs](../crates/ev-computer/src/desktop/mod.rs). Image admission lives in
[lib.rs](../crates/ev-computer/src/lib.rs).

## Observation details

`snapshot`, `find`, and `wait` accept `projection:"full"` (default) or
`"compact"`. Compact rows always include `ref`, `depth`, `role`, `name`, and
`children`. They omit only `name_truncated:false`, `value:null`, `states:{}`,
and `actions:[]`; missing fields have those defaults. Every non-null value and
known false state remains present. `get` and retained native entries stay full.

Projection happens before byte admission, so compact output can fit more rows
and permit more traversal work. It does not change ref validation, scope,
paging, or completeness. Use `max_nodes` to bound visits, including the root
and failed child attempts. Window and root validation and housekeeping are
separate: this is not a bound on every native call or a latency guarantee.

Observations report `visited`, `returned`, `complete`, `truncated`, and a
reason. Depth, node, byte, access, and time limits can make a search incomplete.
Usable refs can still appear in incomplete results; those results prove
neither absence elsewhere nor uniqueness.

An empty search returns observation fields in `error.details`, without `data`
or a new snapshot map. A search-form `wait` that expires between polls retains
the last poll's details. Counts and completeness describe that observation,
not the whole wait or permanent absence. Details may be absent if no poll
completed. A ref-form `wait` timeout names its predicates and last observed
value and states. Protected values and values over 4 KiB are omitted and
never satisfy a `value` predicate. Omission alone does not invalidate a ref;
editing depends on the element's advertised `actions`.

For flat subtree paging, `complete` describes the requested direct-child
range, not an unvisited prefix or descendants beyond depth 1. An offset beyond
the current child count returns the root without children. Inaccessible
children consume visits and advance the cursor, with the gap recorded in the
incomplete reason. Output and time limits preserve an unreturned child for
the next page. Child positions can shift while the application changes;
pages do not establish an immutable or exhaustive tree snapshot. Continue
using `next_child_offset` and the returned root ref so generation eviction
does not strand the next request.

On macOS, display labels and titles longer than 512 UTF-8 bytes end with
`...`; native identity attributes are not truncated. Returned labels carry
truncation flags. Truncated labels cannot satisfy exact matches;
`match:"contains"` searches only the retained prefix, not the omitted suffix.
Unnamed static labels use their admitted text value as the searchable name.
Editable and protected roles do not use that fallback, and values over
4 KiB remain omitted without supplying a name.

Window listing does not inspect child controls, so an unrelated window's
child-count error cannot block discovery. Inspecting the affected window can
still fail explicitly. Large public window lists report `truncated:true` at
the output budget; narrow with `wait_window` before that budget applies.
The private macOS window-list reply has a separate 2 MiB cap for at most
256 entries, including JSON escaping. Linux rejects D-Bus interprocess
communication replies over 64 KiB before body deserialization; the zbus
transport library's raw buffer has a separate 128 MiB cap. Native framework
and property calls can allocate replies before ev inspects their size.

Implementation: observation traversal in
[mod.rs](../crates/ev-computer/src/desktop/mod.rs), macOS label and window
admission in
[accessibility.swift](../crates/ev-computer/assets/accessibility.swift), and
Linux reply admission in
[atspi.rs](../crates/ev-computer/src/desktop/linux/atspi.rs).

## Keyboard input

`press` takes a `key` chord with `+`-joined names, such as `"cmd+shift+t"`.
Modifiers are case-insensitive: Cmd, Control or Ctrl, Shift, and Option or Alt.
Keys include letters, digits, mapped punctuation, Enter, Tab, Escape, Space,
arrows, Home, End, PageUp, PageDown, Backspace, Delete, and F1 through F12.
`Request::chord` in [request.rs](../crates/ev-computer/src/desktop/request.rs)
normalizes modifier aliases before dispatch.

`physical_type` injects Unicode on macOS. On X Window System version 11 (X11),
it supports mapped printable American Standard Code for Information
Interchange (ASCII), Tab, and newline.

## Drag delivery

`physical_drag` presses at `points[0]`, moves through the remaining waypoints,
and releases at the last point. Supply 2 to 16 `{x,y}` entries with finite
window-space coordinates within +/-100000. Only the down and final up are
guarded; mid-gesture receiver or geometry changes stay invisible until the
drop. A `not_delivered` waypoint is skipped and dispatch continues toward the
final release target. Successful results report nonzero `skipped_waypoints`;
failures omit it. Failure cleanup uses the last confirmed or possibly
delivered position. If the release no longer belongs to the verified window,
the drop is rejected; cleanup releases at the down anchor with `uncertain`
delivery. See `deliver` in
[sequence.rs](../crates/ev-computer/src/desktop/sequence.rs).

## Image delivery

Screenshots return one Portable Network Graphics (PNG) attachment after
storage succeeds. macOS reports `scope:"isolated_window"` for window captures
or `scope:"display"` for the main display, with its origin and logical size;
other displays are not included. X11 captures report `visible_screen_region`
or `desktop`; window crops reject detected occlusion, minimization, and
changed geometry but can include unrelated content.
Capture scope comes from [macos.rs](../crates/ev-computer/src/desktop/macos.rs)
and [x11.rs](../crates/ev-computer/src/desktop/linux/x11.rs).

`view_artifact` success includes `data.path`, `data.width`, and `data.height`,
identifying the read path and final image dimensions. `ArtifactViewer` builds
this envelope in [integrations.rs](../crates/ev-tools/src/integrations.rs).

A stored screenshot does not prove every provider receives it. Claude's
encoded history has a separate 8 MiB budget. It prioritizes recent images
that fit and substitutes explicit notes for omitted images; originals remain
in session storage. Image admission lives in
[claude.rs](../crates/ev-provider/src/claude.rs).

In [code mode](tools.md#code-mode), the `codemode` tool runs a program that can
call other tools. Screenshot attachments from successful nested calls are
forwarded even if the final expression returns only metadata. The outer
`attachments` option selects:

| Value | Forwarded attachments |
| --- | --- |
| `all` (default) | At most 32 attachments and 8 MiB in total. |
| `last` | Only the latest attachment, at most 8 MiB; no older substitute if it exceeds the bound. |
| `none` | None. |

Selection follows recorded nested-result order, not capture timestamps or
deferred recipe order. Failed calls do not replace successful attachments.
The selection still applies if the program fails or is canceled. Suppression
and bound omissions have separate notices; nested evidence remains stored.
Attachment forwarding lives in
[codemode.rs](../crates/ev-session/src/runtime/codemode.rs).

## Recording results

The separate `record` tool returns a JSON envelope, not an attachment. Its
`data` includes `path`, `size_bytes`, `requested_cap_s`, `duration_s`,
`nominal_fps`, `encoded_frames`, and `codec`. Unparsed metadata is `null` with
a note. Encoded cadence is not compositor refresh and proves no smoothness.

For a 24 s recording, the tool's rough size estimates scale to about 2 MiB at
320 by 200 points or 31 MiB at 1280 by 800 points, growing with region area.
`RecordingTools` builds these results in
[recording.rs](../crates/ev-tools/src/recording.rs).

## Held-input recovery

The executing request attempts to release held input before returning its
result. If a cleanup release fails, it returns `ACTION_FAILED` with
`delivery:"uncertain"` and resets the computer backend, invalidating handles
and refs. If the server process dies, cleanup cannot run.

Use `release_input` only after an uncertain result names held input, or when
recovering input stranded by process death. It probes global held-input
state, not just input posted by ev, so it can release controls a person is
physically holding. Coordinate with anyone using the desktop first.

1. Call `release_input` without action-specific fields. It releases at most
   40 controls in one pass and then probes again if it dispatched releases.
2. Inspect `released`, `posts_delivered`, and any `unreleased` list. A clean
   entry probe returns `already_released:true` with `not_delivered`.
3. Observe windows and elements again if recovery reports `ACTION_FAILED`
   with `uncertain` delivery. Releasable input still held after the pass, or
   held state no release can clear, resets the backend. A failure after
   confirmed releases includes `posts_delivered`.

macOS releases left and right buttons, modifiers, and reported keys. It lists
buttons beyond left and right in `unreleased`. Linux releases core buttons
1 through 5 and modifiers; other reported keys remain in `unreleased`, and
buttons 6 and above cannot be probed. Deliberately skipped input can remain
without failing the call: a pass can succeed with `unreleased`, or return a
`not_delivered` no-op if it finds only input it cannot release.

`release_input` does not promise recovery from a failing probe or native
release. Read the returned delivery evidence before any further mutation.
Recovery and cleanup live in
[recovery.rs](../crates/ev-computer/src/desktop/recovery.rs) and
[sequence.rs](../crates/ev-computer/src/desktop/sequence.rs).

## Platform setup and validation

macOS needs Xcode command-line tools to compile the lazily started
Accessibility (AX) helper, a graphical login, and Accessibility access for the
responsible application or terminal. AX observation does not require Screen
Recording. Capture and event posting have separate operating-system
permission checks. `diagnostics` requests no permission prompts.

Linux needs a graphical session, its accessibility bus, and toolkit support
for Assistive Technology Service Provider Interface (AT-SPI). Physical input
and capture require X11: input uses its XTEST extension, and focus operations
use Extended Window Manager Hints (EWMH). Global Wayland input and portal
capture return `UNSUPPORTED`; the tool does not start a consent dialog or
clipboard fallback automatically.

Install the repository's [build prerequisites](../README.md#build-and-install)
before running validation commands from its root. Default tests use fakes and
private process fixtures. Live tests are opt-in and move focus within a
disposable test application. On an idle, disposable macOS desktop, run:

```sh
cargo test -p ev-tools --test live_computer -- --ignored --nocapture --test-threads=1
```

For Linux, use a disposable environment with Xvfb (an in-memory X server),
Openbox, D-Bus, AT-SPI, GTK 3 with PyGObject, and PyQt6. Build `ev` first:

```sh
cargo build -p ev-cli
sh crates/ev-tools/tests/support/linux-live.sh
```

The [desktop.Dockerfile](../crates/ev-tools/tests/support/desktop.Dockerfile)
provides those Linux dependencies. Build it with its support directory as the
context, mount this checkout read-only at `/work`, and use a private Cargo
target volume at `/build`. Run the Linux commands in a container with `--init`
to reap applications started by desktop-entry launchers. Do not mount a host
display socket. The
[linux-live.sh](../crates/ev-tools/tests/support/linux-live.sh) script starts
its own display and exercises both toolkits.

Set `EV_COMPUTER_LIVE_ARTIFACTS` on macOS or `EV_COMPUTER_LINUX_ARTIFACTS` on
Linux to retain call envelopes, PNGs, and independent fixture readbacks. On
macOS, choose a path outside the operating system's temporary directory:
Launch Services must resolve the fixture bundle by its installed identifier.
Report platform-specific gaps separately from passing live checks; a fake or
headless test does not establish live behavior on another operating system.

Implementation: macOS helper lifecycle in
[macos.rs](../crates/ev-computer/src/desktop/macos.rs), Linux helper lifecycle
in [linux.rs](../crates/ev-computer/src/desktop/linux.rs), and X11 input,
capture, and graceful close in
[x11.rs](../crates/ev-computer/src/desktop/linux/x11.rs).
