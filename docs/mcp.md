# MCP servers

Model Context Protocol (MCP) lets an external program, an MCP server, offer
tools to a model. A tool is a capability the model can call. Add an MCP server
when you want a session, one unit of agent work, to reach an external service
beyond ev's built-in tools. The ev server, the process `ev serve` runs,
connects to each MCP server as its client. On this page, "the server" means
the ev server. Read [Session tools](tools.md) first.

## Configure servers

The server reads MCP configuration on the execution host, the machine that
runs it. Its profile file is `$EV_HOME/mcp.json`; `$EV_HOME`
defaults to `~/.ev`. A session also reads `.mcp.json` in its working
directory. Both files use JavaScript Object Notation (JSON) with a top-level
`servers` object keyed by server name. Names have 1 to 32 ASCII characters:
letters and digits, optionally joined by single hyphens or underscores.
Read [Configuration files](providers.md#configuration-files) for directory
setup.

| File | Scope | Precedence |
| --- | --- | --- |
| `$EV_HOME/mcp.json` | Execution-host profile | Overrides a project entry with the same name, even when disabled. |
| `.mcp.json` | Session working directory | Supplies names that the profile does not override; needs a trust approval (see [Trust](#trust)). |

Choose the transport your MCP server supports. The `http` transport uses
the Hypertext Transfer Protocol (HTTP); HTTPS is its encrypted form.

| `transport` | Required fields | How it connects |
| --- | --- | --- |
| `stdio` | `command` | Starts a process and exchanges messages through standard input and output. Optional `args` and `env` set arguments and environment overrides. |
| `http` | `url` | Connects to an HTTP endpoint. The URL must use HTTPS, or HTTP on a loopback address. |

This illustrative configuration defines one local `stdio` server and one
HTTPS server that signs in with OAuth, an authorization protocol for signing
in through the service (see [Sign in](#sign-in)). Replace the command and
URL with your own servers:

```json
{
  "servers": {
    "files": {"transport": "stdio", "command": "mcp-files", "args": ["--root", "."]},
    "catalog": {"transport": "http", "url": "https://mcp.example.com/mcp", "oauth": {}}
  }
}
```

Configuration files must be regular files of at most 1 MiB. On Unix systems,
they cannot be symlinks, and profile `mcp.json` must give group and others no
access. If you create it yourself, run
`chmod 600 "${EV_HOME:-$HOME/.ev}/mcp.json"`; configuration commands write
private files for you. A missing profile file is allowed, but an unreadable
or invalid existing one makes MCP configuration fail as a whole:
`ev mcp list` reports the error, and sessions get no MCP servers.

Every entry also accepts these settings. Timeout values are integer
milliseconds:

| Setting | Default | Allowed values |
| --- | --- | --- |
| `startup_timeout_ms` | 10000 ms | 100 ms through 300000 ms, inclusive. |
| `operation_timeout_ms` | 60000 ms | 100 ms through 300000 ms, inclusive. |
| `disabled` | `false` | Set `true` to turn the entry off. |

A `stdio` process runs in the session's working directory as the server's
user account, with the server's environment plus the entry's `env` overrides.
For HTTP authentication without OAuth, `bearer_env` names an environment
variable containing a bearer token. `header_env` maps header names to
environment variable names; `headers` sets literal non-authorization
headers. Keep secrets on the execution host, not in a shared project file.

Parsing is strict: unknown or duplicate keys are errors, and each entry needs
`transport`. A file that uses another tool's `mcpServers` layout does not
parse. If `.mcp.json` does not parse, sessions ignore all its entries but
keep profile entries. Run `ev mcp list` on the execution host to see the error
in its `problem` field. Trust commands also fail until you fix the project
file.

Run these commands on the execution host from the directory whose
configuration you want to inspect, or pass `--cwd PATH`.

| Command | Effect |
| --- | --- |
| `ev mcp list` | Lists merged entries, their sources, trust decisions and fingerprints (see [Trust](#trust)), and disabled state, without connecting. |
| `ev mcp list --connect` | Also connects to authorized, enabled servers and reports their health. This can start processes. |
| `ev mcp show NAME` | Shows the merged entry and its server definition. |
| `ev mcp add NAME FILE` | Adds or replaces a profile entry from a JSON file containing one server definition, without the outer `servers` object. |
| `ev mcp remove NAME` | Removes a profile entry. A same-named project entry becomes visible again. |
| `ev mcp enable NAME` | Enables a profile entry. |
| `ev mcp disable NAME` | Disables a profile entry without removing it or exposing a same-named project entry. |

To make the illustrative `catalog` server available to a session:

1. Save this single definition as `catalog.json`, replacing the URL. Omit
   `oauth` if your server does not use OAuth:

   ```json
   {"transport": "http", "url": "https://mcp.example.com/mcp", "oauth": {}}
   ```

2. Run the commands below on the execution host, in order. Skip `auth` if
   your server does not use OAuth (see [Sign in](#sign-in)).

   ```sh
   ev mcp add catalog catalog.json
   ev mcp auth catalog
   ev mcp list --connect
   ```

3. Check that `catalog` reports `connected` in the health results, then ask
   your session to find its tools.

The path in `add NAME FILE` names a file on the execution host, relative to
the selected working directory unless absolute. These commands never edit
`.mcp.json`; edit that file directly to change a project entry.

To list another machine's entries, add `--remote NAME` and `--cwd PATH`. A
remote is a saved server profile; read
[Remote servers](remote.md#remote-servers) for setup. Without `--cwd`, the
remote server uses its own working directory, not your terminal's directory.

Over a network connection to a remote, only `ev mcp list` without
`--connect` works, and it omits fingerprints and project-file diagnostics.
Showing full definitions, using `--connect`, and changing MCP settings
require a client on the server's own machine using its local Unix socket
(see [Reach the server](http-api.md#reach-the-server)).
[routes.rs](../crates/ev-server/src/routes.rs) defines this access rule.

## Trust

A project file can arrive with a repository and name commands to execute or
endpoints to contact. Finding it authorizes neither. Project entries need
an execution-host trust approval (`ev mcp trust approve`). Profile entries
are trusted because you configure them in that host's private profile.
Trust does not make tool descriptions or results trusted instructions.

Inspect `ev mcp list` and `ev mcp show NAME`, then use the entry's current
fingerprint in one of these commands to record a trust decision:

```sh
ev mcp trust approve NAME FINGERPRINT
ev mcp trust reject NAME FINGERPRINT
```

Replace `NAME` and `FINGERPRINT` with the entry's name and fingerprint. A
fingerprint is a SHA-256 digest of the parsed server definition. It covers
transport, URL, command, arguments, environment and header settings, disabled
state, timeouts, and OAuth settings. It does not hash executable contents or
the resolved values of named environment variables.

Each decision is keyed by the working directory (resolved to an absolute
path without symlinks), the server name, and the fingerprint (`trust_key` in
[config.rs](../crates/ev-mcp/src/config.rs)). A trust approval therefore
applies to one directory, not every checkout of a repository. A changed
project definition needs a trust approval for its new fingerprint. The
server stores decisions in `$EV_HOME/mcp-trust.json`, not in the repository.
It rejects a trust command if the named project definition differs from the
supplied fingerprint. On Unix systems, `mcp-trust.json` must also give group
and others no access.

An entry reaches the model only when it is trusted and enabled. Even then,
the server does not connect up front. A turn runs from the input the model
gets to its final reply. During a turn, the server opens an MCP client (its
connection to one MCP server) only when a search, selection, or tool call
needs it (see [How sessions use MCP tools](#how-sessions-use-mcp-tools)).
The model finds MCP tools with `mcp_search`, which reads each eligible
server's list of tools:

```mermaid
flowchart TD
    C["Merged configuration found"] --> T{"Profile entry or trust approval for<br/>directory, name, and fingerprint?"}
    T -->|No| U["Unavailable to the session"]
    T -->|Yes| E{"Enabled?"}
    E -->|No| U
    E -->|Yes| L["Eligible for a lazy connection"]
    L -->|"Discovery needs a connection"| S["Start an MCP client for the turn"]
    S -->|"mcp_search lists tools"| R["Offer matching tools for selection"]
```

The server rechecks configuration and trust before connecting and calling
tools, so a stale trust approval does not authorize a changed definition.

## Sign in

For OAuth sign-in, keep the HTTP entry enabled (the default), configure its
`oauth` object, and record a trust approval for a project entry. An empty
object makes ev read the service's OAuth metadata and register as a client
when supported. If registration is unsupported, set `client_id` inside
`oauth` to the client ID the service issued you.

Run `ev mcp auth NAME` in a terminal on the execution host, using the same
`EV_HOME` and working directory as the session.

Open the URL printed by the command and complete sign-in. If your browser
runs on another machine, paste its final redirected URL into the waiting
terminal. `auth` and `logout` reject `--remote` (see
[Remote servers](remote.md#remote-servers)); they operate on the execution
host's local credentials.

Credentials live under `$EV_HOME/mcp-auth/` on the execution host. Project
credentials are scoped to the working directory (resolved without symlinks)
and the server name. Profile credentials are scoped to the server name
within `$EV_HOME`, so directories using the same profile share them. Saved
credentials are also bound to the entry's `url` and `oauth` settings. If
either changes, calls fail until you run `ev mcp auth NAME` again. Tool
calls read saved credentials and refresh them when needed, but do not start
interactive sign-in.

Run `ev mcp logout NAME` to remove the name's credentials from the profile
and current project directory, not its definition or trust decision.
[oauth.rs](../crates/ev-mcp/src/oauth.rs) implements authentication and refresh.

## How sessions use MCP tools

The model uses `mcp_search` to find tools in trusted, enabled servers, then
`mcp_select_tool` to load a chosen tool's schema, the description of its
accepted arguments. The selected tool becomes callable on the next model
request rather than joining every MCP tool in the initial request. Selected
tools stay available while their MCP server remains usable.

```mermaid
sequenceDiagram
    participant M as Model
    participant E as ev server
    participant S as MCP server
    M->>E: mcp_search query
    E->>S: Connect and list tools
    S-->>E: Available tools
    E-->>M: Matches and health
    M->>E: mcp_select_tool
    E-->>M: Schema, callable on the next model request
    M->>E: Tool call
    Note over M,E: In ask mode, wait for tool-call approval
    E->>S: Call selected tool
    S-->>E: Result
    E-->>M: Tool result
    Note over E,S: Ending the turn closes MCP clients
```

The server restores selected tools from selection replies in the journal,
the session's append-only durable record. A reply includes the full
serialized definition only if it is at most 64 KiB (`MAX_OUTPUT` in
[ev-tools/src/lib.rs](../crates/ev-tools/src/lib.rs)). A tool with a larger
definition remains callable from the next model request, but its reply
records a warning instead of the definition. When the server restores the
session from its journal, or when you create a fork (an independent
continuation), that tool is missing because the journal lacks the definition
needed to restore it. Select the tool again in either case.

The turn owns its MCP clients: ending the turn closes them and stops its
`stdio` processes. The next turn rereads configuration and reconnects only
as needed. Read [Tool availability](tools.md#tool-availability) for which
sessions receive MCP tools.

Trusting an MCP server does not approve its tool calls. Each MCP tool call
follows the session's permission mode. In `ask` mode, every call waits for an
approval, a person's yes or no, even when the tool's metadata says it is
read-only. `mcp_search` and `mcp_select_tool` need no approval. Read
[Permissions and approvals](getting-started.md#permissions-and-approvals) for
permission modes.

These limits are fixed ceilings; you cannot configure them:

| Resource | Maximum |
| --- | --- |
| One MCP message (`MAX_MESSAGE` in [ev-mcp/src/lib.rs](../crates/ev-mcp/src/lib.rs)) | 2 MiB |
| One tool call's serialized JSON arguments (`MAX_ARGUMENTS`) | 128 KiB |
| All selected tool definitions together, including names, descriptions, and schemas | 256 KiB |
| Servers in the merged configuration | 32 |
| Each configuration or trust file | 1 MiB |

Arguments must be a JSON object.

Search results include connection health and errors. If an operation fails
because a `stdio` MCP connection closed, including during startup, its error
tells you where to look for the MCP process's diagnostics: the server's
standard error (`stderr`). If the command-line interface (CLI) started the
server in the background (see
[The ev server](getting-started.md#the-ev-server)), that output goes to
`$EV_STATE/server.log`.
`$EV_STATE` is the state directory and defaults to `~/.local/state/ev`. The
MCP process inherits that output destination. The model-visible error does
not copy the diagnostics, because they could contain secrets.

If a tool call fails after delivery may have begun, its error warns that the
outcome may be unknown. Inspect the external state before repeating such a
call.

The viewer, the macOS client, shows each MCP search, selection, and tool call
as a row in the [Feed](ev-view/feed.md).
[cards/mcp.rs](../crates/ev-view/src/cards/mcp.rs) renders their expanded
bodies. [HTTP API routes](http-api-routes.md) documents the
`/v1/mcp-servers` routes for configuration and probing.

Implementation: [integrations.rs](../crates/ev-tools/src/integrations.rs),
[runtime.rs](../crates/ev-mcp/src/runtime.rs),
[transport.rs](../crates/ev-mcp/src/transport.rs),
[ev-cli/src/mcp.rs](../crates/ev-cli/src/mcp.rs),
[ev-server/src/mcp.rs](../crates/ev-server/src/mcp.rs),
[paths.rs](../crates/ev-cli/src/paths.rs).
