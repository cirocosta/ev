# Viewer overview

Desk is ev's desktop app for macOS. It lists sessions from the ev servers
it can reach and lets you follow conversations, send messages, answer
approvals and questions, and start sessions. The server owns each session,
so it keeps running when you close a tab or quit Desk.

Desk also edits local files without a session. After `make install`:

```sh
ev open             # open the main window
ev open ./notes.md  # edit one file
ev open .           # work across files in this directory
```

[Transition](../ev-desk/transition.md) and [parity](../ev-desk/parity.md)
track workflows from the previous viewer.

## Install

On macOS, `make install` builds and installs the release CLI and app.

| Installed path | What it is |
| --- | --- |
| `~/.cargo/bin/ev` | The CLI and server. |
| `~/Applications/ev.app` | The Desk app bundle. |

Set `BINDIR` to change the CLI's directory and `APPDIR` to change the app's
directory. `make install INSTALL_VIEW=` installs only the CLI.
The app needs macOS 14 or later, as declared in
[Info.plist](../../packaging/macos/Info.plist).

The signed Desk executable lives inside the app. macOS attributes privacy
grants such as Accessibility to `ev.app` (`dev.ev.view`). The install ties
the CLI to that exact app, and Desk uses the CLI from that installation
to start the server. Reinstall if you move either one.

An upgrade removes the old installer-generated `ev-view` launcher. Quit
an older running Desk before opening local files with the new CLI.

`make macos-app` builds a self-contained `dist/ev.app` with its own CLI.
It also writes `dist/ev-VERSION-macos-ARCH.zip`, signed for local use
without notarization. See [bundle.sh](../../packaging/macos/bundle.sh).

## Launch the viewer

Run `ev open` or open `ev.app` from Finder or the Dock to open or focus the
main window. Use `ev open PATH` to edit local files and `ev desk` with an
explicit subcommand for session and diagnostic operations.

### Edit local files

| Command | What it does |
| --- | --- |
| `ev open FILE` | Focuses the file for editing. Desk reuses its tab or opens it in the deepest open workspace that contains it. With neither available, Desk opens a standalone editor. |
| `ev open DIR` | Opens a local workspace with a file tree and no session tab. Running it again focuses the workspace for that directory. |
| `ev open --new-window PATH` | Opens another window in the running app. |

Quote paths that contain spaces and use `--` before a path that starts
with a hyphen. Relative paths are resolved from the terminal's directory.
Symlink aliases resolve to the same file or workspace. The path must
already exist.

Expand folders and open files from the tree, or use Cmd-P to find a file
in the workspace. The title shows the folder or filename. Cmd-S saves
and Cmd-Shift-V opens Markdown preview. When you close a tab or window
with unsaved changes, Desk asks whether to save, discard, or cancel.
Save failures leave your edits in the tab. Desk warns before replacing a
file changed on disk. It refuses an atomic save when it cannot preserve
the file's metadata or the file has multiple hard links.

Opening and saving local files uses only the local filesystem. Choose
**Start Agent Here** in the workspace when you want to start a session.
Files opened from an existing session go through the server that owns it.

### Work with sessions

| Command | What it does |
| --- | --- |
| `ev desk session ID` | Opens an existing session by ID or prefix, on any reachable machine. |
| `ev desk start DIR [--resume ID]` | Creates a local session in `DIR` or reopens an existing one there with `--resume`. |
| `ev desk settings` | Opens Settings. |
| `ev desk review [DIR]` | Opens the local repository's Changes page. |
| `ev desk monitor --root DIR --repo OWNER/NAME --number N [--machine NAME]` | Opens one pull request in a [monitoring window](../ev-desk/monitoring.md). |
| `ev desk sessions` | Prints sessions from all reachable machines and exits. |
| `ev desk dump [--full] FILE` | Prints a journal file and exits. |
| `ev desk dump [--full] --live ID` | Prints a session from its server and exits. |
| `ev desk showcase` | Opens a feed with synthetic session data. |
| `ev desk perf` | Runs benchmarks in a Desk build with the `perf` feature. |
| `ev desk dictation-preview` | Opens a synthetic dictation preview. |

`ev desk start` prints the session it created or resumed, for example:

```text
ev session 0123456789abcdef0123456789abcdef on local | /Users/you/src/app
```

Use a full ID with `ev desk session` if several sessions share a prefix.
`ev desk start --resume ID DIR` accepts a lowercase hexadecimal ID or
unique prefix. The selected session must already use `DIR`.

On Linux, the experimental X11 preview runs in the foreground. Use
`ev desk linux-preview --demo` for synthetic data, or pass `--socket`
with the absolute path of an existing server socket. See the
[Linux preview installation instructions](../../README.md#build-and-install).

### How the viewer finds the server

When the main Desk window opens, Desk starts a local server on a
background thread if none answers at `$EV_STATE/ev.sock` (by default
`~/.local/state/ev/ev.sock`). It connects when the socket becomes ready
and discovers sessions on this Mac and [other machines](../remote.md).
`ev desk start` connects before opening the window so it can create or
resolve the session.

Desk keeps one ordinary app instance for each combination of
`EV_STATE`, settings file, `CODEX_HOME`, and `HOME`. An open request
reaches that instance whether Desk starts from the main window or a
local editor. A local editor can open before the main window and needs
no server. The command submits the launch request and the app displays
the window asynchronously.

### PATH in the app

macOS starts an app that you open from Finder or the Dock with a short
`PATH`. It has none of the directories that your shell profile adds, so
a session could not find a tool such as `~/go/bin/agi`. When the
main window opens, Desk runs the installed CLI's hidden
`ev __app-server` on a background thread, with `EV_LOGIN_PATH=1` unless
the launch set it. That command takes `PATH` from your login shell and
starts the local server with it when no server runs; a running server is
reused, never restarted. The window does not wait: it connects once the
server listens. A self-contained bundle uses its own CLI. Desk finds
`PATH` this way.

1. It runs `$SHELL -l -i -c` with a command that prints `PATH`: a login,
   interactive shell with no terminal and no input, so your profile
   runs. `$SHELL` must be an absolute path to `bash`, `dash`, `fish`,
   `ksh`, `sh`, or `zsh`; otherwise nothing is asked.
2. It accepts the answer only if every entry is an absolute path and the
   whole value is at most 16 KiB. What the profile prints does not
   matter.
3. It puts the shell's entries first, in their order, then the entries
   of the launch's own `PATH` that the shell did not give. The viewer
   adds `/opt/homebrew/bin`, `/usr/local/bin`, `~/.cargo/bin`, and
   `~/.local/bin` to that `PATH` first.

The server that this launch starts gets the result, and so do the
sessions it runs. A session that you create in the
viewer takes its environment from the server, so a server that was
already running keeps giving the `PATH` it started with until you
restart it with `ev restart`.

A launch does not wait for your profile. It uses the answer in
`$EV_STATE/login-path`, which the launch before it saved, and starts a
refresh in the background. The refresh asks the shell again, for at most
10 seconds, and replaces the file. A change to your profile therefore
takes effect on the launch after the next: the first launch after the
change saves the new answer, and the second one uses it for what it
starts. A launch that finds no saved answer, such as the first one,
waits for its own refresh for at most 2 seconds and uses the answer that
it saves. With no answer in that time, the launch keeps its own `PATH`
with the directories above, and the refresh carries on for the next launch. To make the next
launch wait for the shell again, delete the file.

Terminal launches pass your `PATH` to the app with `EV_LOGIN_PATH=0`.
To turn this off for the app as well, set `EV_LOGIN_PATH=0` in the
environment of the launch, for example with
`open --env EV_LOGIN_PATH=0 ~/Applications/ev.app`, or for every app you
open later in this login with `launchctl setenv EV_LOGIN_PATH 0`.

## Tour of the window

The window has three parts. The sidebar on the left lists sessions. The
middle holds one or more columns; each column has a strip of tabs and
shows one tab at a time. The inspector on the right shows details of the
session in focus.

| To learn about | Read |
| --- | --- |
| The sidebar, projects, tabs, columns, saved layout | [Workspace](workspace.md) |
| The rows and cards of a conversation | [Feed](feed.md) |
| Writing and sending messages | [Composer](composer.md) |
| Key bindings, the palette, slash commands | [Commands](commands.md) |
| Markdown, images, file preview, the file editor | [Documents](documents.md) |
| The terminal tab | [Terminal](terminal.md) |
| Plan mode | [Planning](planning.md) |
| Forking a conversation | [Forks](forks.md) |
| The inspector and other secondary panels | [Panels](panels.md) |
| Dictation into any app | [Dictation](dictation.md) |
| Drawing on images | [Canvas](canvas.md) |

## Crate map

This section is for contributors. The viewer is the application crate
`ev-desk`, built on eight crates of its own.

| Crate | Role | Start reading at |
| --- | --- | --- |
| `ev-desk` | The application: window, sidebar, tabs, feed, composer, panels, and policy. It builds the binary `ev-view`. | [main.rs](../../crates/ev-desk/src/main.rs), [app.rs](../../crates/ev-desk/src/app.rs), [window.rs](../../crates/ev-desk/src/window.rs) |
| `ev-ui` | The toolkit: frame scheduling, layout, widgets, focus and key dispatch, virtual lists, text input. | [lib.rs](../../crates/ev-ui/src/lib.rs) |
| `ev-live` | The data plane: connections, follows, folding, the row model, Markdown blocks, snapshots. | [lib.rs](../../crates/ev-live/src/lib.rs) |
| `ev-draw` | Geometry, text shaping, display chunks, frames, and the Metal and headless renderers. | [lib.rs](../../crates/ev-draw/src/lib.rs) |
| `ev-host` | The OS: run loop, windows, input, clipboard, menus, and a scripted host for tests. | [lib.rs](../../crates/ev-host/src/lib.rs) |
| `ev-raster` | Image decoding, static SVG, and Mermaid rasterizing. | [lib.rs](../../crates/ev-raster/src/lib.rs) |
| `ev-fonts` | The bundled IBM Plex Sans and Mono files. | [lib.rs](../../crates/ev-fonts/src/lib.rs) |
| `ev-gauge` | The perf harness: cases, allocation and instruction counts, baseline comparison. | [lib.rs](../../crates/ev-gauge/src/lib.rs) |
| `ev-edit` | The text buffer, syntax highlighting, and the editor widget. Desk uses it for session and local files. | [lib.rs](../../crates/ev-edit/src/lib.rs) |

`ev-desk` also uses `ev-client` to talk to servers and `ev-protocol` for
wire types and the `Transcript` that folds a session's events (through
`ev-live`). The dependency rules between these crates are in
[ev-desk](../ev-desk/README.md#crates) and
[check-crates.sh](../../scripts/check-crates.sh) enforces them, as part of
`make check`.

[app.rs](../../crates/ev-cli/src/app.rs) resolves local paths and locates
the app. [entry.rs](../../crates/ev-desk/src/entry.rs) parses incoming
launches, [instance.rs](../../crates/ev-desk/src/instance.rs) forwards
requests to the owner, and [window_app.rs](../../crates/ev-desk/src/window_app.rs)
selects or opens a window.

## Related

- [ev-desk architecture](../ev-desk/README.md): how the viewer is built, and how to build, test, and measure it.
- [Parity](../ev-desk/parity.md) and [transition](../ev-desk/transition.md): what the new viewer has not built yet.
- [Getting started](../getting-started.md): the server and a first session.
