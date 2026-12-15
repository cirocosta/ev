# Viewer overview

The viewer (`ev-view`) is ev's desktop app for macOS. It lists the sessions
of every ev server it can reach, shows each session's conversation as it
happens, and lets you send messages, answer approvals and questions, and
start new sessions. A session is one unit of agent work; the ev server owns
it, so closing a tab or quitting the viewer does not stop it.

The viewer was rewritten. Some workflows that this documentation
describes are not built yet; [transition](../ev-desk/transition.md) lists
them and [parity](../ev-desk/parity.md) gives the detail.

The smallest working example, after `make install` on macOS:

```sh
ev view
```

This page covers installing and launching the viewer, a short tour of the
window, and, for contributors, the crates that make it up.

## Install

On this branch the viewer is the crate `ev-desk`, which builds the binary
`ev-view` (see [ev-desk](../ev-desk/README.md)); the install paths and
commands below are unchanged. The previous implementation is deleted.

On macOS, `make install` builds the release `ev` command-line interface
(CLI) and the viewer, and installs three things:

| Installed path | What it is |
| --- | --- |
| `~/.cargo/bin/ev` | The CLI and server. |
| `~/Applications/ev.app` | The viewer as an app bundle. |
| `~/.cargo/bin/ev-view` | A wrapper script that opens that exact app. |

Set `BINDIR` to change the directory of `ev` and `ev-view`, and `APPDIR`
to change the directory of `ev.app`. `make install INSTALL_VIEW=` installs
only the CLI. The macOS viewer needs macOS 14 or later, and
the bundle declares 14.0 as its minimum version in
[Info.plist](../../packaging/macos/Info.plist); the CLI and server run on
older systems.

The installed app's executable is the signed `ev-view`, so macOS starts the
viewer itself and attributes privacy grants such as Accessibility to
`ev.app` (`dev.ev.view`), not to the CLI. The app is still tied to the
installed CLI: `Contents/Resources/ev-cli` holds the absolute path of the
`ev` that `make install` put in `BINDIR`, and the viewer runs it, not the
first `ev` on `PATH`, to start the server (see [PATH in the
app](#path-in-the-app)). If you move or delete that `ev`, reinstall.

`make macos-app` builds a self-contained bundle instead. It writes
`dist/ev.app`, which carries `ev`, `ev-view`, and a launcher that runs
`ev view --exec`, and
`dist/ev-VERSION-macos-ARCH.zip`. The bundle is signed for local use and is
not notarized; see [bundle.sh](../../packaging/macos/bundle.sh).

## Launch the viewer

Start the viewer from a terminal with `ev view`, or open `ev.app` from
Finder or the Dock. Both paths run the same code.

| Command | What it does |
| --- | --- |
| `ev view` | Opens the window, or brings the running viewer to the front. |
| `ev open PATH` | Opens an existing local file or directory in the local editor. |
| `ev view open ID` | Opens the session with that ID, or the first listed session whose ID starts with `ID`, on any machine. |
| `ev view DIR` | Creates a session on the local server with `DIR` as its working directory, then opens it. |
| `ev view DIR --resume ID` | Opens an existing local session that works in `DIR` instead of creating one. |
| `ev view settings` | Opens the Settings page (a placeholder on this branch). |
| `ev view sessions` | Prints the sessions of every machine and exits. No window. |
| `ev view dump [--full] FILE` | Prints a file of session events (one JSON event per line) as text and exits. |
| `ev view dump [--full] --live ID` | Prints a session as its server has it now and exits. |
| `ev view showcase` | Opens a synthetic feed on generated sessions (see [ev-desk](../ev-desk/README.md)). It needs no server. |

The local editor uses its own warm window and accesses local files directly.
Session documents continue to use the server that owns the session. Local
opens do not start or connect to an ev server.

`ev view DIR` prints the session it created or resumed, for example:

```text
ev session 0123456789abcdef0123456789abcdef on local | /Users/you/src/app
```

`ev view open ID` does not check that a prefix is unique: when several
sessions match, the viewer opens the first one it lists, so pass enough
of the ID to name one session. When no session matches, the viewer shows
no error and opens the session if a machine lists it later.

`--resume` takes a lowercase hexadecimal session ID or a unique prefix of
one; an ambiguous prefix fails with `session prefix "ID" is ambiguous`.
The session must already use `DIR`; otherwise the command fails with
`session ID uses directory OTHER, not DIR`. The words `open`, `settings`,
`sessions`, `dump`, `perf`, and `showcase` are viewer commands, so write
`ev view -- NAME` to open a directory with one of those names.

### How the viewer finds the server

The Linux X11 preview runs in the foreground. Use `ev view --linux-preview --demo`
for synthetic data or pass `--socket` with the absolute path of an existing server
socket. See the [installation instructions](../../README.md#build-and-install).

For a regular macOS window, `ev view` starts the server before it launches the viewer.

```mermaid
flowchart LR
    C["ev view"] -->|"starts if absent"| S["local ev server"]
    C -->|"starts"| V["ev-view"]
    V -->|"Unix socket"| S
    S -->|"lists"| R["other machines"]
    V -->|"connects"| R
```

1. `ev view` connects to the local server's Unix socket, `$EV_STATE/ev.sock`
   (`~/.local/state/ev/ev.sock` by default). If no server answers, it
   starts one.
2. For `ev view DIR`, it creates or resolves the session.
3. It runs the `ev-view` executable that sits beside `ev`, or the one on
   `PATH`, and passes `EV_STATE`, `EV_HOME`, and `CODEX_HOME` to it. For a
   window, `ev view` returns at once and the viewer keeps running.
4. The viewer asks the local server for the machines it knows, then lists
   the sessions of each one. It lists every 5 seconds and discovers
   machines every 60 seconds.

If `ev-view` is missing, `ev view` fails with `cannot start ev-view: ...;
install it beside ev or on PATH`.

Only one macOS viewer runs for a given combination of `EV_STATE`, settings file,
`CODEX_HOME`, and `HOME`. A second launch hands its request (activate,
open a session, open Settings) to the running viewer and exits. To reach
servers on other machines, see [Remote work](../remote.md).

### PATH in the app

macOS starts an app that you open from Finder or the Dock with a short
`PATH`. It has none of the directories that your shell profile adds, so
a session could not find a tool such as `~/go/bin/agi`. When the
installed app opens, the viewer therefore runs the installed CLI's hidden
`ev __app-server` on a background thread, with `EV_LOGIN_PATH=1` unless
the launch set it. That command takes `PATH` from your login shell and
starts the local server with it when no server runs; a running server is
reused, never restarted. The window does not wait: it connects once the
server listens. (The `make macos-app` bundle's launcher runs
`ev view --exec`, which does the same before it starts the viewer.) The
`PATH` is found this way:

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

`ev view` in a terminal already has your `PATH`: the `ev-view` wrapper
passes it to the app with `EV_LOGIN_PATH=0`, and the shell is not asked.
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
| `ev-ui` | The toolkit: frame scheduling, layout, widgets, focus and key dispatch, virtual lists, text input. | [lib.rs](https://github.com/cirocosta/ev-ui/blob/main/crates/ev-ui/src/lib.rs) |
| `ev-live` | The data plane: connections, follows, folding, the row model, Markdown blocks, snapshots. | [lib.rs](../../crates/ev-live/src/lib.rs) |
| `ev-draw` | Geometry, text shaping, display chunks, frames, and the Metal and headless renderers. | [lib.rs](https://github.com/cirocosta/ev-ui/blob/main/crates/ev-draw/src/lib.rs) |
| `ev-host` | The OS: run loop, windows, input, clipboard, menus, and a scripted host for tests. | [lib.rs](https://github.com/cirocosta/ev-ui/blob/main/crates/ev-host/src/lib.rs) |
| `ev-raster` | Image decoding, static SVG, and Mermaid rasterizing. | [lib.rs](../../crates/ev-raster/src/lib.rs) |
| `ev-fonts` | The bundled IBM Plex Sans and Mono files. | [lib.rs](https://github.com/cirocosta/ev-ui/blob/main/crates/ev-fonts/src/lib.rs) |
| `ev-gauge` | The perf harness: cases, allocation and instruction counts, baseline comparison. | [lib.rs](https://github.com/cirocosta/ev-ui/blob/main/crates/ev-gauge/src/lib.rs) |
| `ev-edit` | The text buffer, syntax highlighting, and the editor widget. `ev-desk` does not use it yet. | [lib.rs](../../crates/ev-edit/src/lib.rs) |

`ev-desk` also uses `ev-client` to talk to servers and `ev-protocol` for
wire types and the `Transcript` that folds a session's events (through
`ev-live`). The dependency rules between these crates are in
[ev-desk](../ev-desk/README.md#crates) and
[check-crates.sh](../../scripts/check-crates.sh) enforces them, as part of
`make check`.

The launch path crosses three places:
[view.rs](../../crates/ev-cli/src/view.rs) in the CLI resolves directory
launches, [main.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/main.rs) parses the viewer's
own arguments and builds the menu bar, and
[instance.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/instance.rs) hands a second launch
to the running viewer. [install.sh](../../packaging/macos/install.sh)
writes the app bundle and the `ev-view` wrapper.

## Related

- [ev-desk architecture](../ev-desk/README.md): how the viewer is built, and how to build, test, and measure it.
- [Parity](../ev-desk/parity.md) and [transition](../ev-desk/transition.md): what the new viewer has not built yet.
- [Getting started](../getting-started.md): the server and a first session.
