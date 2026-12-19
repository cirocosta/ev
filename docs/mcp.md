# MCP servers

The Model Context Protocol (MCP) is an open protocol that lets a program
offer tools to a language model: an MCP server lists tools, each with a
name, a description, and a JSON schema for its arguments, and runs a tool
when a client calls it. ev is an MCP client. Connect a server when you want
a session to use tools that ev does not ship, such as an issue tracker or a
database.

The smallest setup is a definition file and one command. This example
definition starts a server as a local process:

```json
{
  "transport": "stdio",
  "command": "npx",
  "args": ["-y", "@modelcontextprotocol/server-filesystem", "."]
}
```

```sh
ev mcp add files ./files.json   # save the definition under the name "files"
ev mcp list --connect           # start each server and report its health
```

The next turn of any session on this machine can then search the server's
tools and call them.

**An MCP server is not sandboxed. A `stdio` server is a command that runs
with the access of the account that runs the ev server. Add or approve a
server only when you trust its command or its URL.**

## How a session uses MCP tools

ev does not put every MCP tool into the model's context. Each session
always has two tools, `mcp_search` and `mcp_select_tool`, and the model
uses them to pick what it needs.

```mermaid
flowchart LR
    S["mcp_search"] -->|"server and tool names"| T["mcp_select_tool"]
    T -->|"schema joins the next model request"| C["mcp__SERVER__TOOL"]
    C -->|"tools/call"| M["MCP server"]
```

1. `mcp_search` takes an optional `query`. It connects to every usable
   server that is not started yet, reads their tool lists, and returns the
   matches ranked by the query, together with each server's status. An
   empty query returns every tool.
2. `mcp_select_tool` takes a `server` and a `tool`. The tool becomes
   callable from the next model request, not in the response that selected
   it.
3. The model calls the selected tool as `mcp__SERVER__TOOL`. When that name
   would exceed 64 characters or the tool's name has characters other than
   ASCII letters, digits, `_`, and `-`, ev replaces those characters with
   `_`, shortens the name, and ends it with a hash.

A selected tool stays callable for the rest of the session while its server
stays usable. The selection is recorded in the session's journal, so a
resumed or forked session keeps it. The exception is a tool whose
definition is larger than 64 KiB: it works until the session is reloaded
or forked, and the reply to `mcp_select_tool` says so.

In the `ask` permission mode, ev asks you before every call to an MCP tool,
including tools that a server describes as read-only. `mcp_search` and
`mcp_select_tool` need no approval, although a search can start server
processes.

The model receives the text content of a result. ev replaces every other
kind of content, such as an image or a resource, with the line
`[unsupported MCP binary/resource content was not fetched or rendered]`.
When a result has `structuredContent` that its text does not repeat, ev
appends it as JSON. ev answers every request that a server sends to the
client with the error `server-initiated requests are not supported`.

Two kinds of session have no MCP tools: a session that runs in a pod
([remote.md](remote.md)), and a session on a `claude` provider
connection, where Claude Code runs its own tools
([providers.md](providers.md)).

## Where the server runs

MCP servers run on the machine of the ev server that owns the session, not
on the machine of your terminal or viewer.

A `stdio` server is a child process of the ev server. Its working directory
is the session's working directory. Its environment is the ev server's
environment plus the `env` map of the definition. ev looks for a `command`
without a path separator in that `PATH`, skipping empty entries and `.`.
The process's standard error goes to the ev server's standard error, which
is `server.log` when ev started the server itself.

An `http` server is reached from the ev server over HTTPS, or over HTTP
when the host is a loopback address. ev does not use a proxy, follow
redirects, or retry a request.

### Lifetime of a server

ev starts a server, or opens its HTTP session, the first time a turn
searches it, selects from it, or calls it. The server stays started after
the turn ends, and the session's next turn uses it without starting or
initializing it again. A turn's end never waits for a server to stop: ev
stops servers on a thread of their own. A kept server runs the program it
started with: an edit to its script, which the definition does not
cover, applies once the server stops.

ev stops a session's server:

- 5 minutes after the end of the last turn that searched it, selected
  from it, or called it, even while a turn that does not use it runs;
- when more than 32 servers wait between turns on the ev server, the one
  idle longest first;
- at the next turn, when its definition or trust changed or it was
  removed or disabled;
- when the session unloads, closes, or is archived, and when the ev
  server shuts down. These return once the session's servers have
  exited, including those that ev was already stopping.

ev reads the configuration again at the start of each turn, so a change
applies to the next turn. A call that meets a change made during its turn
fails with `configuration or trust changed; the change applies next
turn`.

ev keeps the tool list a `stdio` server sent and lists again when the
server sends `notifications/tools/list_changed`, or when a call names a
tool that the kept list lacks or describes differently. ev does not
subscribe to tool-list changes from its `http` connections. It relists
those tools before each call and at first use in each turn.
`mcp_search` also relists HTTP servers.

## Configuration files

ev merges two files. Both hold one object with a `servers` map from name to
definition:

```json
{
  "servers": {
    "files": {
      "transport": "stdio",
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "."]
    }
  }
}
```

| File | Source | Written by | Trust |
| --- | --- | --- | --- |
| `~/.ev/mcp.json` | `profile` | `ev mcp add`, `remove`, `enable`, `disable` | Always approved |
| `.mcp.json` in the session's working directory | `project` | You, by hand | Needs your approval |

`EV_HOME` replaces `~/.ev`. The profile file must be readable only by its
owner (`chmod 600`); ev writes it that way. When both files define the same
name, the profile definition wins. ev reads `.mcp.json` only from the
working directory itself, not from parent directories.

The files are strict: an unknown field, a duplicate key, or an invalid
definition rejects the whole file. A `.mcp.json` written for another tool
is therefore ignored by sessions, and `ev mcp list` reports it in a
`problem` field, for example `<path> is not ev MCP configuration`.

### Definition fields

`ev mcp add NAME FILE` takes a file that holds one definition, without the
`servers` wrapper. A name has 1 to 32 ASCII letters and digits, joined by
single hyphens or underscores.

| Field | Transport | Meaning |
| --- | --- | --- |
| `transport` | both | `stdio` or `http`. Required. |
| `command` | `stdio` | Program to run. Required. |
| `args` | `stdio` | Arguments, at most 256. |
| `env` | `stdio` | Variables added to the server's environment, at most 256. |
| `url` | `http` | Endpoint. `https`, or `http` to a loopback host. No user, password, or fragment. |
| `bearer_env` | `http` | Name of an environment variable whose value ev sends as `Authorization: Bearer`. |
| `headers` | `http` | Literal request headers. |
| `header_env` | `http` | Request headers whose values come from the named environment variables. |
| `oauth` | `http` | Sign-in settings; see [Sign in](#sign-in). |
| `disabled` | both | `true` keeps the server defined but unused. |
| `startup_timeout_ms` | both | Limit for connecting and initializing. Default 10000. |
| `operation_timeout_ms` | both | Limit for one listing or one tool call. Default 60000. |

Keep secrets out of these files. `bearer_env`, `header_env`, and
`oauth.client_secret_env` name variables that ev reads from the ev
server's environment; a missing or empty variable fails the connection,
for example with `MCP bearer environment variable NAME is missing or
empty`. The server keeps the environment it started with: export the
variable in the shell that starts the server, or run `ev restart` from a
shell that has it. An
`Authorization` header is accepted only in `header_env`, without
`bearer_env` and `oauth`. Protocol headers such as `Host`, `Accept`,
`Content-Type`, and `Mcp-Session-Id` are rejected.

An example `http` definition:

```json
{
  "transport": "http",
  "url": "https://mcp.example.com/mcp",
  "bearer_env": "EXAMPLE_MCP_TOKEN"
}
```

## Commands

Every command works on one working directory: the current one, or the one
you pass with `--cwd DIR`. That directory selects the project file and the
trust decisions.

| Command | Effect |
| --- | --- |
| `list` | Prints JSON with a `servers` array. Each entry has `name`, `source`, `transport`, `trust`, `fingerprint`, and `disabled`. |
| `list --connect` | Also connects to each usable server and adds a `health` array. The whole probe has 20 seconds. |
| `show NAME` | Prints the entry and its full definition. |
| `add NAME FILE` | Saves the definition in the profile, replacing a server of the same name. The ev server reads `FILE`; a relative path is relative to the working directory. |
| `enable`, `disable` | Clears or sets `disabled` on a profile server. |
| `remove NAME` | Deletes a profile server. |
| `trust approve\|reject NAME FINGERPRINT` | Records your decision on a project server; see [Trust project servers](#trust-project-servers). |
| `auth NAME`, `logout NAME` | Signs in to, or out of, a server that uses OAuth; see [Sign in](#sign-in). |

`enable`, `disable`, and `remove` change only the profile and answer
`MCP profile server not found` for a project server. To change a project
server, edit `.mcp.json`.

A `health` entry has a `status` of `connected`, `not connected`,
`unavailable`, or `connection failed`, with the `error` when there is one.
`skipped` names tools that ev cannot offer and the reason: the tool's
schema does not describe an object, or its description or schema is too
large.

With `--remote NAME`, only `ev mcp list` without `--connect` works, and it
omits fingerprints.
The other commands answer `perform this operation on the executing
machine`: run them in a terminal on the machine that runs that ev server.

## Trust project servers

A repository can carry a `.mcp.json`, so cloning one must not be enough to
run its commands. A project server is unused until you approve its exact
definition.

1. Run `ev mcp list`. A new project server has `"trust":"unapproved"` and a
   `fingerprint`, which is the SHA-256 of its definition.
2. Run `ev mcp show NAME` and read the command or URL.
3. Run `ev mcp trust approve NAME FINGERPRINT` with the fingerprint from
   step 1.

```mermaid
stateDiagram-v2
    [*] --> unapproved: definition appears in .mcp.json
    unapproved --> approved: ev mcp trust approve
    unapproved --> rejected: ev mcp trust reject
    approved --> unapproved: definition edited
    rejected --> unapproved: definition edited
```

`ev mcp trust reject NAME FINGERPRINT` records a refusal instead, and a
later decision on the same fingerprint replaces an earlier one. ev stores
decisions in `~/.ev/mcp-trust.json`, keyed by the working directory's real
path, the name, and the fingerprint. Any edit to the definition changes the
fingerprint, so the server is `unapproved` again until you approve the new
one. If the definition changed after you listed it, the command fails with
`MCP project definition changed or missing; inspect and retry with current
fingerprint`.

## Sign in

An `http` server that uses OAuth needs an `oauth` object in its definition
(an empty object `{}` is enough when the server supports client
registration) and a sign-in from you:

```sh
ev mcp auth NAME
```

The command prints a URL. Open it and approve access; the browser then
redirects to a listener that the command opened on `127.0.0.1`. If the
browser runs on another machine, paste the final redirected URL into the
command's terminal. The command waits up to 300 seconds. Tool calls never
start a sign-in: they use the saved credentials, refresh them when they
expire, and otherwise fail with `MCP OAuth credentials missing; run ev mcp
auth NAME`. A project server must be approved before you can sign in to
it; otherwise the command fails with `MCP OAuth server missing, disabled
or unapproved`.

`ev mcp auth` and `ev mcp logout` run in your terminal, not in the ev
server, so they refuse `--remote`. Run them on the machine that runs the ev
server, as the same account. Credentials are files in `~/.ev/mcp-auth/`.
`ev mcp logout NAME` deletes them. A change to the server's `url` or
`oauth` settings invalidates saved credentials.

| `oauth` field | Meaning |
| --- | --- |
| `client_id` | A client that you registered. Without it, ev registers itself with the authorization server, which must offer a registration endpoint. |
| `client_secret_env` | Environment variable that holds the client secret, set for `ev mcp auth` and for the ev server. Requires `client_id` and `issuer`. |
| `issuer` | The authorization server. Without it, ev discovers one from the MCP server. |
| `scopes` | Scopes to request, at most 64. Default: the scopes that the authorization server advertises. |
| `callback_port` | Port of the loopback listener. The callback path is `/auth/callback`. |
| `redirect_uri` | A full loopback `http` URL with a port and path, in place of `callback_port`. Requires `client_id`. |

The authorization server must support PKCE with `S256`.

## Limits

| Limit | Value |
| --- | --- |
| Servers across both files | 32 |
| Size of a configuration or definition file | 1 MiB |
| Headers per server, and their total size | 64, 64 KiB |
| `startup_timeout_ms`, `operation_timeout_ms` | 100 to 300000 |
| One protocol message, either direction | 2 MiB |
| Arguments of one tool call | 128 KiB |
| Tools in one server's catalog | 1024 |
| Descriptions and schemas of one catalog, in total | 1 MiB |
| One tool's description; one tool's schema | 16 KiB; 128 KiB |
| Schemas of all tools selected in a session | 256 KiB |
| Matches in one `mcp_search` reply | 16 KiB |

A tool over the per-tool limits is skipped; a catalog over the catalog
limits fails that server's listing. When a search leaves matches out,
its reply counts them in `omitted_matches`.

## When a call fails

| Error ends with | Meaning |
| --- | --- |
| `the call was not sent` | Nothing ran on the server. |
| `call failed: REASON`, with nothing after the reason | The server received the call and answered with an error. |
| `outcome may be unknown, do not blindly repeat` | The call was sent and the reply was lost or late. Check the server's state first. |
| `ev connects again next turn` | The connection failed or was closed; ev does not reconnect during this turn. |
| `tool schema changed; inspect configuration and reselect the tool` | The server now lists a different schema than the one selected. |

A `stdio` server that exits between calls, or while it waits between
turns, is started again at its next use, at most once per turn.

Two errors come before any call. `MCP command not found on the session
PATH` means that the ev server's `PATH`, with the definition's `env`
applied, has no executable of that name: give `command` as an absolute
path or set `PATH` in `env`. `MCP server unavailable or not trusted`
means that the server is disabled, not approved, or not defined for the
session's working directory.

## Source

- [config.rs](../crates/ev-mcp/src/config.rs): files, validation, trust.
- [runtime.rs](../crates/ev-mcp/src/runtime.rs): search, selection, calls.
- [transport.rs](../crates/ev-mcp/src/transport.rs): `stdio` and `http`.
- [oauth.rs](../crates/ev-mcp/src/oauth.rs): sign-in and credentials.
- [integrations.rs](../crates/ev-tools/src/integrations.rs): the session
  tools `mcp_search` and `mcp_select_tool`.
- [mcp.rs](../crates/ev-server/src/mcp.rs): the `/v1/mcp-servers` routes,
  listed in [http-api-routes.md](http-api-routes.md).
