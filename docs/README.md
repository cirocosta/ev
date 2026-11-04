# Documentation

These guides describe the code in this checkout. They cover the server HTTP API,
the `ev-view` application, and `ev-gui`, the UI framework it draws with.
[Decisions in scripts](decide.md) covers `ev decide`. Other CLI guides and the
provider guides are not written yet; run `ev --help` and read the source under
`crates/` for those.

```mermaid
flowchart LR
  Server["ev server"] -->|"events (HTTP)"| View["ev-view"]
  View -->|requests| Server
  View --> Components["ev-view-ui, ev-view-editor, ev-view-document"]
  View --> Gui["ev-gui"]
  Components --> Gui
  Gui --> Metal["macOS: AppKit, CoreText, Metal"]
```

## Server HTTP API

The [HTTP API overview](http-api.md) covers connecting and authenticating,
versions, conventions, errors and retry safety, and event streams. The
[route reference](http-api-routes.md) lists every route. [Subagents](subagents.md)
explains nested delegation, the shared tree budget, lifecycle fences, and passive
peer authorization.

## Native computer control

[Computer control](computer.md) covers accessibility trees, snapshot refs,
semantic actions, physical fallback, permissions and live desktop verification.

## ev-view: the desktop viewer

Start with the [overview](ev-view/README.md) to learn how to run the viewer and
how its crates fit together.

| Guide | What it covers |
| --- | --- |
| [Overview](ev-view/README.md) | Launching the viewer, crate map, module tour |
| [Architecture](ev-view/architecture.md) | How server events become pixels, and how requests go back |
| [Workspace](ev-view/workspace.md) | Window layout: sidebar, columns, tabs, new sessions |
| [Feed](ev-view/feed.md) | The session transcript: cards, tool runs, terminal output, timeline |
| [Composer](ev-view/composer.md) | Writing messages: drafts, attachments, questions, voice |
| [Commands](ev-view/commands.md) | Keyboard shortcuts, the command palette, slash commands |
| [Documents](ev-view/documents.md) | Markdown, diagrams, SVG, images, file preview and editor |
| [Components](ev-view/components.md) | `ev-view-ui`: theme, icons, controls, prompt editor, perf hooks |
| [Panels](ev-view/panels.md) | Machines, projects, memory, settings, notifications, archives, changes, inspector |
| [Development](ev-view/development.md) | Building, testing, measuring, and packaging the viewer |

## ev-gui: the UI framework

`ev-gui` started as Zed's gpui and is now ev's own. These guides teach it from
the ground up; read them in order if you are new to ev-gui. The
[overview](ev-gui/README.md) explains the mental model.

| Guide | What it covers |
| --- | --- |
| [Overview](ev-gui/README.md) | Lineage, mental model, subsystems, a first window |
| [App and entities](ev-gui/app-and-entities.md) | Who owns state, updates, notify, observe, events, effects |
| [Async](ev-gui/async.md) | Executors, tasks, cancellation, timers, the dispatcher |
| [Elements](ev-gui/elements.md) | Views, components, the element phases, `div` |
| [Custom elements](ev-gui/custom-elements.md) | Writing your own element, phase by phase |
| [Layout and style](ev-gui/layout-and-style.md) | `Style`, the fluent API, refinements, the layout engine, units |
| [Frames](ev-gui/frames.md) | Invalidation, the frame clock, view caching, hit testing |
| [Input](ev-gui/input.md) | Mouse and key dispatch, focus, actions, keymaps, IME |
| [Text](ev-gui/text.md) | Fonts, shaping, line layout caches, wrapping |
| [Rendering](ev-gui/rendering.md) | The scene, draw order, batching, the Metal renderer |
| [Platform](ev-gui/platform.md) | Platform traits, the macOS backend, the test platform |
| [Lists and animation](ev-gui/lists-and-animation.md) | `list`, `uniform_list`, sum trees, overlays, animation |
| [Testing](ev-gui/testing.md) | Test contexts, deterministic scheduling, what tests prove |
| [Performance](ev-gui/performance.md) | ev's changes from upstream and how to keep frames cheap |

## Designs and execution plans

The [fleet file-workspace PRD](prds/001-fleet-file-workspaces.md) and its
[request ledger](prds/001-fleet-file-workspaces/requests.md) describe proposed
work, not current API or viewer behavior.
The [native PR-babysitting PRD](prds/002-native-pr-babysitting.md) and its
[detailed contract](prds/002-native-pr-babysitting/contract.md) specify planned
monitoring, review, repair and guarded GitHub feedback.

## Conventions

Each guide stays at or under 300 lines and links to the source it describes.
Run `make docs-check` after editing; it checks lengths and local links. See
[CONTRIBUTING.md](../CONTRIBUTING.md) for the rest of the contribution workflow.
