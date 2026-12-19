# Documentation

Start with [Build and install](../README.md#build-and-install), then
[Getting started](getting-started.md) for a first session. To connect
from a phone, go straight to [Pair an iPhone](../apps/ios/README.md#connect-to-a-server).

Use the guides below for everyday tasks and the references for exact
commands and protocol behavior. If you're changing ev itself, start
with [Contributing](../CONTRIBUTING.md).

## Using ev

| Guide | What it covers |
| --- | --- |
| [Getting started](getting-started.md) | The concepts, the server, a first terminal session, and scripted use. |
| [Sessions](sessions.md) | A session's life from the command line: start, inputs, list, resume, close, delete. |
| [Model providers and settings](providers.md) | How the server picks a provider and model, credentials, and the configuration files. |
| [Context](context.md) | What the model receives: instruction files such as `AGENTS.md`, compaction, and token usage. |
| [Prompt cache](prompt-cache.md) | What each model call records about the provider's prompt cache. |
| [Session tools](tools.md) | Every tool the model can call, approvals, shell processes, skills, code mode, and the browser. |
| [Goals](goals.md) | An objective a session works toward across turns until the working model verifies completion or continuation stops. |
| [Subagents](subagents.md) | Child sessions, their shared budget, and how sessions read and message each other. |
| [MCP servers](mcp.md) | External tools through the Model Context Protocol: definitions, trust, and sign-in. |
| [Memory](memory.md) | The short facts ev keeps between sessions, and how to inspect and remove them. |
| [Computer control](computer.md) | The `computer` tool for native desktop applications, plus `view_artifact` and `record`. |
| [Computer control reference](computer-reference.md) | Results, refs, limits, error codes, and platform setup for the `computer` tool. |
| [ev decide](decide.md) | A yes or no answer with an exit status, for scripts and continuous integration. |

## Running work elsewhere

| Guide | What it covers |
| --- | --- |
| [Remote work](remote.md) | Remote servers, machines on your tailnet, pods, compute pools, and worker bundles. |
| [Volumes](volumes.md) | Server-owned session directories: how inputs fill them, export, and transfer. |
| [GitHub](github.md) | Issues, pull requests, checks, and logs through the server's GitHub credential, and pull requests as inputs. |
| [MicroVMs](microvms.md) | The `ev vm` Firecracker lifecycle on Linux. |
| [Named MicroVM pools](microvm-pools.md) | The Linux KVM pool pilot: setup, the release journey, and restart recovery. |

## The desktop viewer

Start with the [Viewer overview](ev-view/README.md) for the macOS app.
Linux has an [experimental X11 preview](../perf/linux-desk/README.md),
not the full macOS feature set.

| Guide | What it covers |
| --- | --- |
| [Viewer overview](ev-view/README.md) | Installing and launching the viewer, a tour of the window, and its crates. See [known differences](ev-desk/parity.md). |
| [Workspace](ev-view/workspace.md) | The sidebar, projects, tabs, columns, and what persists between launches. |
| [Feed](ev-view/feed.md) | How a session shows as rows and cards, with search, copy, and review comments. |
| [Composer](ev-view/composer.md) | The message input: send, steer, queue, attachments, questions, and voice. |
| [Commands](ev-view/commands.md) | Key bindings and how to change them, the palette, and slash commands. |
| [Documents](ev-view/documents.md) | Markdown, diagrams, and images, the file preview, and the file editor. |
| [Terminal](ev-view/terminal.md) | The terminal tab: where its shell runs, its keys, and its limits. |
| [Plan mode](ev-view/planning.md) | Drafting a plan, reviewing it, and implementing it as a verified goal. |
| [Forks](ev-view/forks.md) | Continuing a session independently from a recorded message. |
| [Session sources](ev-view/session-sources.md) | Start with prepared Git, GitHub, or Jira working copies. |
| [Panels](ev-view/panels.md) | Machines, projects, memory, settings, notifications, archives, and the inspector. |
| [Repository Changes](ev-desk/repository-changes.md) | Read working-tree diffs, commit history, and pull requests on the session's machine. |
| [Canvas](ev-view/canvas.md) | Drawing on an image or a blank sheet before you send it. |
| [Dictation](ev-view/dictation.md) | Hold-to-talk dictation into any macOS app, and what it sends off the machine. |

## iOS

[ev for iOS](../apps/ios/README.md) covers building, pairing, recovering
a draft, and testing the native app. It also lists differences from Desk.

## Scripting against the server

| Guide | What it covers |
| --- | --- |
| [HTTP API guide](http-api.md) | Connect, create a session, follow events, send input, and recover a lost reply. |
| [HTTP API reference](http-api-routes.md) | Routes, command payloads, paging, nonblocking questions, and timing metrics. |
| [Live voice protocol](voice-room-protocol.md) | The preview media and room lifecycle for native clients. |

## Working on ev

Read [CONTRIBUTING.md](../CONTRIBUTING.md) first: it holds the rules a
change must follow and the checks to run.

| Guide | What it covers |
| --- | --- |
| [Architecture](architecture.md) | The crate map, the session model, the life of a turn, and recovery. |
| [Diagrams](diagrams.md) | Which Mermaid and SVG render in a message, and the crates that do it. |
| [ev-desk architecture](ev-desk/README.md) | How the viewer is built: design rules, crates, threads, and how to build, test, and measure it. |
| [Monitoring windows](ev-desk/monitoring.md) | Reading one pull request in its own app instance: launch, identity, records, and close limits. |
| [Viewer compatibility](ev-desk/parity.md) | Current differences, migration evidence and comparison tools. |
| [ev-desk smoke test](ev-desk/smoke.md) | Run the viewer against a fixture or a branch build. |
| [Design system](ev-desk/design-system.md) and [component gallery](ev-desk/component-gallery.md) | Use the shared UI primitives and inspect their states. |
| [Activity grouping](ev-desk/activity-grouping.md) and [session profiler](ev-desk/session-profiler.md) | Understand how Desk organizes feed activity and measures session work. |
| [Performance measurements](../perf/README.md) and [Desk measurement](ev-desk/measure.md) | Reproduce benchmarks and distinguish measured results from acceptance criteria. |
| [Context for contributors](context-contributors.md) | Try prompt changes without rebuilding the server. |
| [Session specifications](../specs/sessions/README.md) | Check retry, reconnect, and ownership guarantees with the state-machine models. |
