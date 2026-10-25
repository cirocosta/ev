# Documentation

Start with [Install](install.md), then use [Sessions](sessions.md) for terminal
work or [Viewer](viewer.md) for the desktop application. Both clients connect to
the same server. The server owns execution and keeps session journals.

## Use ev

| Task | Guide |
| --- | --- |
| Build, install, or update binaries | [Install](install.md) |
| Start, steer, reconnect, and archive work | [Sessions](sessions.md) |
| Review conversations, tools, and files | [Viewer](viewer.md) |
| Find settings, environment variables, and stored data | [Configuration](configuration.md) |
| Select models and configure credentials | [Providers](providers.md) |
| Create and manage project workspaces | [Projects](projects.md) |
| Start sessions from inputs and keep their outputs | [Volumes](volumes.md) |
| Run a session's tools in a Kubernetes pod | [Pods](pods.md) |
| Configure the clusters that run pods | [Pod clusters](pod-clusters.md) |
| Run a session's tools in a Docker container | [Containers](containers.md) |
| Run sessions on another machine | [Remote machines](remote.md) |
| Use instructions, skills, MCP, browsers, and desktop tools | [Tools](tools.md) |
| Compose tool calls in one program | [Code mode](code-mode.md) |
| Plan, delegate, schedule, and reuse memory | [Automation](automation.md) |
| Dictate or talk to a session | [Voice](voice.md) |
| Diagnose a failure | [Troubleshooting](troubleshooting.md) |

## Extend ev

| Task | Guide |
| --- | --- |
| Connect an HTTP or Rust client | [HTTP API](http-api.md) |
| Understand crate and state ownership | [Architecture](architecture.md) |
| Test and measure a change | [Development](development.md) |

These guides describe the code in this checkout. The public protocol identifies
its API version through `/v1/info`; check it before integrating another client.
Configuration and credentials belong to the machine that executes the work.
Tools use that machine's account access. Permission prompts and project
workspaces do not create an operating-system sandbox.
