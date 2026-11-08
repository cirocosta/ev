# Providers and settings

A provider is a model backend. In ev, providers run models for sessions
(units of agent work), background tasks (such as session labels), voice,
and Jev, ev's judge: an external model that answers `ev decide` questions
with yes, no, or uncertain verdicts and audits completed turns. A turn
runs from the input a model receives to its final reply.

The ev server, the process that `ev serve` runs, owns sessions, which
outlive their clients. By default, sessions use your login to OpenAI's
Codex command-line interface (CLI); run `codex login` to create it.
Configure providers to change models, connect to other services, or enable
Jev. Read [Getting started](getting-started.md) first.

## Connections and roles

A connection is one configured provider entry in `providers.json` in ev's
configuration directory, `$EV_HOME` (default `~/.ev`; see
[Configuration files](#configuration-files)). Each connection has an
identifier (`id`), a display `name`, an `adapter`, and a list of model IDs.
An adapter reaches a provider through its application programming
interface (API) or a local CLI. A role assigns a connection and model to
one purpose. Effort is the requested level of model reasoning before a
reply. Other role settings control enablement, a budget, or voice
selection.

```mermaid
flowchart LR
    R["Role, such as work"] -->|selects| C["Connection"]
    C -->|uses| A["Adapter"]
    C -->|"reads credentials from"| S["Credential source"]
    A -->|calls| P["Provider (model backend)"]
```

The connection holds the credential choice; its adapter decides which
credential kinds and roles the connection supports.

Until `providers.json` exists, the server uses the built-in configuration.
A saved file replaces it rather than merging with it. You can edit the
file by hand; the server rereads it on next access after a change, without
a restart. Keep it mode `0600` and include every connection and role
assignment you need.

This illustrative configuration uses a fictional endpoint and model ID:

```json
{
  "connections": [{
    "id": "custom", "name": "Custom", "adapter": "chat",
    "base_url": "https://models.example.com/v1",
    "models": ["example-model"]
  }],
  "defaults": {
    "work": {
      "connection": "custom", "model": "example-model",
      "effort": "", "enabled": true
    },
    "background": {"enabled": false}, "decisions": {"enabled": false},
    "realtime": {"enabled": false}, "dictation": {"enabled": false}
  }
}
```

Replace the endpoint and model ID, then set the connection's key through
[Credentials](#credentials). This example disables the other roles.

| Role key | Purpose | Built-in assignment |
| --- | --- | --- |
| `work` | Agent work in sessions | Enabled: `codex`, `gpt-6.1-terra`, `low` effort |
| `background` | Session labels and memory consolidation | Enabled: `codex`, `gpt-6-luna`, `low` effort, budget 120 runs per hour |
| `decisions` | Jev completion audits and the decision tools behind `ev decide`, sharing one hourly budget | Disabled: `typesafe`, `jev-1.14.0`, budget 20 runs per hour |
| `realtime` | Live voice interaction | Enabled: `codex`, `gpt-live-1-codex` (the only model the role accepts), voice `maple` |
| `dictation` | Voice transcription | Enabled: `codex`; the role does not accept a model ID |

Memory consolidation reviews saved facts and can merge them; see
[Memory](memory.md).

The `work` role must exist and stay enabled. Enabled `background` and
`decisions` roles require a positive budget. Enable `decisions` to use
`ev decide`; follow [Enable Jev](decide.md#enable-jev) to configure it.

The adapters, what each reaches, and the roles it can fill:

| Adapter | Reaches | Authentication kind | Roles it can fill |
| --- | --- | --- | --- |
| `codex` | The Codex subscription service | Subscription login | `work`, `background`, `realtime`, `dictation` |
| `claude` | Anthropic's Claude Code CLI on the server's machine | External Claude Code CLI login | `work` |
| `router` | A fixed, organization-internal model-router service; requires service access and a service-issued API key. It offers the tiers `Smart`, `Fast`, and `Heavy` | API key | `work`, `background` |
| `openrouter` | openrouter.ai | API key | `work`, `background` |
| `chat` | The Chat Completions endpoint you set in `base_url` | API key | `work`, `background` |
| `typesafe` | The TypeSafe Jev API at `api.typesafe.ai` | API key | `decisions` |

The built-in connections are `codex`, `claude`, `ai-model-router` (adapter
`router`), `openrouter`, and `typesafe`. Add a `chat` connection for another
Chat Completions endpoint.

The `codex` and `claude` connections, which use a login instead of an API
key, must use an ID equal to their adapter name. Other connection IDs can
differ from the adapter name.

A `chat` connection requires a `base_url` with the `https` scheme. It also
accepts `http` on a loopback address or `localhost`. The URL cannot contain
credentials, a query, or a fragment. Only `chat` accepts a base URL.

Role assignments accept `minimal`, `low`, `medium`, or `high`, or a blank
effort that leaves the choice to the provider. Only `codex` and `claude`
send effort to the model; `router`, `openrouter`, and `chat` ignore it.
Claude needs an explicit effort: its catalog offers `low`, `medium`, and
`high`, and a session also accepts `xhigh` and `max` through the flag and
command in [Choose a model per session](#choose-a-model-per-session).
It also needs an exact model ID, such as `claude-sonnet-5-5`, rather than
an alias such as `sonnet` or `opus`.

Implementation: [ev-provider/config.rs](../crates/ev-provider/src/config.rs),
[ev-protocol/providers.rs](../crates/ev-protocol/src/providers.rs),
[ev-provider/lib.rs](../crates/ev-provider/src/lib.rs),
[claude.rs](../crates/ev-provider/src/claude.rs),
[consolidate.rs](../crates/ev-session/src/background/consolidate.rs),
[runtime.rs](../crates/ev-session/src/runtime.rs), and
[audits.rs](../crates/ev-session/src/background/audits.rs).

## Configuration files

The server reads configuration from `$EV_HOME`, which defaults to
`~/.ev`. Its state directory is `$EV_STATE`, which defaults to
`~/.local/state/ev`. The Codex CLI directory is
`$CODEX_HOME`, which defaults to `~/.codex`. Configure the machine that runs
the server, not just the client you use to reach it. You can manage
connections through the desktop viewer, ev's macOS app (see
[Viewer overview](ev-view/README.md)), or the server's API.

| Location | Contents | Who writes it |
| --- | --- | --- |
| `$EV_HOME/settings.json` | Server options and viewer preferences | You and the viewer's settings controls |
| `$EV_HOME/providers.json` | Connections and default role assignments | You, or the server through the viewer or provider API |
| `$EV_HOME/provider-<id>-auth.json` | Credential selection and any saved API key for one connection | The server's credential routes |
| `$EV_HOME/models.json` | Codex [model metadata overrides](#choose-a-model-per-session) | You; ev reads it |
| `$EV_HOME/models-<id>.json` | [Model metadata overrides](#choose-a-model-per-session) for other connections | You; ev reads it |
| `$EV_HOME/mcp.json` | Server-level Model Context Protocol (MCP) server definitions, used without a project trust decision | The MCP management commands and tools |
| `$EV_HOME/mcp-trust.json` | Trust decisions for MCP servers that a project's files define | The MCP trust commands and tools |
| `$EV_HOME/mcp-auth/` | MCP sign-in credentials | The MCP authentication code |
| `$CODEX_HOME/auth.json` | The Codex subscription login | The Codex CLI; ev only reads it |
| `$EV_STATE/ev.sock` and `$EV_STATE/server-token` | Local socket and server authentication token | The server |

In filenames, `<id>` means the connection ID. For socket and token use,
read [Reach the server](http-api.md#reach-the-server). For MCP
configuration and sign-in, read [MCP servers](mcp.md).

Locations: [paths.rs](../crates/ev-cli/src/paths.rs). Model metadata:
[catalog.rs](../crates/ev-provider/src/catalog.rs). MCP storage:
[ev-mcp/config.rs](../crates/ev-mcp/src/config.rs) and
[oauth.rs](../crates/ev-mcp/src/oauth.rs).

Set environment overrides before starting the server. Provider overrides
apply over the saved role assignments without rewriting `providers.json`.

| Variable | Effect |
| --- | --- |
| `EV_HOME` | Changes the configuration directory |
| `EV_STATE` | Changes the state directory |
| `CODEX_HOME` | Changes where ev reads the Codex login |
| `EV_PROVIDER` | Selects the `work` connection; changing it also selects that connection's first configured model |
| `EV_MODEL` | Overrides the `work` model after `EV_PROVIDER` |
| `EV_EFFORT` | Overrides the `work` effort |
| `EV_ROUTINES=off` | Disables both the `background` and `decisions` roles |
| `EV_MEMORY=off` | Disables server memory, independently of provider roles |

## Credentials

Each connection has one credential source, which selects where the server
gets its credentials or disables them. Choose it in the viewer's
**Providers** tab or through the Hypertext Transfer Protocol (HTTP) API:

| Source | Effect |
| --- | --- |
| **Automatic** (the default) | Codex reads `$CODEX_HOME/auth.json`; Claude uses the external CLI login. The built-in `ai-model-router` and `openrouter` connections read `AI_MODEL_ROUTER_KEY` and `OPENROUTER_API_KEY` from the server's environment. Other connections require a saved key. Choosing **Automatic** deletes any saved key. |
| **Set key** | Stores the key in `provider-<id>-auth.json`. Unavailable for `codex` and `claude`. |
| **Log out** | Blocks credentials for that connection, including subscription and CLI logins, until you choose **Automatic** or set a key. |

Connection and credential changes require the server's local socket.
Network clients cannot add connections or set keys. Any client with access
to the server can change role assignments with `PUT /v1/providers/defaults`;
the viewer's **Defaults** tab works for remote machines too. API keys are
write-only: responses report readiness and credential source, never the
saved key. The viewer hides key controls for remote machines.

To switch the provider for new sessions in the macOS viewer:

1. Open **Settings**, select **Providers**, and choose the local machine.
2. Select a connection, or use an add button such as
   **Add Chat Completions**. Configure its fields, then select **Save**.
3. For an API-key adapter, enter the key and select **Set key**. For
   `codex` or `claude`, log in with that CLI on the machine, then select
   **Automatic**.
4. Open **Defaults**, assign the connection and a model to **Work**, and
   select **Save**.

New sessions use the change; existing sessions keep their selection.

For Codex, run `codex login` on the server's machine. The native Codex
transport reads `$CODEX_HOME/auth.json`; it does not run the Codex CLI for
model requests. It never refreshes or rewrites that login. If the login
expires or the provider rejects it, run `codex login` again.

For Claude, install the `claude` executable and run `claude auth login` on
the server's machine. The adapter runs Claude Code there, and Claude Code
runs its own tools on that machine, so a Claude session cannot run in a
pod. A pod is an isolated place for a session's core tools; see
[Pods](remote.md#pods). Check the external login with `claude auth status`.
The provider settings response does not verify the external CLI's
authentication.

Saved credentials belong to the connection's adapter and destination URL.
Changing either requires selecting credentials again. Keep provider
settings and credential files private: they must be regular files owned
by the server user, without group or other access; writes use mode `0600`.

The HTTP API uses a revision returned by the provider settings read to
reject conflicting saves. Read [HTTP API routes](http-api-routes.md) for
`/v1/providers/settings`, `/v1/providers/defaults`, and credential routes.

Implementation: [auth.rs](../crates/ev-provider/src/auth.rs),
[settings/providers.rs](../crates/ev-view/src/settings/providers.rs), and
[ev-server/providers.rs](../crates/ev-server/src/providers.rs).

## Choose a model per session

New sessions start from the server's effective `work` assignment. Use
`--provider`, `--model`, and `--effort` to override that session's selection.
The provider value is a connection ID, not an adapter name. For example,
after the Codex login:

```sh
ev --provider codex --model gpt-6.1-sol --effort high
```

In an interactive CLI session, use `/provider NAME [MODEL]`, `/model ID`,
and `/effort LEVEL` to change the selection. Run any of these commands
without arguments to show its current value. These commands change the
session, not the server's default roles.

`GET /v1/models` supplies the model catalog used by clients: configured
model lists, built-in fallbacks for empty lists, and effort choices. A
catalog entry is not proof that your credentials can access the model.
With a nonempty catalog, the interactive `/model` command warns about an
unlisted model ID without refusing it. The catalog is not an exhaustive
list of models a provider accepts.

Model override files contain a JavaScript Object Notation (JSON) array.
Each entry matches a model `id`. A positive `context_tokens` sets the
context window in tokens; `vision` is an optional boolean for image
support. `auto_compact_tokens` sets the token threshold for compaction,
which summarizes earlier context; ev caps it below the context window.
Zero uses the adapter's default threshold. Omitted fields use default
metadata. These files change metadata, not the model picker list. Use
`models.json` for Codex and `models-<id>.json` for other connections.

Implementation: [app.rs](../crates/ev-cli/src/app.rs) and
[commands.rs](../crates/ev-cli/src/terminal/commands.rs).

## Settings file

`$EV_HOME/settings.json` is a JSON object for server options and local
viewer preferences. Provider connections and effective model defaults
belong in `providers.json`, not this file. The viewer preserves unrelated
keys when it saves its preferences.

| Key | What it sets | Reader | Explanation |
| --- | --- | --- | --- |
| `tailscale` | Boolean; serves the API to same-owner Tailscale peers, which makes this server discoverable to them; default `true`; `ev serve --tailscale=false` overrides it | Server startup | [Remote machines and pods](remote.md), [Reach the server](http-api.md#reach-the-server) |
| `memory` | Boolean; `false` disables memory, which otherwise defaults on | Server startup | [Memory](memory.md) |
| `routines` | Object with `off`, `budget`, `model`, and `provider`; no effect on sessions or roles. The viewer preserves these values when saving settings but offers no controls for them. Set roles in `providers.json` instead | Viewer only | [Connections and roles](#connections-and-roles) |
| `ssh_workers` | Secure Shell (SSH) machine connections, default none | Server's SSH connection monitor and viewer | [Machines](remote.md#machines) |
| `model`, `effort` | Strings; no effect on sessions or roles. The viewer preserves these values when saving settings but offers no controls for them. Set roles in `providers.json` instead | Viewer only | [Connections and roles](#connections-and-roles) |
| `notification_sounds` | Boolean; notification sounds default on | Viewer only | [Panels](ev-view/panels.md) |
| `dictation` | Boolean; computer-wide dictation defaults off | Viewer only | [Turning it on](ev-view/dictation.md#turning-it-on) |
| `compute` | Named compute pools, default no listed pools | Server's session manager | [Compute pools](remote.md#compute-pools) |
| `approvals.sessions` | Cross-session access policy | Server's session tools | [Subagents](subagents.md) |

A top-level `provider` value also does not set the server's provider;
provider configuration ignores it, and the viewer preserves it without
using it. No settings key configures the Transmission Control Protocol
(TCP) listener; use `ev serve --listen ADDR` as described in
[Reach the server](http-api.md#reach-the-server).

Keep `settings.json` at or below 1 MiB. Session approval checks refuse
cross-session access when they cannot read valid settings within 1 MiB.
The Tailscale startup, memory, and SSH readers use a 4 MiB ceiling.
Invalid JSON or a file larger than 4 MiB prevents `ev serve` from starting
unless you pass `--tailscale` explicitly. The memory reader instead treats
such a file as unset. `providers.json` has a 1 MiB ceiling.

Implementation: [ev-server/lib.rs](../crates/ev-server/src/lib.rs),
[targets.rs](../crates/ev-server/src/targets.rs),
[tunnel.rs](../crates/ev-remote/src/ssh/tunnel.rs),
[pods.rs](../crates/ev-session/src/pods.rs),
[pools.rs](../crates/ev-session/src/pods/pools.rs),
[policy.rs](../crates/ev-session/src/peers/policy.rs), and
[store.rs](../crates/ev-view/src/settings/store.rs).
