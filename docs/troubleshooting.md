# Troubleshooting

Check the machine that runs the session. Its credentials, directory, tools, and
server environment control execution, even when the client runs elsewhere.

## ev is not on PATH

Run `go env GOBIN`. If it is empty, the install directory is
`$(go env GOPATH)/bin`. Add that directory to `PATH` and run `ev version`.
If `ev view` cannot find its viewer, run `make view-install` from the source
checkout with the [viewer prerequisites](install.md#prerequisites) installed.

## The server does not start

Read `$EV_STATE/server.log`, or `~/.local/state/ev/server.log` with defaults.
Check that the state directory is writable and settings contain valid JSON.
For foreground diagnostics, use a separate state and config directory:

```sh
mkdir -p /tmp/ev-diagnostic/home
EV_HOME=/tmp/ev-diagnostic/home EV_STATE=/tmp/ev-diagnostic/state \
  ev serve --tailscale=false
```

Stop that foreground process with Ctrl-C. This does not inspect or repair the
original server's configuration; it distinguishes a basic startup problem from
one in the original state or settings. Keep socket paths short on macOS.

## Settings or credentials do not take effect

Open **Settings > Providers** on the executing machine and check the selected
credential source. An explicit source does not fall back to another source.
Check **Settings > Defaults > Work** for the default provider and model.
Existing sessions retain their selection; use `/provider` or `/model` to change
one, or start a new session.

A running server cannot acquire environment variables exported by a later shell.
After changing its environment, wait for active work to finish and run
`ev restart` from the intended environment. Start a new session for changes to
its captured tool environment. See [configuration](configuration.md).

## A remote machine is unavailable

Run `ev machines` for availability and diagnostics. For Tailscale, confirm both
machines belong to the same user and that ev runs on the destination.

For an SSH worker, first verify `ssh ALIAS` in a terminal. Check its remote
Unix socket path, permissions, host key, and saved connection. Use
`--remote ssh:NAME`, including the prefix. A custom remote `EV_STATE` may require
an explicit socket path. Removing a connection stops its local tunnel, not the
remote server. See [remote machines](remote.md).

For an HTTP remote, inspect `ev remote list`, then check its address and token.
The listener uses plain HTTP; reach it only over a trusted private connection.

## A project fails to start

Use `ev projects show ALIAS` on the selected server to check the repository and
base branch. Verify Git access there. The base must be an existing branch.
Use the exact `--project-retry` command printed for the failed attempt; do not
change its target or add new creation flags.

If ev reports an ownership or workspace mismatch, preserve the session log and
files. Retry does not adopt arbitrary directories or reset local work. Inspect
the recorded workspace with `git status` and `git log` before taking any cleanup
action. See [projects](projects.md).

## A session waits without producing an answer

Check whether it needs a tool approval or an answer to a question. A child
session can also wait for approval in its parent. In the viewer, Cmd-J moves
to a session that needs attention.

Esc interrupts the active turn. It does not automatically stop every child
session. Resume a child and interrupt it, or ask the parent to stop it.
After server recovery, send new input to resume automatic child-result delivery.

## Browser, desktop, or voice setup fails

- Browser: install Chrome or Chromium on the executing machine. Check
  `EV_BROWSER_CHROME` and Chrome's sandbox. See [browser setup](browser-and-computer.md#browser).
- Computer: run the tool's `diagnostics` action on the Mac that executes it.
  Check its GUI login and Screen Recording and Accessibility permissions.
- Voice: check the local microphone permission and the selected Realtime
  assignment. Dictation uses its separate Dictation assignment.

## Diagrams show validation unavailable

Build and install a matching `ev-validate` beside the executing server's `ev`
binary with `make validate-install`. A viewer or SSH worker bundle does not
supply this helper to another server. Missing validation is a setup problem;
it does not establish that a diagram is invalid.

## Collect a transcript

```sh
ev view dump --full --live SESSION_ID
```

Replace `SESSION_ID` with the session ID. The export contains visible messages
and tool results, not private model reasoning or attachment bytes. Visible
output can still contain secrets. Inspect and redact it before sharing it.
