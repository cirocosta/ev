# Troubleshoot ev

Start by identifying the executable, profile, and machine involved. A remote
session uses the remote backend's settings and files, while the local client may
still own microphone capture or graphical display.

## A command or helper is missing

Check the CLI and its destination:

```sh
command -v ev
ev version
ev help
```

If `ev` is absent, add the installation directory to `PATH`. The default is
`~/.cargo/bin`. If `ev view` cannot start its helper, install the viewer with
`make view-install`. If `ev validate` cannot start its helper, use
`make validate-install`. Pass the same `BINDIR` used for the CLI.

The CLI looks for helpers beside itself before checking `PATH`. Multiple
installations can therefore select different helpers. See [Install](install.md).

## The local backend will not start

First confirm that the client uses the intended state directory. The default is
`~/.local/state/ev`; `EV_STATE` overrides it. Its `server.log` records output from
automatically started backends.

```sh
tail -n 80 "${EV_STATE:-$HOME/.local/state/ev}/server.log"
```

A startup timeout or early exit message names this log. Check malformed settings,
private-file permissions, and socket path length before retrying. On macOS, use
a shorter absolute `EV_STATE` if the Unix socket path is too long.

To see a startup failure directly, run `ev serve --tailscale=false` in the
foreground with the same `EV_HOME` and `EV_STATE`. Do this only when the intended
backend is stopped. Ctrl-C shuts down that foreground process.

Do not remove `server.lock`, sockets, or journals to bypass a running backend.
A second process cannot safely take ownership of the same state directory.

## A restart is refused or the server version differs

Inspect local work:

```sh
ev sessions --remote local
```

`ev restart` refuses when turns, shells, approvals, or questions are active.
A session still provisioning does not hold it; rerun its request afterwards. Resume the relevant session and let work finish or interrupt it. Detaching
a client does not finish its work. `ev restart --force` replaces the backend
anyway and interrupts active work.

Install updated executables before restarting the backend. An already running
process keeps its old executable until it exits. A clean CLI build can replace a
different idle backend automatically; dirty builds skip that step.

If shutdown reports a timeout, inspect the backend log and check whether another
client is starting a replacement. Avoid treating a failed response as proof that
a shutdown or another mutation did not reach the server.

## Provider settings or credentials fail

Open `ev view settings`, or follow [Providers](providers.md) on a headless host.
Check the active provider connection, role, model, and credential status on the
machine that executes the session.

Provider settings and credential files must be regular files owned by the current
user without group or other-user access. For files you own in the intended
profile, restore private permissions with `chmod 600 FILE`. A symlink or a file
owned by another account needs separate correction; changing its mode is not enough.

An invalid JSON error requires repairing the named file. Do not delete a profile
as a first recovery step: it may contain project definitions and private login
state. Environment overrides can also replace saved provider defaults; inspect
those shown by the provider settings interface.

## Input is kept instead of sent

If another client controls the session, press Enter to take control, then Enter
again to send the draft. During a session switch, wait for the target to be
confirmed before submitting more input.

At an approval prompt, unrelated text remains in the draft. Use `y` or `n` to
answer. At a question, correct invalid option numbers or enter free text.
See [Sessions](sessions.md) for keys and failure recovery.

If `ev resume last` finds nothing, check the current directory or pass `--cwd`.
List sessions and use an explicit ID to select another directory. A remote `--cwd`
must be absolute on the execution host.

## A platform feature fails

Use the guide for the failing capability: [Viewer](viewer.md), [Voice](voice.md),
[Tools](tools.md), [Projects](projects.md), or [Remote access](remote.md). A successful
headless command does not establish that a graphical session or OS permission is
available.

When reporting a failure, include the command, `ev version`, OS, execution host,
selected path overrides, and the relevant error or short log excerpt. Remove
credentials, bearer tokens, private prompt text, and raw environment dumps.
