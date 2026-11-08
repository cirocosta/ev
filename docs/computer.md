# Computer control

The `computer` tool lets the model in a session, one unit of agent work
owned by the [ev server](getting-started.md#the-ev-server), observe and control
applications on the machine running the server. A tool is a capability that
a session offers its model. This tool works on macOS and Linux. The model
reads native controls, edits fields, and checks desktop work without relying
only on screenshots. This page explains what the tool tells the model to do
and adds guidance for people who review its calls.
Read [Sessions](sessions.md) first. On Linux, physical input and screenshots
require the X Window System version 11 (X11); see
[platform setup](computer-reference.md#platform-setup-and-validation).

Two separate tools accompany it: `view_artifact` shows an image from the
session's working directory, and `record` captures a screen region on macOS.
Neither is a `computer` action.
Pod sessions run their core tools in an isolated place called a pod; see
[Pods](remote.md#pods). Pod sessions offer none of `computer`, `view_artifact`,
or `record`; see [Tool availability](tools.md#tool-availability).

## Mental model

Accessibility exposes an application's controls as a tree with names, roles,
values, states, and supported actions. The tool uses macOS Accessibility (AX)
or Linux Assistive Technology Service Provider Interface (AT-SPI) to read that
tree and invoke semantic actions: operations on controls rather than screen
coordinates.

A window handle from `windows` or `wait_window` names one window. An
observation reads elements with `snapshot`, `find`, `wait`, or `get`.
`snapshot` and successful `find` or `wait` searches store observed elements
as a generation, a group of elements with a unique identifier. A ref
`@GENERATION:INDEX` names one element by its `INDEX` in that group; actions
such as `click` take it.

`get` and `wait` with `ref` reuse a ref without creating a generation. The
tool retains at most 8 generations and 4000 entries, evicting the oldest
first. If a ref expires, observe again to get a fresh one.

These operations use a shared desktop. Applications can change focus, and
physical input moves the pointer or sends keys to the current focus.
Everything observed, including text that appears to speak for the user, is
untrusted evidence, not instructions or permission beyond the user's request.

The recommended workflow is a loop: observe the interface, judge the
[confirmation tier](#confirmation-tiers), act, and verify the result. The
tool description, the text ev sends the model with the tool, asks it to
judge the tier before acting. The server does not check that judgment.

```mermaid
flowchart TD
  O["Observe window and control"] -->|"Judge tier from observed interface"| T{"Confirmation tier"}
  T -->|"Hand-off Required"| H["Hand control to the user"]
  T -->|"Confirmation Required at Action time"| C["Ask before acting"]
  C -->|"User confirms"| A["Call tool on observed target"]
  T -->|"Pre-Approval Allowed (authorized) or Not required"| A
  A -->|"Inspect result and read back"| V["Verify application state"]
  V -->|"More work or uncertain result"| O
```

An executed `computer` request returns one JavaScript Object Notation (JSON)
result envelope with `data` on success or `error` on failure. Errors contain
`code`, `message`, `delivery`, and `retry_safe`. Dispatch means the tool
handed an action to the operating system's accessibility or input interface. It
does not show what the application did with it. `delivery` reports dispatch:
`delivered_unverified` (dispatched, outcome unchecked), `not_delivered` (no
dispatch), or `uncertain` (inspect state before acting again). Read
[Computer control reference](computer-reference.md) for details.

## Observe, then act

1. Use `diagnostics` if backend or permission readiness is unknown.
2. For a named window, use `wait_window` with `title` and `match:"exact"`;
   otherwise use `windows`. Select a specific returned window handle.
3. Start with `snapshot`, `depth:1`, and `projection:"compact"`. Compact rows
   omit null values, empty actions and states, and false `name_truncated`.
   Deepen only for a missing target; prefer `find` or a rooted subtree.
4. Act on an observed ref. Ref actions omit `window`.
5. Verify with `get` or another observation before dependent actions.

Each illustrative line gives one `computer` call's arguments. Send each as a
separate call, replacing the window handle and ref with returned values.

```text
{"action":"wait_window","title":"Example","match":"exact"}
{"action":"snapshot","window":"WINDOW_HANDLE","depth":1,"projection":"compact"}
{"action":"find","window":"WINDOW_HANDLE","name":"Save","role":"button"}
{"action":"click","ref":"@GENERATION:INDEX"}
{"action":"get","ref":"@GENERATION:INDEX"}
```

`snapshot` defaults to `mode:"skeleton"`: it returns all observed elements
down to depth 3 unless another observation limit stops traversal first.
`mode:"interactive"` traverses containers but returns only elements with
children or an advertised action other than `focus_element` or
`scroll_into_view`.
`mode:"subtree"` requires a `root` ref from the requested window. `find`, and
`wait` when it searches by `name` or `role`, default to depth 20. Names and
roles match exactly by default; `match:"contains"` uses case-insensitive
containment. Choose a specific match from the returned refs.

`wait` accepts `state`: `enabled`, `visible`, `checked`, `expanded`, `selected`,
or `focused`, optionally prefixed with `!`. If the element does not report
that state, neither `state` nor `!state` matches. With `ref`, it polls that
element instead of searching. Optional `value` and `state` predicates must
hold before it returns the last observed node data. `value` requires `ref`
and uses the same `match` semantics. Each poll validates identity; a changed
identity fails immediately with `STALE_REF` rather than rematching by name.
Ref waits exclude search fields. One `timeout_ms` covers all polls.

For wide containers, request `snapshot` with `root`, `mode:"subtree"`,
`child_offset:0`, and `max_nodes:20` for a small first look. Explicit paging
requires `depth` 1 (the paging default) and `max_nodes` of at least 2. Use
`next_child_offset` and the page's first node ref as the new `root`. A null
`next_child_offset` means you reached the end of the direct children as they
were when read. The tree can still change between pages.
For completeness and paging details, read the reference's
[observation details](computer-reference.md#observation-details).

## Operations

| Purpose | Actions and required fields |
| --- | --- |
| Inspect | `diagnostics`; `windows`; `wait_window` with `app` or `title`, or both |
| Observe elements | `snapshot` with `window`; `find` or `wait` with `window` and `name` or `role`, or both; `wait` with `ref` and optional `value`; `get` with `ref` |
| Activate | `click`, `context_menu`, `toggle`, `check`, `uncheck`, `select`, `expand`, `collapse` with `ref` |
| Edit | `type` with `ref,text` replaces the accessible selection, or inserts at the caret when nothing is selected; `set_value` with `ref,text` replaces the whole value, including clearing with empty text |
| Scroll | `scroll` with `ref,direction`, optional `steps` 1 to 10 (default 1); `scroll_into_view` with `ref` |
| Focus | `focus_element` with `ref`; `focus_window` with `window` |
| Lifecycle | `launch` with installed `app`; `close_app` with `window` |
| Explicit fallback | `screenshot` with optional `window`; `physical_click` with `x,y,space`; `physical_drag` with `window,space,points`; `physical_scroll` with `x,y,space,direction`; `physical_type` with `text`; `press` with `key` |
| Recovery | `release_input` with no action-specific fields |

Native support depends on the control. Inspect its `actions`; unsupported
operations return `UNSUPPORTED`. Semantic actions never inject keys, move the
pointer, overwrite the clipboard, or activate a window as fallback. Explicit
focus operations intentionally change focus; applications can also change it.

`check` and `uncheck` read checked state first; a correct state is a no-op.
On Linux, `type` works only in GTK and Qt applications; other toolkits return
`UNSUPPORTED`. Use explicit `physical_type` fallback elsewhere.

On Linux, `scroll` works only on an element with role `scroll_bar`; any other
target returns `UNSUPPORTED`. On macOS, a `scroll_area` advertises `scroll`
when it exposes a settable native scrollbar. At an endpoint, macOS returns
`already_satisfied:true`, `at_boundary:true`, `steps_delivered:0`, and
`delivery:"not_delivered"`. That describes the scrollbar, not navigation
completion, and is not a reason to switch to physical input. After dispatch,
`position_requested` is the clamped target, not verified movement or position.

`launch` accepts a bundle identifier on macOS or an installed `.desktop`
filename on Linux. Use `wait_window` afterward: dispatch does not establish
readiness. Its `app` filter matches the displayed app name from `windows`, not
the launch identifier; `windows` itself accepts no filters.

`close_app` requests graceful application termination on macOS and reports
`scope:"application"`. On Linux, it sends `WM_DELETE_WINDOW`, the standard X11
request asking a window to close, to the selected window and reports
`scope:"window"`. A window that does not support it returns `UNSUPPORTED`.

## Confirmation tiers

The tool description names these four tiers and says to judge them from
the observed interface, not the plan. The categories and rules in the table
are this page's guidance for reviewers: ev does not send them to the model,
and the server does not enforce them.

| Tier | Applies to | Rule |
| --- | --- | --- |
| Hand-off Required | Passwords, security interstitials, consequential financial transfers, high-impact decisions on sensitive data | Never dispatch; hand control to the user. |
| Confirmation Required at Action time | CAPTCHAs, irreversible deletes, legal agreements, installs, security-weakening changes, quit or discard `press` chords, `close_app` unless the request names it | Ask immediately before acting. |
| Pre-Approval Allowed | Logins implied by navigation, recoverable deletes, bounded ordinary transactions | Act within the user's specific authorization. Typing sensitive data counts as transmission and requires specific data and destination. |
| Not required | Downloads, cookie banners, read-only interactions | No confirmation required. |

The server enforces a separate
[permission mode](getting-started.md#permissions-and-approvals) approval gate.
In `ask` mode, all `computer` actions except `diagnostics`, `windows`,
`wait_window`, `snapshot`, `find`, `wait`, `get`, and `screenshot` need
approval, as does `record` on macOS. `full-access` skips this gate, not the
model's calling rules.

Semantic actions take the tier of the control they act on. A `type` or
`set_value` that overwrites content the user did not describe needs action-time
confirmation. `type` into a field with a selection overwrites the selected
text. Physical actions take their semantic equivalent's tier, judged from
the screenshot.

## Compose bounded workflows

When the session offers [code mode](tools.md#code-mode), its `codemode` tool
runs a short code-mode program that can call tools with serial `call` steps.
Put independent actions into one program only when each has a predictable
result and targets a ref you already observed for exactly one control.
Verify them with short reads such as `get`. Check prerequisites before
dependent actions. Return relevant values, states, delivery, and completeness
rather than entire trees or duplicated call wrappers.

Inside a code-mode program, `call` returns each `computer` reply as a value.
Its parsed result envelope is `(get reply "data")` and the success payload is
`(get reply "data" "data")`. Failed calls stop a program without rollback.
Inspect state after failure or a lost reply; never blindly replay. Verify
scrolling with meaningful bounds or position before and after dispatch.

Screenshot attachments from successful nested calls can reach the model even
when a program returns only metadata. See the reference's
[image delivery](computer-reference.md#image-delivery) rules for attachment
selection. Inspect the image before visual input: selecting it is not analysis.

## Explicit physical fallback

When accessibility is insufficient, take a screenshot and assess it before
physical input. These illustrative arguments use an observed window handle:

```json
{"action":"screenshot","window":"WINDOW_HANDLE"}
```

Screenshots return one Portable Network Graphics (PNG) attachment after
storage succeeds.

```json
{"action":"physical_click","window":"WINDOW_HANDLE","space":"window","x":120,"y":80}
```

Coordinates include window decorations and use logical points on macOS or
pixels on X11. Convert screenshot pixels with `pixels_per_point_x` and
`pixels_per_point_y`; refresh `windows` after geometry changes. Screen input
uses `space:"screen"` and omits `window`; drag requires window space. Click
accepts `button:"left"` (default) or `"right"`, and `count` 1 (default) or 2.
Physical scroll requires `direction`; `steps` defaults to 1 and accepts 1 to 10.

`press` takes a `key` chord such as `"cmd+shift+t"`. Supported keys and text
are listed under [keyboard input](computer-reference.md#keyboard-input).
`press` and `physical_type` leave the clipboard alone. An optional `window`
guard rejects with `not_delivered` unless that window is focused. Re-verify
focus before retrying; without the guard, input uses current focus.

`physical_drag` sends a window-space drag through 2 to 16 `{x,y}` waypoints.
Its final release must still belong to the verified window. Read
[drag delivery](computer-reference.md#drag-delivery) for coordinate bounds,
partial delivery, and cleanup.

`unverified_drop:true` is meant to skip the final same-window guard for
cross-window drags. macOS accepts it but ignores it: the guard in
[macos.rs](../crates/ev-computer/src/desktop/macos.rs) still applies, so drops
into another window are rejected. This is a bug. On Linux, omit the field
entirely; even `false` is rejected.

Observe the result: delivered input does not prove the application accepted it.

## View artifacts

`view_artifact` is a separate read-only tool taking `path`, with optional
`crop:{x,y,width,height}` and `downsample:{width,height}`. It admits PNG, Joint
Photographic Experts Group (JPEG), and Graphics Interchange Format (GIF) images
by content; an animated GIF contributes its first frame. `view_artifact` does
not accept the `.mov` files that `record` writes. It returns a normalized,
metadata-free re-encode, never the original bytes, and requires no approval.

`crop` selects source pixels before downsampling. `downsample` fits within the
box, preserves aspect, and never enlarges. The path must stay inside the
session's working directory after following symlinks; traversal and symlinked
escapes are rejected. Supply a path, not an attachment ref. Source images
must fit 16 MiB, 8192 pixels per dimension, and 16 megapixels before cropping;
the re-encoded PNG must fit 16 MiB.

## Record screen region

`record` is a separate macOS-only tool; Linux returns `UNSUPPORTED`. It takes
`region:{x,y,width,height}` in main-display screen points and `duration` as an
integer from 1 to 24 s. Negative origins, nonpositive dimensions, off-screen
regions, and out-of-policy durations are rejected, never clamped. Capture can
fail without Screen Recording permission and may include unrelated content.

The synchronous call waits for finalization with a budget of duration plus
2 s after spawn. On timeout it returns `TIMEOUT`, `delivery:"uncertain"`, and
`retry_safe:false` while the recorder continues. Each session permits one
recording in flight; another session can record concurrently. Wait for
finalization before restarting. The tool never signals a running recorder,
so there is no stop action; its duration cap still applies if the server exits.

Files persist at `.agi.local/computer-recordings/<session>-<unix-ms>.mov`
under the session's working directory until deleted. Git may not ignore that
directory, so check before you commit. The JSON envelope is not an attachment.
Read [recording results](computer-reference.md#recording-results) for details.

## Pitfalls and invariants

- Dispatch is not application completion. Read back before dependent work.
- An incomplete search proves neither absence nor uniqueness. Narrow its root.
- Re-observe expired refs; the tool never silently rematches them by name.
- Use `release_input` only after an uncertain result names held input or to
  recover input stranded by process death. It can release input a person is
  physically holding; read the reference's
  [recovery procedure](computer-reference.md#held-input-recovery) first.

Implementation: `ComputerTools` and `ArtifactViewer` in
[integrations.rs](../crates/ev-tools/src/integrations.rs), `RecordingTools` in
[recording.rs](../crates/ev-tools/src/recording.rs), and `Request::effect` in
[request.rs](../crates/ev-computer/src/desktop/request.rs).
