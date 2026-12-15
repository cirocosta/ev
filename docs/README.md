# Documentation

These guides explain how to use ev and how to work on its code. ev is a
coding agent whose sessions live on a server: the work continues after
you close the terminal or the desktop viewer that started it.

If you are new, read the [README](../README.md) for what ev is and how to
install it, then [Getting started](getting-started.md).

```mermaid
flowchart LR
    New["New to ev"] --> GS["Getting started"]
    GS --> Use["Using ev"]
    GS --> Viewer["The desktop viewer"]
    Code["Changing the code"] --> Contrib["CONTRIBUTING.md"]
    Contrib --> Arch["Architecture"]
```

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

The viewer is ev's macOS app. Start with the
[Viewer overview](ev-view/README.md).

| Guide | What it covers |
| --- | --- |
| [Viewer overview](ev-view/README.md) | Installing and launching the viewer, a tour of the window, and its crates. Some workflows are not built yet; see [transition](ev-desk/transition.md). |
| [Workspace](ev-view/workspace.md) | The sidebar, projects, tabs, columns, and what persists between launches. |
| [Feed](ev-view/feed.md) | How a session shows as rows and cards, with search, copy, and review comments. |
| [Composer](ev-view/composer.md) | The message input: send, steer, queue, attachments, questions, and voice. |
| [Commands](ev-view/commands.md) | Key bindings and how to change them, the palette, and slash commands. |
| [Documents](ev-view/documents.md) | Markdown, diagrams, and images, the file preview, and the file editor. |
| [Terminal](ev-view/terminal.md) | The terminal tab: where its shell runs, its keys, and its limits. |
| [Plan mode](ev-view/planning.md) | Drafting a plan, reviewing it, and implementing it as a verified goal. |
| [Forks](ev-view/forks.md) | Continuing a session independently from a recorded message. |
| [Panels](ev-view/panels.md) | Machines, projects, memory, settings, notifications, archives, changes, and the inspector. |
| [Canvas](ev-view/canvas.md) | Drawing on an image or a blank sheet before you send it. |
| [Dictation](ev-view/dictation.md) | Hold-to-talk dictation into any macOS app, and what it sends off the machine. |

## Scripting against the server

| Guide | What it covers |
| --- | --- |
| [HTTP API](http-api.md) | Reaching the server, identity, conventions, errors, and event streams. |
| [HTTP API routes](http-api-routes.md) | Every route with its access rule and limits. |
| [Session commands](http-api-commands.md) | Each command that changes a session: fields, preconditions, and repeat behavior. |
| [Session pages and input recovery](http-api-session-recovery.md) | Bounded listing, input receipts, guarded submission, and recovery after an uncertain response. |

## Working on ev

Read [CONTRIBUTING.md](../CONTRIBUTING.md) first: it holds the rules a
change must follow and the checks to run.

| Guide | What it covers |
| --- | --- |
| [Architecture](architecture.md) | The crate map, the session model, the life of a turn, and recovery. |
| [Diagrams](diagrams.md) | Which Mermaid and SVG render in a message, and the crates that do it. |
| [ev-desk architecture](ev-desk/README.md) | How the viewer is built: design rules, crates, threads, and how to build, test, and measure it. |
| [Monitoring windows](ev-desk/monitoring.md) | Reading one pull request in its own app instance: launch, identity, records, and close limits. |
| [ev-desk parity](ev-desk/parity.md) | The matrix of the old viewer's behavior against the new implementation, tests, and captures. |
| [ev-desk transition](ev-desk/transition.md) | The workflows this documentation describes that the new viewer does not build yet. |
| [ev-desk smoke test](ev-desk/smoke.md) | The scripts that check the viewer the way a branch tester uses it. |
