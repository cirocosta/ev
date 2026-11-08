# ev-view

This page introduces `ev-view`, the native desktop viewer for ev sessions. You
will learn what the viewer does and does not own, how to launch it, which
platforms it supports, how its five crates depend on each other, and where to
find each part of the code. Read it before the other viewer documents; they
assume the vocabulary introduced here.

## What the viewer is

An ev session runs on an ev server. The server owns the session: its event
log, its turns, its tools, and its workspace. `ev-view` is a client of that
server. It lists the sessions of every machine it can reach, follows the event
stream of the sessions you open, draws them, and sends your requests (a
message, a stop, an answer, an approval) back to the server.

Two rules from [CONTRIBUTING.md](../../CONTRIBUTING.md) shape everything else:

- Clients present events and submit requests. Closing a client does not close
  its session. Closing a viewer tab, or quitting the viewer, leaves the work
  running on its server.
- A session is its event log. Durable transitions belong to the authoritative
  fold in `ev-protocol`; the viewer projection retains only presentation
  state.

The viewer is built on `ev-gui`, ev's own UI framework.
See the [ev-gui documentation](../ev-gui/README.md) for how views, entities,
and frames work. [Architecture](architecture.md) follows the data from the
server to the screen.

## Platform support

The viewer runs on macOS only; Linux is the server. The
[Makefile](../../Makefile) installs `ev.app` and an `ev-view` launcher only when `uname -s` is
`Darwin`, and `ev-gui` is cut down to a macOS backend (Metal, CoreText,
AppKit) plus a headless test platform. Viewer unit tests use that headless
platform; CONTRIBUTING notes that headless runs, including on Linux, do not
establish real font or frame performance, which needs a quiet macOS GUI
session (see [Development](development.md)).

## Launch the viewer

You usually start the viewer through the `ev` command, which
[`ev-cli`](../../crates/ev-cli/src/app.rs) forwards to the `ev-view` binary
launcher installed beside it. On macOS the launcher opens the exact app in
`APPDIR` (default `~/Applications`), also available through Spotlight:

```sh
ev view                    # open the window
ev view open SESSION       # open a session by id or prefix, any machine
ev view DIR                # create a local session in DIR and open it
ev view DIR --resume ID    # open an existing local session in DIR
```

`ev view` connects to the local server first and starts one if none answers
without opportunistically upgrading a running daemon
(see `Paths::local` in [paths.rs](../../crates/ev-cli/src/paths.rs)). It then
runs `ev-view` with `EV_STATE`, `EV_HOME`, `CODEX_HOME`, and `EV_BIN` set. For
commands that open a window, `ev` spawns the viewer detached in its own
process group with its standard streams sent to null; `sessions`, `dump`, and
`perf` run in the foreground. A directory launch creates the session itself
and hands the viewer `open --local ID`
([view.rs](../../crates/ev-cli/src/view.rs)). `perf` and a
non-live `dump` do not need a server, so `ev view` does not start one for them.

Normal launches (`ev-view`, `open`, and `settings`) reuse the running viewer
for the same local state and configuration paths. They activate its window and
open the requested session without replacing its tabs. A settings-only instance
can open the main window on a later launch. Dock reopens also activate or restore
the main window. Performance windows remain independent processes.

The viewer coordinates launches through a private lease and authenticated
loopback endpoint under `EV_STATE/viewer-instances`. Configuration identity
includes the local socket, settings path, `CODEX_HOME`, and `HOME`. A successful
handoff means the existing viewer accepted the request, not that session discovery
has completed. Up to 32 unresolved forwarded session launches wait for discovery;
further requests show a failure notification instead of discarding older targets.
A failed or uncertain handoff does not start a duplicate viewer.

The installed app launcher uses the standalone CLI to start an absent server.
Terminal launches preserve their PATH; Spotlight launches append conventional
Homebrew and user tool directories after the inherited PATH, without running
shell profiles. The raw bundled `ev-view` itself never starts a server. Without one, the sidebar shows the
discovery error and suggests running `ev` or `ev serve`
([feed.rs](../../crates/ev-view/src/feed.rs)).

### Commands of the `ev-view` binary

[main.rs](../../crates/ev-view/src/main.rs) matches the arguments directly;
there is no flag parser. These are all the forms it accepts:

| Command | Effect |
| --- | --- |
| `ev-view` | Open the main window. |
| `ev-view open SESSION` | Open the window and select the session whose id starts with `SESSION`, on any machine, once a listing names it. |
| `ev-view open --local ID` | As `open`, but only on the local server and only for a full 32-character lowercase hex id. |
| `ev-view settings` | Open only the Settings window. |
| `ev-view sessions` | Print the sessions of every machine and exit. |
| `ev-view dump [--full] FILE` | Print a session log file (JSON lines) as text. |
| `ev-view dump [--full] --live SESSION` | Print a session as its server has it now, up to the live frame. |
| `ev-view sound-test` | Play the notification cues. |
| `ev-view showcase` | Open the independent [synthetic feed showcase](showcase.md), without a server. |

`dump --full` keeps visible multiline text but never private replay,
reasoning, or recalled facts; attachments are counted, not exported
(`DUMP_USAGE` in [cli.rs](../../crates/ev-view/src/cli.rs)).

Builds with the `perf` Cargo feature add `ev-view perf` (the benchmark runner,
with switches such as `--write-baseline`). The
[Makefile](../../Makefile) targets `view-perf` and `view-perf-baseline` build
and run it. [Development](development.md) covers them.

Any other argument prints the usage line and exits with status 2.

## The crate map

The viewer is split into five packages. Application state and session policy
stay in `ev-view`; the other four are reusable components that know nothing
about the application.

| Crate | Owns | Main modules |
| --- | --- | --- |
| [`ev-view`](../../crates/ev-view/src/main.rs) | The binary: the window, sidebar, workbench, session views, pages, CLI commands, and application benchmarks. | `root`, `session`, `feed`, `cards`, `composer`, ... |
| [`ev-view-document`](../../crates/ev-view-document/src/lib.rs) | Bounded document presentation, media preparation, and resource loading. | `markdown`, `diagram`, `svg`, `images`, `file_preview` |
| [`ev-view-editor`](../../crates/ev-view-editor/src/lib.rs) | Native file editing with worker-owned syntax highlighting and a small vim command set. | `file_editor` |
| [`ev-view-terminal`](../../crates/ev-view-terminal/src/lib.rs) | The terminal: a login shell on its own pty, the grid its output parses into, and the element that draws it. | `pty`, `screen`, `keys`, `element`, `actions` |
| [`ev-view-ui`](../../crates/ev-view-ui/src/lib.rs) | Shared controls, the prompt text editor, theme, icons, selection, and viewer instrumentation. | `theme`, `editor`, `controls`, `icons`, `selection`, `perf`, `border`, `bench` |

`ev-view` imports the component modules at its crate root with private `use`
items (for example `use ev_view_ui::theme;` and
`use ev_view_document::markdown;` in
[main.rs](../../crates/ev-view/src/main.rs)), so application code refers to
them as `crate::theme` or `crate::markdown`. [Components](components.md)
covers `ev-view-ui`, and [Documents](documents.md) covers the document and
editor crates.

### Viewer dependency direction

The five viewer packages form a one-way dependency graph: application to
document, editor, terminal, and UI; document to editor and UI; editor to UI;
terminal to UI. The edges below come from each crate's `Cargo.toml`.

```mermaid
flowchart TD
  App["ev-view"] --> Document["ev-view-document"]
  App --> Editor["ev-view-editor"]
  App --> Terminal["ev-view-terminal"]
  App --> UI["ev-view-ui"]
  Document --> Editor
  Document --> UI
  Editor --> UI
  Terminal --> UI
```

[check-crates.sh](../../scripts/check-crates.sh), which `make check` runs,
enforces the direction with `cargo tree`. Each component crate may depend only
on the ev crates listed here, in normal, build, and dev dependencies:

| Crate | Allowed ev dependencies |
| --- | --- |
| `ev-view-ui` | `ev-mermaid`, `ev-gui*` |
| `ev-view-editor` | `ev-view-ui`, `ev-mermaid`, `ev-gui*` |
| `ev-view-terminal` | `ev-view-ui`, `ev-mermaid`, `ev-gui*` |
| `ev-view-document` | `ev-view-editor`, `ev-view-ui`, `ev-client`, `ev-protocol`, `ev-mermaid`, `ev-visuals`, `ev-validate`, `ev-gui*` |

The same script keeps the foundations clean: `ev-protocol` depends on no other
ev crate, `ev-client` only on `ev-protocol`, and `ev-gui` on no ev crate
outside the `ev-gui*` family.

Why split at all? The boundaries keep session and card policy out of reusable
components and allow focused builds and tests of each package. CONTRIBUTING
says the split is not a measured speedup. Keep application benchmark cases in
`ev-view`; shared measurement primitives live in `ev-view-ui`.

`cargo test -p ev-view` does not run the component crates' unit tests. Use
`make view-test`, which tests all five packages.

## Where the code lives

The modules of [crates/ev-view/src](../../crates/ev-view/src), grouped by
purpose. Each file opens with a `//!` comment that says what it owns; read it
first.

**Entry and text commands.** [main.rs](../../crates/ev-view/src/main.rs)
(argument matching, `setup`, the window and menus),
[cli.rs](../../crates/ev-view/src/cli.rs) (`sessions`, `dump`),
[dump.rs](../../crates/ev-view/src/dump.rs) (plain-text transcripts),
[bench.rs](../../crates/ev-view/src/bench.rs) (`ev-view perf`).

**Talking to servers and disk.** [feed.rs](../../crates/ev-view/src/feed.rs)
(threads that list machines, follow sessions, notifications, voice, memory,
and machine health), [record.rs](../../crates/ev-view/src/record.rs) (small
JSON records in `$EV_STATE`),
[workbench_store.rs](../../crates/ev-view/src/workbench_store.rs) (the
private single-writer workbench and draft store),
[settings.rs](../../crates/ev-view/src/settings.rs) (local settings).

**The window.** [root.rs](../../crates/ev-view/src/root.rs) and
[root/](../../crates/ev-view/src/root) (sidebar, tabs, workbench columns,
palette, pages, history, session setup, persistence),
[layout.rs](../../crates/ev-view/src/layout.rs),
[placement.rs](../../crates/ev-view/src/placement.rs),
[crumbs.rs](../../crates/ev-view/src/crumbs.rs),
[attention.rs](../../crates/ev-view/src/attention.rs),
[shortcuts.rs](../../crates/ev-view/src/shortcuts.rs),
[page.rs](../../crates/ev-view/src/page.rs). See [Workspace](workspace.md).

**One session.** [session.rs](../../crates/ev-view/src/session.rs) and
[session/](../../crates/ev-view/src/session) (following the stream, the
transcript list, composing, steering, search, forks, files),
[subagent.rs](../../crates/ev-view/src/subagent.rs) (children of subagent
calls), [refs.rs](../../crates/ev-view/src/refs.rs) (links from an answer to
the shell runs behind it).

**Transcript content.** [cards.rs](../../crates/ev-view/src/cards.rs),
[tools.rs](../../crates/ev-view/src/tools.rs),
[terminal.rs](../../crates/ev-view/src/terminal.rs) (a shell's transcript
tail) and [root/terminal.rs](../../crates/ev-view/src/root/terminal.rs) (the
terminal tab, see [Terminal](terminal.md)),
[diff.rs](../../crates/ev-view/src/diff.rs),
[timeline.rs](../../crates/ev-view/src/timeline.rs),
[flame.rs](../../crates/ev-view/src/flame.rs),
[goal.rs](../../crates/ev-view/src/goal.rs),
[jev.rs](../../crates/ev-view/src/jev.rs),
[question.rs](../../crates/ev-view/src/question.rs),
[review.rs](../../crates/ev-view/src/review.rs),
[comments.rs](../../crates/ev-view/src/comments.rs),
[annotation.rs](../../crates/ev-view/src/annotation.rs). See
[Feed](feed.md) and [Canvas and markup](canvas.md).

**Writing to a session.** [composer.rs](../../crates/ev-view/src/composer.rs),
[commands.rs](../../crates/ev-view/src/commands.rs),
[draft_editor.rs](../../crates/ev-view/src/draft_editor.rs),
[dictate.rs](../../crates/ev-view/src/dictate.rs) and the
[dictation](dictation.md) crate it hosts,
[voice.rs](../../crates/ev-view/src/voice.rs),
[sound.rs](../../crates/ev-view/src/sound.rs). See [Composer](composer.md).

**Pages and panels.** [inspector.rs](../../crates/ev-view/src/inspector.rs),
[summary.rs](../../crates/ev-view/src/summary.rs),
[changes.rs](../../crates/ev-view/src/changes.rs),
[machine.rs](../../crates/ev-view/src/machine.rs),
[activity.rs](../../crates/ev-view/src/activity.rs),
[processes.rs](../../crates/ev-view/src/processes.rs),
[projects.rs](../../crates/ev-view/src/projects.rs),
[memory.rs](../../crates/ev-view/src/memory.rs),
[notify.rs](../../crates/ev-view/src/notify.rs),
[archives.rs](../../crates/ev-view/src/archives.rs),
[archive_review.rs](../../crates/ev-view/src/archive_review.rs),
[connect_machine.rs](../../crates/ev-view/src/connect_machine.rs),
[new_session.rs](../../crates/ev-view/src/new_session.rs),
[directory_session.rs](../../crates/ev-view/src/directory_session.rs),
[work_project_manager.rs](../../crates/ev-view/src/work_project_manager.rs).
See [Panels](panels.md).

## Viewer documents

| Document | Covers |
| --- | --- |
| [Architecture](architecture.md) | How data flows from the server through `ev-client` and the projection to views, and how requests go back. |
| [Workspace](workspace.md) | Window layout: sidebar, attention, tabs, columns, crumbs, placement, new sessions. |
| [Terminal](terminal.md) | The terminal tab: its shell, its grid, its keys, and what it does not do yet. |
| [Feed](feed.md) | The session feed: cards, activity, timeline. |
| [Composer](composer.md) | The composer, draft editor, mentions, questions, and voice. |
| [Canvas and markup](canvas.md) | Drawing on an image or a blank sheet: tools, keys, labels, limits, and what a save produces. |
| [Commands](commands.md) | Keyboard shortcuts, the command palette, and actions. |
| [Documents](documents.md) | Markdown, diagrams, SVG, images, file preview and editor. |
| [Components](components.md) | `ev-view-ui`: theme, icons, controls, prompt editor, selection, perf. |
| [Panels](panels.md) | Machines, projects, memory, processes, settings, notifications, archives, review, inspector. |
| [Development](development.md) | Building, testing, headless tests, `ev-view perf`, benchmarks. |
| [ev-gui](../ev-gui/README.md) | The UI framework the viewer is built on. |
