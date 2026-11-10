# Documentation

These guides explain how to use ev and how to work on its code. If you
are new, read the [README](../README.md) first: it says what ev is and
how to install it. Then read [Getting started](getting-started.md).

This index grows as guides land. It lists only guides that exist.

## Using ev

Guides for people who run ev: starting sessions, choosing models, and
giving sessions tools.

| Guide | What it covers |
| --- | --- |
| [Getting started](getting-started.md) | The concepts, the server, a first terminal session, and scripted use. |
| [Sessions](sessions.md) | A session's life from the command line: start, inputs, list, resume, close, delete. |
| [Model providers and settings](providers.md) | How the server picks a provider and model, credentials, and the configuration files. |
| [Computer control](computer.md) | The `computer` tool for native desktop applications, plus `view_artifact` and `record`. |
| [Computer control reference](computer-reference.md) | Results, refs, limits, error codes, and platform setup for the `computer` tool. |
| [ev decide](decide.md) | A yes or no answer with an exit status, for scripts and continuous integration. |
| [Diagrams](diagrams.md) | Which Mermaid diagrams and SVG images render in a message. |

## Working on ev

Guides for contributors: how the code is organized and how to verify a
change.

| Guide | What it covers |
| --- | --- |
| [CONTRIBUTING.md](../CONTRIBUTING.md) | The rules a change must follow and the checks to run. |
| [Architecture](architecture.md) | The crate map, the session model, the life of a turn, and recovery. |
| [Diagrams](diagrams.md) | The crates that parse, validate, and lay out Mermaid and SVG. |
