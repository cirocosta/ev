# Documentation

These guides help you use and develop ev, a coding agent whose work runs on
a server and outlives its clients. Use the command-line interface (CLI) or
the viewer, ev's macOS desktop app, to work with it. Read
[Getting started](getting-started.md) first.

The ev server, the process `ev serve` runs, owns sessions: units of agent
work independent of clients. A client sends requests and reads events
through the server's Hypertext Transfer Protocol (HTTP) application
programming interface (API). Each session offers its model tools,
capabilities such as reading files or running commands.

A machine is a reachable host running an ev server. A pod is an isolated
place where a pod session's core tools (the shell, `experiment`, and file
tools) run: a Kubernetes pod, a Docker container, or a directory on a
machine reached over Secure Shell (SSH). The session's other tools stay on
the server. Read
[Remote machines and pods](remote.md) for choosing where work runs.

```mermaid
flowchart LR
  CLI["CLI"] -->|"requests"| Server["ev server"]
  Viewer["Viewer: ev-view"] -->|"requests"| Server
  Server -->|"events"| CLI
  Server -->|"events"| Viewer
  Server -->|"owns"| Sessions["Sessions"]
  Sessions -->|"offer"| Tools["Tools"]
  Server -->|"coordinates with"| Machines["Other machines: ev servers"]
  Tools -->|"core tools can run in"| Pods["Pods"]
  Viewer -->|"uses"| Components["ev-view-ui, ev-view-editor,<br/>ev-view-document, ev-view-terminal"]
  Viewer -->|"draws with"| Gui["ev-gui"]
  Components -->|"draw with"| Gui
```

The server owns the work; clients display it and send requests. The viewer
uses four supporting Rust crates (packages) and ev-gui, its user interface
(UI) framework.
Session ownership is in `Manager` in
[ev-session/lib.rs](../crates/ev-session/src/lib.rs); the server's HTTP
boundary is in [ev-server/lib.rs](../crates/ev-server/src/lib.rs).

## Using ev

A provider is a model backend. Model Context Protocol (MCP) connects
external tools. Jev, ev's judge, answers a yes or no question from the
evidence a session gathers. `ev decide` prints its verdict as JavaScript
Object Notation (JSON) for scripts and continuous integration (CI) gates.

| Guide | What it covers |
| --- | --- |
| [Getting started](getting-started.md) | What ev is, its core concepts, the ev server, and a first session from the CLI. |
| [Sessions](sessions.md) | Starting, inputs, finding, resuming, archiving, and deleting sessions from the CLI. |
| [Remote machines and pods](remote.md) | Remote servers, machines, pod sessions, and compute pools. |
| [Providers and settings](providers.md) | Model providers, connections and roles, credentials, and settings.json. |
| [MCP servers](mcp.md) | Adding Model Context Protocol servers, trusting them, and signing in. |
| [Memory](memory.md) | Machine, project, and session facts: recall, proposals, and consolidation. |
| [Decisions in scripts](decide.md) | `ev decide`: Jev's verdict as JSON for scripts and CI gates. |

## Session tools

A skill is a directory with a `SKILL.md` file that a session can load. Code
mode lets the model compose tool calls in a bounded program.

| Guide | What it covers |
| --- | --- |
| [Session tools](tools.md) | The tools a session offers its model, skills, code mode, and the browser. |
| [Subagents](subagents.md) | Delegating work to child sessions under a shared budget. |
| [Computer control](computer.md) | The `computer` tool, plus the `view_artifact` and `record` tools. |
| [Computer control reference](computer-reference.md) | Computer tool results, refs, bounds, and platform setup. |

## Server HTTP API

| Guide | What it covers |
| --- | --- |
| [HTTP API](http-api.md) | Reaching the server, identity, conventions, errors, and streams. |
| [HTTP API routes](http-api-routes.md) | Every server route with its access rule and limits. |
| [Session commands](http-api-commands.md) | Steering a running session: each command, its fields, preconditions, and repeat behavior. |

## Storage and microVMs

A volume is a server-owned directory that holds a session's files. A
microVM is a small Linux guest that `ev vm` starts under the Firecracker
virtual machine monitor.

| Guide | What it covers |
| --- | --- |
| [Volumes](volumes.md) | Server-owned session directories, how inputs fill them, and transfer between servers. |
| [MicroVMs](microvms.md) | The experimental `ev vm` Firecracker lifecycle. |

## The desktop viewer

Start with [Viewer overview](ev-view/README.md) for launching the app and
understanding its crate boundaries. The viewer renders Markdown, Mermaid
diagrams, and Scalable Vector Graphics (SVG) documents.

| Guide | What it covers |
| --- | --- |
| [Viewer overview](ev-view/README.md) | What the viewer is, launching it, and its crate map. |
| [Architecture](ev-view/architecture.md) | How server events reach the screen and how requests go back. |
| [Workspace](ev-view/workspace.md) | The window: sidebar, tabs, columns, projects, and new sessions. |
| [Feed](ev-view/feed.md) | How a session's events become rows, cards, shell output, search, and comments. |
| [Activity groups](ev-view/activity-groups.md) | How runs of tool calls and thinking fold under one header row. |
| [Composer](ev-view/composer.md) | The message input: modes, attachments, mentions, questions, and voice. |
| [Canvas and markup](ev-view/canvas.md) | Drawing on an image or a blank sheet: tools, keys, labels, limits, and saves. |
| [Commands](ev-view/commands.md) | Actions, key bindings, the command palette, and slash commands. |
| [Components](ev-view/components.md) | The `ev-view-ui` crate: theme, icons, controls, editor, and perf tools. |
| [Development](ev-view/development.md) | Building, running, testing, measuring, and packaging the viewer. |
| [Dictation](ev-view/dictation.md) | Computer-wide dictation with left Option-Space. |
| [Documents](ev-view/documents.md) | Markdown, Mermaid, SVG, and images, the preview, and the file editor. |
| [Forks](ev-view/forks.md) | Continuing a session independently from a recorded message. |
| [Panels](ev-view/panels.md) | Machines, projects, memory, settings, archives, changes, and other secondary surfaces. |
| [Plan mode](ev-view/planning.md) | Drafting a plan, reviewing it, and implementing it as an audited goal. |
| [Feed showcase](ev-view/showcase.md) | An offline window of synthetic feed scenarios for styling work. |
| [Terminal](ev-view/terminal.md) | The terminal tab: where its shell runs, its keys, and its limits. |

## ev-gui: the UI framework

The viewer draws with ev-gui. Start with the
[ev-gui overview](ev-gui/README.md), then read these guides in order.
The input guide covers input method editor (IME) support for composing text
from keystrokes.

| Guide | What it covers |
| --- | --- |
| [ev-gui overview](ev-gui/README.md) | What ev-gui is, its mental model, and a first window. |
| [App and entities](ev-gui/app-and-entities.md) | Who owns UI state, and how updates, notify, and effects work. |
| [Async](ev-gui/async.md) | Executors, tasks, cancellation, and timers. |
| [Elements](ev-gui/elements.md) | Views, components, element phases, `div`, and element state. |
| [Custom elements](ev-gui/custom-elements.md) | Writing your own `Element`, phase by phase. |
| [Layout and style](ev-gui/layout-and-style.md) | How style methods become a `Style` and laid-out bounds. |
| [Layout engine](ev-gui/layout-engine.md) | The `ev-gui-layout` crate: flex, block, and leaf layout and its cache. |
| [Frames](ev-gui/frames.md) | Invalidation, the frame clock, view caching, and hit testing. |
| [Input](ev-gui/input.md) | Mouse and key dispatch, focus, actions, keymaps, IME, and drag and drop. |
| [Text](ev-gui/text.md) | Fonts, shaping, line layout, wrapping, and glyph sprites. |
| [Rendering](ev-gui/rendering.md) | Scenes, draw order, batches, the Metal renderer, and the atlas. |
| [Platform](ev-gui/platform.md) | The platform seam, the macOS backend, and the test platform. |
| [Lists and animation](ev-gui/lists-and-animation.md) | Scrolling, `uniform_list`, `list`, overlays, and animation. |
| [Testing](ev-gui/testing.md) | Headless UI tests and what a pass proves. |
| [Performance](ev-gui/performance.md) | What keeps frames cheap, current costs, and rules for your views. |

## Crates

The root [Cargo.toml](../Cargo.toml) selects `ev-cli` and `ev-validate` as
`default-members`, so bare `cargo test` runs only those two packages.
Use `make test` to run the whole workspace; [Makefile](../Makefile) defines
the test targets.

A fold applies events to build state. The transcript view model is the
data the viewer draws; both belong to `ev-protocol` in
[ev-protocol/lib.rs](../crates/ev-protocol/src/lib.rs).
A worker is the `ev worker` process the server runs inside a pod or on an
SSH machine.

| Crates | What they hold |
| --- | --- |
| `ev-cli` | Terminal client and executable composition |
| `ev-server`, `ev-session` | HTTP service and local server lifecycle; durable session ownership, execution, and recovery |
| `ev-protocol`, `ev-client` | Session event types, their fold, and the transcript view model; a blocking client of the server API |
| `ev-provider` | Native model transports, machine credentials, and the Claude Code adapter |
| `ev-tools`, `ev-browser`, `ev-computer`, `ev-mcp`, `ev-voice`, `ev-dictation` | Session-owned tools; Chrome control; desktop control; MCP clients; dictation through a ChatGPT subscription and audio capture; the viewer's computer-wide dictation |
| `ev-store`, `ev-remote`, `ev-vm` | Project resources and memory; worker bundles, SSH workers, and discovery of machines on your Tailscale network; Firecracker lifecycle |
| `ev-mermaid`, `ev-visuals`, `ev-validate` | Mermaid parsing and layout; bounded SVG preparation; headless validation of chat visuals |
| `ev-view`, `ev-view-ui`, `ev-view-editor`, `ev-view-document`, `ev-view-terminal` | The macOS viewer; shared controls; file editor; document presentation; interactive terminal |
| `ev-gui`, `ev-gui-macros`, `ev-gui-layout` | The UI framework; procedural macros; flex, block, and leaf layout engine |

## Proposals

A product requirements document (PRD) describes proposed work; it is not a
guide to current behavior. Its status tells you how to read it:

- `draft`: still being shaped.
- `ready`: accepted, none of it shipped.
- `in-progress`: part has shipped, and the PRD lists only what remains.

A PRD whose work has all shipped is deleted, so the guides describe
current behavior.

| Proposal | Status | What it covers |
| --- | --- | --- |
| [Fleet file workspaces](prds/001-fleet-file-workspaces.md) | `in-progress` | Machine file access, independent file surfaces, and remaining feed work. |
| [Native PR babysitting](prds/002-native-pr-babysitting.md) | `ready` | Event-driven care of an existing pull request. |
| [Child-session lifetimes](prds/003-child-session-lifetimes.md) | `ready` | Archiving task-scoped children and bounded completion checks. |

Each proposal has companion documents, such as task lists, contracts, and
verification plans:

- [Fleet file workspaces: requirements](prds/001-fleet-file-workspaces/requests.md)
- [Fleet file workspaces: filesystem contract](prds/001-fleet-file-workspaces/filesystem.md)
- [Fleet file workspaces: core tasks](prds/001-fleet-file-workspaces/core-tasks.md)
- [Fleet file workspaces: feed tasks](prds/001-fleet-file-workspaces/feed-tasks.md)
- [Fleet file workspaces: management tasks](prds/001-fleet-file-workspaces/management-tasks.md)
- [Fleet file workspaces: feed visual-system contract](prds/001-fleet-file-workspaces/feed.md)
- [Fleet file workspaces: verification](prds/001-fleet-file-workspaces/verification.md)
- [Native PR babysitting: implementation tasks](prds/002-native-pr-babysitting/tasks.md)
- [Native PR babysitting: contract](prds/002-native-pr-babysitting/contract.md)
- [Child-session lifetimes: implementation tasks](prds/003-child-session-lifetimes/tasks.md)
- [Child-session lifetimes: contract](prds/003-child-session-lifetimes/contract.md)
- [Child-session lifetimes: verification](prds/003-child-session-lifetimes/verification.md)

## Conventions

Keep each guide at or under 300 lines and link to the source it describes.
Run `make docs-check` after editing to check document lengths, local files,
and heading links. The check does not fetch link targets or verify claims
against source. Read [CONTRIBUTING.md](../CONTRIBUTING.md) for the rest of
the contribution workflow.
