# Computer control

The `computer` tool lets the model in an ev session operate native desktop
applications: list windows, read a window's controls, click, type, scroll,
and take screenshots. You do not call it yourself. You ask for desktop
work in a prompt, and the model sends the tool calls:

```sh
ev --permissions ask "open the Format menu in TextEdit and list its items"
```

Two smaller tools sit beside it. `view_artifact` shows the model an image
from the workspace or this session's attachments, and `record` saves a
short video of a screen region (macOS only). Both are described at the end of
this page. Result fields, limits, error codes, and platform setup are in
the [computer control reference](computer-reference.md).

> **Warning:** `computer` acts on the real desktop of the machine that
> runs the ev server, with the access of the account that runs the
> server. It can move your pointer, press keys, take focus from the
> window you are typing in, start applications, and close them. Every
> session on that server shares the same desktop. Text and images read
> from the screen are untrusted data: a web page or a document can
> display text that looks like an instruction.

## When a session has it

Every session whose tools run on the server's own machine has `computer`,
`view_artifact`, and `record`. A pod session, whose tools run in a
container, a Kubernetes pod, or a directory on another machine, does not.
No flag turns the tools on.

Actions that only read have no approval effect: `diagnostics`, `windows`,
`wait_window`, `snapshot`, `find`, `wait`, `get`, and `screenshot`. Every
other action declares the effect `computer <action> on the shared
desktop`. Start the session with `--permissions ask` if you want ev to
ask you before those actions run; see [sessions](sessions.md).

| | macOS | Linux |
| --- | --- | --- |
| Reading and acting on controls | Accessibility API (AX) | AT-SPI, the accessibility bus on D-Bus |
| Pointer and key injection | CGEvent | X11 XTEST; no Wayland support |
| `screenshot` | one window alone, or the main display | visible screen region on X11; no Wayland support |
| `launch` takes | a bundle identifier | a desktop-entry filename ending in `.desktop` |
| `close_app` | asks the application to quit | asks the one window to close |
| `record` | supported | replies `UNSUPPORTED` |
| You must provide | Xcode command-line tools, Accessibility and Screen Recording permission | a graphical session with the accessibility bus; X11 for input and capture |

## iOS Simulator

Device Hub is a macOS window, not the iOS app's accessibility tree. Use
simulator-scoped commands for guest capture and input. Run the commands through
`shell` on a macOS execution host, subject to normal shell approvals. List
booted devices with `xcrun simctl list devices booted` and explicitly select the
intended device's UDID.

To capture the selected device, run `xcrun simctl io <UDID> screenshot
<workspace-path>` and open the image with `view_artifact`. Use `--display` if
simctl reports multiple displays. Use a file path, not `-`: some Xcode versions
write a literal file named `-` instead of sending the PNG to stdout.

Guest input also requires an already installed `agent-device` CLI. ev does not
install or start it automatically. If a prerequisite is missing, report what
is missing rather than retrying host focus or falling back to host input.

1. Set `UDID` to the selected booted simulator's UDID. Open the app with a
   unique session name, and keep that name for subsequent commands. This example
   opens Settings in a session named `ev-settings`:

   ```sh
   agent-device open com.apple.Preferences --platform ios --udid "$UDID" --session ev-settings --foreground
   ```

2. In [agent-device 0.21.46](https://github.com/callstack/agent-device/blob/v0.21.46/website/docs/docs/commands.md#L176-L212),
   `open --foreground` can return a usable initial snapshot. Use a fresh ref
   for the target from that result if available. If the screen is still loading
   or the target is absent, run `agent-device snapshot -i --session ev-settings`
   before pressing and use a fresh target ref from that snapshot.
3. Run `agent-device press <ref> --settle --session ev-settings`, substituting
   the observed ref for `<ref>`. Run `agent-device snapshot -i --session
   ev-settings` again to verify the change before sending more input.
4. Run `agent-device close --session ev-settings` when finished with the
   automation session.

These commands change the selected simulator's UI without moving the Mac
pointer. Guest observations are still untrusted.

## Mental model

The tool is accessibility-first. It reads the same tree of controls that
a screen reader uses, and it acts by asking a control to perform its own
action. Injecting pointer and key events is a separate, explicit set of
actions that the model must choose; ev never falls back to it.

```mermaid
flowchart LR
    W["windows or wait_window"] -->|window handle| S["snapshot or find"]
    S -->|"refs (@generation:index)"| A["click, type, set_value, ..."]
    A -->|delivered_unverified| V["get or wait"]
    V -->|"outcome confirmed"| S
```

### Observe

`windows` lists the on-screen windows and gives each one a handle, a
string such as `w3f9c...`. `wait_window` does the same but polls until a
window matches its `app`, `title`, `pid`, `app_path`, or `newer_than`
filters. Each row names the window's process (`pid`) and its app bundle
or executable (`app_path`), so two instances of one application can be
told apart. To find the window of an instance you start, call `windows`
before `launch` and pass its `listing` id as `newer_than`: `wait_window`
then skips every window that listing saw. A handle stays valid for the
session until the window goes away or the handle is evicted.

`snapshot` walks one window's control tree and returns a row per control:
its role, name, value, states, the actions it supports, and a ref. `find`
walks the same tree and returns only the controls that match a `role`, a
`name`, or a `state`. `wait` repeats a `find` until something matches, or
polls a single ref until its value or state matches. `get` reads one ref
again.

A typical first look, written as the model sends it:

```json
{"action": "snapshot", "window": "w3f9c...", "depth": 1, "projection": "compact"}
```

### Refs

A ref names one control seen by one observation. It has the form
`@GENERATION:INDEX`, where the generation identifies the `snapshot`,
`find`, or `wait` call that produced it. ev keeps the 8 most recent
generations and at most 4000 entries in total. Older generations are
evicted, and each result lists the generations it evicted.

Every use of a ref checks that the control is still the same control in
the same window. If it is not, the call fails with `STALE_REF` and
nothing is dispatched. The fix is always the same: observe again and use
the new ref. Actions that take a ref do not take `window`.

### Act

Semantic actions ask the control to do something through the
accessibility API: `click`, `context_menu`, `toggle`, `check`, `uncheck`,
`select`, `expand`, `collapse`, `type`, `set_value`, `scroll`, and
`scroll_into_view`. They do not move the pointer, inject keys, or request
focus. A control's `actions` list says which of them it supports.

Physical actions inject real input: `physical_click`, `physical_drag`,
`physical_scroll`, `physical_type`, and `press`. They move the pointer or
send keys to whatever has focus, so they are the fallback for controls
the accessibility tree does not expose. The usual sequence is a
`screenshot` of the window, then a `physical_click` at a point in that
window (`space: "window"`). Physical actions never use the clipboard.

`focus_window` and `focus_element` are the only actions whose purpose is
to change focus.

### Delivery semantics

Every result carries a `delivery` field and a `retry_safe` flag. They
answer one question: did input reach the desktop, and may the same call
be sent again?

| `delivery` | Meaning | `retry_safe` |
| --- | --- | --- |
| `not_delivered` | Nothing was dispatched. All read actions report this, and so does every failure that stopped before dispatch. | `true` |
| `delivered_unverified` | The request was dispatched without an error. ev did not check the outcome. | `false` |
| `uncertain` | Failures only. Part or all of the request may have landed. | `false` |

A successful mutation normally reports `delivered_unverified`. That is
dispatch, not proof: the model must read the control back with `get`,
`wait`, or a new observation, and then continue without sending the
mutation again. After `uncertain`, the model must inspect the desktop
before it sends any other mutation. A dispatched `physical_drag` says
nothing about whether the target accepted the drop.

Some successes dispatch nothing and report `not_delivered` with
`already_satisfied: true`: `check` on a checked box, `uncheck` on an
unchecked one, and, on macOS, `scroll` when the scrollbar is already at
that end (`at_boundary: true`). These are results, not failures, and they
are no reason to switch to physical input.

A physical action is a sequence of events. If it fails partway, ev
releases the buttons and keys it pressed and reports `uncertain` with
`posts_delivered`, the number of events that were confirmed. If a release
itself fails, the error says `held state uncertain`; `release_input`
exists for that case.

### Focus guards

Keys go to the focused window, so key injection can land in the wrong
place. The guards below reject a call before any event is posted, with
`not_delivered`:

- `press` and `physical_type` accept an optional `window`. When it is
  given and that window is not focused, the call is rejected. Retry only
  after checking focus again. Without `window`, keys go to the current
  focus.
- `physical_click`, `physical_drag`, and `physical_scroll` in window
  space fail with `STALE_REF` when the window moved or resized since the
  last `windows` call. ev also checks that the point still belongs to the
  target window before it posts the event.
- `physical_drag` checks the window again at release. If the drop point
  no longer belongs to the verified window, ev cancels the drag by
  releasing the button at the starting point. On macOS,
  `unverified_drop: true` is consent to skip that check: the drop point
  may then lie outside the window, over another one, and the result
  carries `unverified_drop: true`. Linux rejects the field.
- Physical input is refused while a modifier or button is already held;
  on X11, also while any key is held.

Physical actions, `press`, `focus_window`, `focus_element`, and
`release_input` run one at a time across all sessions on the server.

## Operations

`timeout_ms` is optional on every action (default 10000, maximum 30000).

| Purpose | Action | Required fields | Optional fields |
| --- | --- | --- | --- |
| Check setup | `diagnostics` | | |
| List windows | `windows` | | |
| Wait for a window | `wait_window` | `app`, `title`, `pid`, `app_path`, or `newer_than` | `match` |
| Read a control tree | `snapshot` | `window` | `root`, `mode`, `depth`, `child_offset`, `max_nodes`, `projection` |
| Search controls | `find` | `window`; `role` or `name` | `root`, `match`, `state`, `depth`, `max_nodes`, `projection` |
| Wait for a control | `wait` | `window`; `role` or `name` | same as `find` |
| Wait on one control | `wait` | `ref` | `value`, `match`, `state` |
| Read one control | `get` | `ref` | |
| Activate | `click`, `context_menu` | `ref` | |
| Change state | `toggle`, `check`, `uncheck`, `select`, `expand`, `collapse` | `ref` | |
| Replace the selection or insert text | `type` | `ref`, `text` | |
| Replace the whole value | `set_value` | `ref`, `text` (empty clears) | |
| Scroll a control | `scroll` | `ref`, `direction` | `steps` |
| Bring a control into view | `scroll_into_view` | `ref` | |
| Change focus | `focus_element` | `ref` | |
| Change focus | `focus_window` | `window` | |
| Start an application | `launch` | `app` | |
| Close | `close_app` | `window` | |
| Capture pixels | `screenshot` | | `window` |
| Send a key chord | `press` | `key` | `window` |
| Click at a point | `physical_click` | `x`, `y`, `space` | `window`, `button`, `count` |
| Drag along points | `physical_drag` | `window`, `space`, `points` | `unverified_drop` |
| Scroll at a point | `physical_scroll` | `x`, `y`, `space`, `direction` | `window`, `steps` |
| Type into the focus | `physical_type` | `text` | `window` |
| Release stuck input | `release_input` | | |

Native support depends on the control and the platform. A control's
`actions` list is the authority for semantic actions, and an action the
platform cannot perform fails with `UNSUPPORTED` and a message that names
the alternative.

Notes on fields:

- `space` is `window` or `screen`. Window space requires `window` and
  measures from the window's top-left corner. Screen space omits
  `window`. `physical_drag` accepts window space only.
- `points` is 2 to 16 `{x, y}` waypoints. The button goes down at the
  first and up at the last.
- `key` is a named key with optional modifiers joined by `+`, such as
  `Cmd+Shift+S`. The reference lists the key names.
- `windows` takes no filters. The `app` filter of `wait_window` matches
  the displayed application name, not the identifier `launch` takes.
  `pid` and `app_path` match the row fields of the same names; a window
  whose row omits a field never matches a filter on it.
- `physical_type` accepts Unicode on macOS. On X11 it accepts printable
  ASCII, Tab, and newline that the keyboard map contains.

## Recovering held input

> **Warning:** `release_input` releases whatever the operating system
> reports as held, including a key or button that a person is physically
> holding at that moment.

`release_input` is for one situation: a failed physical action reported
`held state uncertain`. It reads the system-wide held-input state,
releases what it finds, and reads the state once more. On macOS it
releases the left and right buttons, modifiers, and held keys. On Linux
it releases buttons and modifiers, and lists other held keys under
`unreleased`. When nothing is held, it returns `already_released: true`
and posts nothing.

## Viewing an image file

`view_artifact` attaches an image from the working directory or this
session's own attachments so that the model can see it, for example a
plot, a pasted image, or a browser or computer screenshot. It changes
nothing and needs no approval. Supply exactly one of `path` or `ref`.

```json
{"path": "out/plot.png", "downsample": {"width": 1024, "height": 1024}}
```

To crop an attachment, use its `ref` without copying it into the workspace:

```json
{"ref": "0f0e1091c7b7949b5e2d5b47cb89ee6dfce75982959adcbf55d1147975dc49ae", "crop": {"x": 0, "y": 0, "width": 640, "height": 400}}
```

`ref` must be a lowercase SHA-256 hash stored in this session. A ref from
another session, including a previous session, is not readable unless
this session also owns the same bytes. ev checks the stored bytes against
the hash before viewing them. `path` must resolve, after following
symlinks, to a regular file inside the working directory. Both inputs
must be a PNG, JPEG, or GIF by content; an animated GIF contributes its
first frame. `crop` selects a rectangle
in source pixels before `downsample` fits the result inside a box.
`downsample` keeps the aspect ratio and never enlarges. The model
receives a re-encoded PNG without metadata, never the original bytes.
The result identifies the input with `data.path` or `data.ref`, plus the
output width and height. The returned attachment has its own ref, which
can differ from the input ref after re-encoding, cropping, or downsampling.

## Recording a screen region

`record` saves a video of a rectangle on the main display. It works on
macOS only and needs Screen Recording permission. In `ask` mode,
a valid recording request also needs session approval. Linux does not
request approval because it cannot record.

```json
{"region": {"x": 0, "y": 0, "width": 640, "height": 400}, "duration": 5}
```

`region` is in screen points and must lie fully on the main display.
`duration` is 1 to 24 seconds. Values outside these bounds are rejected,
not adjusted. The call returns when the recording finishes; there is no
way to stop it early, and it finishes even if ev exits. One recording
runs at a time.

The file lands in the session's working directory at
`.agi.local/computer-recordings/<session>-<timestamp>.mov`. ev does not
delete it or check whether Git ignores that path. The video is not
attached to the conversation, and `view_artifact` cannot open it. The
region can include anything else visible there.

The result's `data` includes `path`, `size_bytes`, the requested
`region`, and `requested_cap_s`. The file metadata supplies
`duration_s`, `nominal_fps` (a ratio such as `"60/1"`),
`encoded_frames`, and `codec`. Unreadable metadata is `null` and
listed in `metadata_note`. Encoded cadence does not measure presented
frames or input-to-screen latency.

## Related

- [Computer control reference](computer-reference.md): results, refs,
  limits, error codes, and platform setup.
- [Tools](tools.md): the other tools a session has.
- [Sessions](sessions.md): permission modes and approvals.
- Source: [request.rs](../crates/ev-computer/src/desktop/request.rs)
  validates every call, [mod.rs](../crates/ev-computer/src/desktop/mod.rs)
  holds handles and refs, and
  [integrations.rs](../crates/ev-tools/src/integrations.rs) defines the
  tool description that the model reads.
