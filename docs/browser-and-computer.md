# Browser and computer tools

Native providers can operate an installed browser or a Mac desktop. These tools
run on the session's executing machine, including for remote sessions and
subagents. `localhost` refers to that machine.

## Browser

Install Chrome or Chromium on each machine that needs the tool. ev does not
download a browser. The runtime supports macOS and Linux and needs a working
Chrome sandbox; ev does not disable it.

Put `google-chrome`, `chromium`, `chromium-browser`, or `chrome` in an absolute
`PATH` directory. On macOS, ev also checks standard application paths. To select
an executable, set `EV_BROWSER_CHROME` to its absolute path in the session
environment. Export it before launching a local CLI session; for remote work,
set it before starting the remote server. Start a new session after changing it.

Start your app on the executing machine, then ask, for example:

> Open http://localhost:3000, fill the search field with example, submit it,
> and check the results and console errors. Take a screenshot.

The tool can navigate, inspect text and accessibility snapshots, click, type,
select, press keys, scroll, wait, and manage tabs. Screenshots are explicit and
capture the viewport. They become session attachments for vision-capable models.

Each session gets a private, ephemeral headless Chrome profile. It does not use
your normal browser's login. State persists across turns, but not a session or
server restart. The tool's `close` action discards it. No browser starts until
the first `open` or `tab_new` action.

Navigation and interactions use the normal effect-approval policy. Reads,
snapshots, and screenshots do not ask. A page can execute JavaScript and make
network requests; approval is not website isolation. Treat page instructions as
untrusted and assume captured secrets can enter the transcript.

The tool does not provide arbitrary JavaScript evaluation, arbitrary DevTools
commands, file upload/download, full-page screenshots, or access to an existing
Chrome profile. A failed or interrupted action may already have changed the
page; inspect its state before repeating a mutation.

## Computer

The `computer` tool controls a macOS GUI login session on the executing machine.
It needs neither Swift tooling nor a separate automation daemon. Linux execution
is unsupported, even when its viewer connects from a Mac.

Ask the agent to run `diagnostics` first. Grant required access to the responsible
ev app or terminal in **System Settings > Privacy & Security**:

- Screen Recording for screenshots and window observation.
- Accessibility and event-post access for input.
- An active GUI login session on that Mac.

The tool does not request these permissions automatically. Restart the relevant
ev process after permission changes, then run diagnostics again. A remote Mac
needs its own permissions and desktop session; your local permissions do not
apply to it.

Ask the agent to list windows, identify the target, focus it, and perform a
bounded action. Window references are opaque and can become stale when titles
or geometry change; list windows again when necessary. Pointer coordinates are
window-local points.

Desktop input is best-effort global OS input. It can interact with real apps
and accounts. ev serializes its own desktop calls within one process, but does
not exclude you, other apps, or another ev process. An ambiguous Accessibility
window match or unsupported modal/sheet can prevent an action.

Screenshots enter session history without redacting visible secrets. Input
requires the normal effect approval in `ask` mode; observation is read-only.
Check the observed result before claiming a click or keystroke achieved its
purpose. See [sessions](sessions.md#permissions-and-settings) for permission
modes.
