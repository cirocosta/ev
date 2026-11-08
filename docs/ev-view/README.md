# The desktop viewer

The viewer is ev's native macOS client for sessions, the server-owned units
of agent work. It lets you follow work across machines, send messages, and
answer questions and tool approvals from one window. Read
[Getting started](../getting-started.md) first for the session and server
basics.

## What the viewer is

The ev server, the process that `ev serve` runs, owns each session and its
journal: the append-only, durable record of that session. The viewer reads
session events and sends requests back to the server. Closing a session tab
or quitting the viewer leaves the session running on its server. The viewer
keeps presentation state, not another authority for session state; read
[Architecture](architecture.md) for the event and request paths.

A machine is a reachable host running an ev server. The viewer lists
sessions from machines the local server discovers and can reach; read
[Machines](../remote.md#machines) for discovery and connection setup.
It shows each open session in a feed, the surface that displays its events.
[Workspace](workspace.md) explains the window's sidebar and workbench, its
columns and tabs.

The viewer uses ev-gui, ev's user interface (UI) framework. Read the
[ev-gui overview](../ev-gui/README.md) for views, entities, and frames.
[CONTRIBUTING.md](../../CONTRIBUTING.md) defines the client and server
ownership rules.

## Platform support

Native viewer windows run only on macOS. The
[Makefile](../../Makefile) installs `ev.app` and an `ev-view` wrapper script
beside `ev` on macOS by default. The framework supplies a macOS platform and
a headless test platform; `current_platform` in
[platform.rs](../../crates/ev-gui/src/platform.rs) rejects native window
launches on other platforms.

Linux supports viewer builds and headless tests. Those tests do not prove
real font or frame performance; read
[Testing](../ev-gui/testing.md#what-headless-tests-prove-and-what-they-do-not)
for their limits and [Development](development.md) for build and test commands.

## Launch the viewer

Install the [build prerequisites](../../README.md#build-and-install) and
follow the installation instructions there. Start the installed viewer
with `ev view`, or open `ev.app` through Spotlight. The `APPDIR` make variable
sets where `make install` puts `ev.app`; it defaults to `~/Applications`
(for example, `make install APPDIR=/Applications`).

```sh
ev view                    # open or activate the main window
ev view open SESSION       # open a session by ID or prefix across machines
ev view DIR                # create a local session in DIR and open it
ev view DIR --resume ID    # open an existing local session in DIR
```

`ev view` also passes `settings`, `sessions`, `dump`, `perf`, and `showcase`
to the viewer;
[The `ev-view` command line](development.md#the-ev-view-command-line)
explains them.

Replace `SESSION` with a session ID or distinctive prefix, `DIR` with an
existing directory, and `ID` with a local session's lowercase hexadecimal
ID or unique prefix of at most 32 characters. Use an explicit path such as
`./open` for a directory named `open`, `settings`, `sessions`, `dump`, `perf`,
or `showcase`, because those bare names select commands instead.
`ev view open SESSION` selects the first matching session it finds rather
than rejecting an ambiguous prefix. Use a full ID when in doubt. The
`--resume` form requires the session to use the same directory; it does not
create a session. Directory launches resolve the session in the
command-line interface (CLI) and pass `open --local ID` to the viewer,
using a full 32-character lowercase hexadecimal ID. Implementation:
[view.rs](../../crates/ev-cli/src/view.rs) and
[open.rs](../../crates/ev-view/src/root/open.rs).

If a directory launch cannot confirm creation, inspect `ev sessions`
before retrying. The session may exist even though the command reports an
error. If it exists, use `ev view DIR --resume ID` to avoid creating a
second session; see [view.rs](../../crates/ev-cli/src/view.rs).

The `ev` command prefers the `ev-view` wrapper beside it, falls back to
`PATH`, and passes its state and configuration paths to it. For window
commands, the wrapper opens `ev.app` through macOS Launch Services;
`sessions`, `dump`, and `perf` run the binary directly.

The bundle holds both the `ev-view` binary and a launcher script, which runs
`ev view --exec` to connect to the local server or start one. Spotlight
launches use this script too. Because Launch Services can supply a minimal
`PATH`, the script keeps that path (or `/usr/bin:/bin` if empty or unset)
and appends Homebrew and user tool directories without running shell
profiles, so commands can find tools installed there. See
[install.sh](../../packaging/macos/install.sh) and
[app.rs](../../crates/ev-cli/src/app.rs).

Only the main window, `open`, and `settings` reuse a matching running viewer:
one with the same server socket, settings path, `$CODEX_HOME` (the Codex CLI
directory), and `HOME`. Other commands run independently; see
[main.rs](../../crates/ev-view/src/main.rs).

```mermaid
flowchart TD
  Cmd["ev view ARGS"] --> Need{"Needs a server?"}
  Need -->|"no: perf, showcase, dump without --live"| Launcher["ev-view wrapper"]
  Need -->|yes| Local["Connect to local server, start one if absent"]
  Local --> Dir{"DIR given?"}
  Dir -->|yes| Resolve["Create or resume session, forward open --local ID"]
  Dir -->|no| Launcher
  Resolve --> Launcher
  Launcher --> Normal{"Main window, open, or settings?"}
  Normal -->|no| Independent["Run command independently"]
  Normal -->|yes| Running{"Matching viewer running?"}
  Running -->|yes| Forward["Send request and activate window"]
  Running -->|no| Window["Start a new viewer"]
```

Window launches never replace a running server. `ev view sessions` and
`ev view dump --live` restart the local server when its build differs and no
session has active work, unless the CLI is a `-dirty` build (one made from
uncommitted changes). Commands that connect refuse an incompatible
application programming interface (API) version. See `Paths::local` in
[paths.rs](../../crates/ev-cli/src/paths.rs) and
[view.rs](../../crates/ev-cli/src/view.rs).

A matching viewer accepts requests on a loopback Transmission Control
Protocol (TCP) port. It records the port and a random token in an
owner-only `endpoint` file under `$EV_STATE/viewer-instances`, inside its
state directory, and accepts only requests that carry that token. Sending
a request never starts a duplicate viewer if delivery fails or is uncertain;
see [instance.rs](../../crates/ev-view/src/instance.rs).
Acceptance does not mean the session is already open: at most 32 forwarded
session requests can wait for discovery before further requests show a
failure notification; see [open.rs](../../crates/ev-view/src/root/open.rs).

The `ev-view` binary inside the bundle never starts a server; without one,
its sidebar suggests running `ev` or `ev serve`; see
[feed.rs](../../crates/ev-view/src/feed.rs).

## The crate map

`VIEW_CRATES` in the [Makefile](../../Makefile) lists five viewer crates.
Application state and session policy belong only in `ev-view`.

| Crate | Owns | Entry point |
| --- | --- | --- |
| `ev-view` | Windows, sidebar, workbench, session views, panels, commands, and application benchmarks. | [main.rs](../../crates/ev-view/src/main.rs) |
| `ev-view-document` | Bounded document presentation, media preparation, and resource loading. | [ev-view-document/lib.rs](../../crates/ev-view-document/src/lib.rs) |
| `ev-view-editor` | Native file editing and bounded worker-owned syntax highlighting. | [ev-view-editor/lib.rs](../../crates/ev-view-editor/src/lib.rs) |
| `ev-view-terminal` | Remote terminal presentation, cached-history scrolling, selection, input intents, and text-grid rendering. The server owns the shell and terminal parser. | [ev-view-terminal/lib.rs](../../crates/ev-view-terminal/src/lib.rs) |
| `ev-view-ui` | Shared controls, prompt text editor, theme, icons, selection, and instrumentation. | [ev-view-ui/lib.rs](../../crates/ev-view-ui/src/lib.rs) |

### Viewer dependency direction

Each arrow in this one-way graph means "depends on" and follows the crates'
`Cargo.toml` files:

```mermaid
flowchart TD
  App["ev-view"] -->|uses| Document["ev-view-document"]
  App -->|uses| Editor["ev-view-editor"]
  App -->|uses| Terminal["ev-view-terminal"]
  App -->|uses| UI["ev-view-ui"]
  Document -->|uses| Editor
  Document -->|uses| UI
  Editor -->|uses| UI
  Terminal -->|uses| UI
```

[check-crates.sh](../../scripts/check-crates.sh), which `make check` runs,
enforces the boundaries with `cargo tree`. Each component crate may reach
only these other ev crates through normal, build, and dev dependencies:

| Crate | Allowed ev dependencies |
| --- | --- |
| `ev-view-ui` | `ev-mermaid`, `ev-gui*` |
| `ev-view-editor` | `ev-view-ui`, `ev-mermaid`, `ev-gui*` |
| `ev-view-terminal` | `ev-view-ui`, `ev-mermaid`, `ev-gui*` |
| `ev-view-document` | `ev-view-editor`, `ev-view-ui`, `ev-client`, `ev-protocol`, `ev-mermaid`, `ev-visuals`, `ev-validate`, `ev-gui*` |

The `ev-gui*` pattern means crates in the framework family. The same script
keeps `ev-protocol` independent of other ev crates, permits `ev-client` to
reach only `ev-protocol`, and confines ev-gui to its framework family.

These boundaries keep session and feed policy out of reusable components
and allow focused builds and tests. Keep application benchmark cases in
`ev-view` and shared measurement primitives in `ev-view-ui`.

`make view-test` runs all five crates' tests; `cargo test -p ev-view` does
not. Read [Development](development.md) for the verification workflow.

## Where the code lives

**Entry and text commands.** [main.rs](../../crates/ev-view/src/main.rs)
handles arguments, setup, windows, and menus;
[instance.rs](../../crates/ev-view/src/instance.rs) coordinates launches;
[cli.rs](../../crates/ev-view/src/cli.rs) and
[dump.rs](../../crates/ev-view/src/dump.rs) print sessions and feed content;
[showcase.rs](../../crates/ev-view/src/showcase.rs) provides synthetic feed
scenarios; [bench.rs](../../crates/ev-view/src/bench.rs) runs performance
cases when the `perf` feature is enabled.

**Servers and local storage.** [feed.rs](../../crates/ev-view/src/feed.rs)
runs threads that list machines and follow server events;
[record.rs](../../crates/ev-view/src/record.rs) stores small local records;
[workbench_store.rs](../../crates/ev-view/src/workbench_store.rs) keeps
private, single-writer workbench and draft storage;
[settings.rs](../../crates/ev-view/src/settings.rs) manages local settings.

**The window.** [root.rs](../../crates/ev-view/src/root.rs) coordinates the
sidebar, tabs, columns, navigation, and session setup;
[layout.rs](../../crates/ev-view/src/layout.rs),
[placement.rs](../../crates/ev-view/src/placement.rs),
[crumbs.rs](../../crates/ev-view/src/crumbs.rs),
[attention.rs](../../crates/ev-view/src/attention.rs),
[shortcuts.rs](../../crates/ev-view/src/shortcuts.rs), and
[page.rs](../../crates/ev-view/src/page.rs) support those surfaces.
Read [Workspace](workspace.md).

**One session.** [session.rs](../../crates/ev-view/src/session.rs) and its
submodules follow events and manage the feed, composing, search, and files;
[subagent.rs](../../crates/ev-view/src/subagent.rs) follows child sessions,
the sessions a session delegates work to ([Subagents](../subagents.md));
[fork_intents.rs](../../crates/ev-view/src/fork_intents.rs) retains pending
retries for forks, independent continuations from a recorded message;
[refs.rs](../../crates/ev-view/src/refs.rs) resolves answer references to
shell runs. Read [Feed](feed.md) and [Forks](forks.md).

**Feed content.** [cards.rs](../../crates/ev-view/src/cards.rs),
[tools.rs](../../crates/ev-view/src/tools.rs),
[terminal.rs](../../crates/ev-view/src/terminal.rs), and
[diff.rs](../../crates/ev-view/src/diff.rs) present rows and shell output.
[timeline.rs](../../crates/ev-view/src/timeline.rs) and
[flame.rs](../../crates/ev-view/src/flame.rs) present execution timing;
[goal.rs](../../crates/ev-view/src/goal.rs) shows a session's goal: its
objective, status, turn budget, and **Pause** and **Resume** ([Plan
mode](planning.md)). [jev.rs](../../crates/ev-view/src/jev.rs),
[question.rs](../../crates/ev-view/src/question.rs),
[review.rs](../../crates/ev-view/src/review.rs),
[comments.rs](../../crates/ev-view/src/comments.rs), and
[annotation.rs](../../crates/ev-view/src/annotation.rs) provide verdicts from
Jev (ev's judge, see [Decisions in scripts](../decide.md)), questions, review
comments, and image markup; read [Canvas and markup](canvas.md). The terminal
tab is separate from shell output; its application integration lives in
[root/terminal.rs](../../crates/ev-view/src/root/terminal.rs).

**Writing to a session.** [composer.rs](../../crates/ev-view/src/composer.rs)
provides the composer, the session's message input;
[commands.rs](../../crates/ev-view/src/commands.rs) handles slash commands;
[draft_editor.rs](../../crates/ev-view/src/draft_editor.rs) hosts the file
editor. [dictate.rs](../../crates/ev-view/src/dictate.rs) hosts
`ev-dictation` on macOS; read [Dictation](dictation.md).
[voice.rs](../../crates/ev-view/src/voice.rs) and
[sound.rs](../../crates/ev-view/src/sound.rs) handle session voice and
notification cues. Read [Composer](composer.md).

**Pages and panels.** [inspector.rs](../../crates/ev-view/src/inspector.rs),
[summary.rs](../../crates/ev-view/src/summary.rs),
[skills.rs](../../crates/ev-view/src/skills.rs),
[changes.rs](../../crates/ev-view/src/changes.rs),
[machine.rs](../../crates/ev-view/src/machine.rs),
[activity.rs](../../crates/ev-view/src/activity.rs),
[processes.rs](../../crates/ev-view/src/processes.rs),
[projects.rs](../../crates/ev-view/src/projects.rs),
[memory.rs](../../crates/ev-view/src/memory.rs),
[notify.rs](../../crates/ev-view/src/notify.rs),
[archives.rs](../../crates/ev-view/src/archives.rs), and
[archive_review.rs](../../crates/ev-view/src/archive_review.rs) supply
secondary surfaces.
[connect_machine.rs](../../crates/ev-view/src/connect_machine.rs),
[new_session.rs](../../crates/ev-view/src/new_session.rs),
[directory_session.rs](../../crates/ev-view/src/directory_session.rs), and
[work_project_manager.rs](../../crates/ev-view/src/work_project_manager.rs)
handle machine setup, session drafts, directory sessions, and projects.
Read [Panels](panels.md).

**Helpers.** [forms.rs](../../crates/ev-view/src/forms.rs) supplies form fields;
[collections.rs](../../crates/ev-view/src/collections.rs) has list and set APIs.

## Viewer documents

| Guide | What it covers |
| --- | --- |
| [Architecture](architecture.md) | How server events reach the screen and how requests go back. |
| [Workspace](workspace.md) | The window: sidebar, tabs, columns, projects, and new sessions. |
| [Feed](feed.md) | How a session's events become rows, cards, shell output, search, and comments. |
| [Activity groups](activity-groups.md) | How runs of tool calls and thinking fold under one header row. |
| [Composer](composer.md) | The message input: modes, attachments, mentions, questions, and voice. |
| [Commands](commands.md) | Actions, key bindings, the command palette, and slash commands. |
| [Canvas and markup](canvas.md) | Drawing on an image or a blank sheet: tools, keys, labels, limits, and saves. |
| [Components](components.md) | The `ev-view-ui` crate: theme, icons, controls, editor, and perf tools. |
| [Development](development.md) | Building, running, testing, measuring, and packaging the viewer. |
| [Dictation](dictation.md) | Computer-wide dictation with left Option-Space. |
| [Documents](documents.md) | Markdown, Mermaid, SVG, and images, the preview, and the file editor. |
| [Forks](forks.md) | Continuing a session independently from a recorded message. |
| [Panels](panels.md) | Machines, projects, memory, settings, archives, changes, and other secondary surfaces. |
| [Plan mode](planning.md) | Drafting a plan, reviewing it, and implementing it as an audited goal. |
| [Feed showcase](showcase.md) | An offline window of synthetic feed scenarios for styling work. |
| [Terminal](terminal.md) | The terminal tab: where its shell runs, its keys, and its limits. |
