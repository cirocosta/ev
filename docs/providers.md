# Model providers and settings

ev does not contain a model. The ev server sends each request to a
provider: a service or local program that runs a large language model.
This guide explains how the server chooses a provider and a model, where
it finds credentials, and which files under the configuration directory
hold these choices.

With no configuration, sessions use the `codex` provider, which reuses
the login of the [Codex CLI](https://github.com/openai/codex#quickstart).
Run `codex login` once on the machine that runs the ev server, then pick
a model per session when you want a different one:

```sh
ev --provider codex --model gpt-6.1-sol --effort medium "explain this repository"
```

## Adapters, connections, and roles

Three terms describe the configuration:

- An adapter is the code in ev that speaks one provider's protocol.
- A connection is one configured provider: an ID, a display name, an
  adapter, and a list of model IDs. The `--provider` flag takes a
  connection ID.
- A role is a job the server needs a model for. Each role is assigned a
  connection and a model.

```mermaid
flowchart LR
    R["Role, for example work"] -->|assigned to| C["Connection, for example codex"]
    C -->|uses| A["Adapter"]
    C -->|reads| K["Credentials"]
    A -->|requests| P["Provider service or CLI"]
```

### Adapters

| Adapter | Reaches | Credentials | Can serve |
| --- | --- | --- | --- |
| `codex` | The Codex service, with your Codex CLI subscription login | `codex login` | `work`, `background`, `realtime`, `dictation` |
| `claude` | The `claude` executable (Claude Code) found on `PATH` | `claude auth login` | `work` |
| `openrouter` | `https://openrouter.ai/api/v1` | API key | `work`, `background` |
| `chat` | Any Chat Completions endpoint you name with `base_url` | API key | `work`, `background` |
| `router` | A fixed router endpoint compiled into ev | API key | `work`, `background` |
| `typesafe` | The Jev decision service | API key | `decisions` |

A `chat` connection requires a `base_url`. The URL must use HTTPS, or
HTTP to `localhost` or a loopback address, and must not contain a user
name, password, query, or fragment. No other adapter accepts a
`base_url`. ev sends requests to `<base_url>/chat/completions`.

The `claude` adapter differs from the others. ev starts Claude Code for
each turn, and Claude Code runs its own tools (Read, Edit, Write, Bash,
search). ev records the conversation and decides each tool permission,
but the ev tools are not available in such a session: no `memory`,
`subagent`, or `decide` tool, no skills tool, and no MCP servers.

### Built-in connections

Until you save settings, the server uses these connections. A `codex` or
`claude` connection must have an ID equal to its adapter, so there is one
of each.

| ID | Adapter | Models, first is the default |
| --- | --- | --- |
| `codex` | `codex` | `gpt-6.1-terra`, `gpt-6.1-sol`, `gpt-6-luna` |
| `claude` | `claude` | `claude-sonnet-5-5`, `claude-opus-5-5`, `claude-haiku-5-5` |
| `ai-model-router` | `router` | `Smart`, `Fast`, `Heavy` |
| `openrouter` | `openrouter` | `z-ai/glm-5.3-flash` and nine more; see [catalog.rs](../crates/ev-provider/src/catalog.rs) |
| `typesafe` | `typesafe` | `jev-1.14.0` |

A `claude` connection takes exact model IDs only. The aliases `default`,
`opus`, `sonnet`, `haiku`, and `fable` fail with `select an exact Claude
model ID, such as claude-sonnet-5-5`.

### Roles

| Role | Used for | Built-in assignment |
| --- | --- | --- |
| `work` | The model that runs session turns. It must stay enabled. | `codex`, `gpt-6.1-terra`, effort `low` |
| `background` | Work the server runs outside session turns; see [The background role](#the-background-role) | `codex`, `gpt-6-luna`, effort `low`, budget 120 runs per hour |
| `decisions` | Jev, the judge behind [goals](goals.md) and [ev decide](decide.md) | `typesafe`, `jev-1.14.0`, budget 20 per hour, **disabled** |
| `realtime` | Voice conversation with a session | `codex`, `gpt-live-1-codex`, voice `maple` |
| `dictation` | Speech transcription | `codex`, no model |

The `work` assignment is the default for new sessions. The viewer shows
these roles under **Settings > Defaults**, where `decisions` appears as
**Decisions**.

### The background role

The `background` role pays for two routines that call a model outside
any turn. Neither has tools, and neither changes a session's
conversation.

| Routine | What it does | When it runs |
| --- | --- | --- |
| Session labels | Reads the new records of an open top-level session and writes the AI title, description, summary, and milestones that the viewer shows for it | When a session has new activity, at most once a minute for each session; up to 4 runs at once while its label is behind a finished turn |
| Memory consolidation | Proposes merges, rewrites, removals, and promotions of durable memory facts; see [Memory](memory.md) | When the facts of a scope changed, at most once every 6 hours for each scope |

Each run is one request to the role's model, with a 45-second limit. The
server counts the runs of both routines, for all sessions, against the
role's `budget` over the last 60 minutes: 120 by default. The count is
kept in memory and starts again when the server restarts. A run that
fails is tried again after 5 minutes.

A label run reads the oldest records that the label does not cover yet,
at most 32 records or 24,000 bytes, so after a burst of activity a label
can be behind its session. While it is behind the final answer of a turn
that ended, the model's account of that turn is not shown:

- The briefing, which the hover card of the session shows, reads `A turn
  finished after the activity summarized here. The summary is catching
  up.`
- The next step is empty.
- The state comes from the session: `waiting` while a question or an
  approval is open, `working` while a turn runs, and `done` otherwise.
- The title, description, summary, and milestones stay as the model
  wrote them.

The scheduled routine then runs again at once for that session, at most
4 runs in a row, until the label covers that answer. Each run reads
records that no other run reads, and each counts against the budget.
The **Refresh AI title and summary** button still makes one run.

While the role is disabled, sessions keep the title taken from their
first message, get no summary or milestones, and memory is not
consolidated. Sessions themselves work as before. The viewer's
**Refresh AI title and summary** button then fails with `background is
disabled; enable Background in Settings > Defaults`. While the budget is
spent, that button, and each scheduled run, fails with:

```text
background hourly budget is exhausted; try again later or raise its budget
```

To turn the role off, disable **Background** under **Settings >
Defaults**, set `defaults.background.enabled` to `false` with `PUT
/v1/providers/defaults`, or start the server with `EV_ROUTINES=off`,
which also disables `decisions`. To raise the budget, change
`defaults.background.budget`.

The same server thread also asks Jev about finished turns. Those audits
belong to the `decisions` role and its budget, not to this one; see
[Goals](goals.md).

## Where credentials come from

The server resolves credentials for a connection in this order:

1. A saved choice in `provider-<id>-auth.json` (see
   [Files](#files-in-the-configuration-directory)). A saved API key wins.
   A connection marked logged out fails with `provider is logged out;
   select credentials`, and nothing below applies.
2. For `codex`: the Codex CLI login in `$CODEX_HOME/auth.json`
   (`~/.codex/auth.json` by default). ev reads the access token and never
   refreshes or rewrites that file. When the token expires or the
   service rejects it, the turn fails with `expired or rejected Codex CLI
   login; run codex login`.
3. For `claude`: the Claude Code CLI's own login. ev starts `claude` and
   does not read its credentials.
4. For the built-in `openrouter` connection: the `OPENROUTER_API_KEY`
   environment variable. For the built-in `ai-model-router` connection:
   `AI_MODEL_ROUTER_KEY`.
5. Anything else needs a saved API key. This includes every `chat`
   connection, the `typesafe` connection, and any `openrouter` or
   `router` connection that you add under another ID.

The server reads environment variables from its own environment, not
from the client's. The first `ev` command starts the server and passes
its environment on, so export the variable before that command, or run
`ev restart` from a shell that has it.

To save an API key, use the viewer's settings or the credentials route
in [HTTP routes](#http-routes). A saved key is bound to the connection's
adapter and `base_url`. If you change the `base_url`, the key stops
applying and the server reports `credentials belong to another
connection; select credentials again`. A key can be at most 32 KiB.
`codex` and `claude` connections refuse a key with `use the external
subscription CLI login`.

A turn on a connection that has no API key ends at once, before any
request. The error names the connection and the repair, and never
contains a key. For a connection with the ID `local`:

```text
connection local has no API key; save one in the viewer's settings or with PUT /v1/providers/local/credentials
```

For the built-in `openrouter` and `ai-model-router` connections, the
text also names the environment variable to set. The status listing
shows the same text as the connection's `problem`. The turn's `turn.end`
record has the `reason` `credentials` and the connection's ID in
`connection`; see [Records of a turn](http-api.md#records-of-a-turn).
The session keeps its conversation: save the key, then send the message
again. In the viewer, the end of that turn offers **Open connection
settings**; see [Turns](ev-view/feed.md#turns).

## Set up a provider

Do each setup on the machine that runs the ev server, as the account
that runs it. The steps that call the HTTP API use this helper, which
talks to the server's Unix socket and needs `curl` and `jq`. Run one
`ev` command first so that the server is running.

```sh
sock="${EV_STATE:-$HOME/.local/state/ev}/ev.sock"
api() { curl -sS --unix-socket "$sock" -H 'X-Ev-Client: setup' "$@"; }
```

To see what the server thinks of each connection's credentials:

```sh
api http://localhost/v1/providers/settings |
  jq '.providers[] | {id, auth_configured, auth_source, problem}'
```

### Codex login

1. Install the Codex CLI and run `codex login`.
2. Run `ev "say hello"`. No ev configuration is needed.

ev does not refresh the login. When a turn fails with `expired or
rejected Codex CLI login; run codex login`, sign in again with the
Codex CLI.

### Claude Code

1. Install Claude Code so that the `claude` executable is on `PATH`.
2. Run `claude auth login`.
3. Run `ev --provider claude "say hello"`.

ev cannot see the Claude Code login, so the status listing always shows
the `claude` connection with `auth_configured` `false` and the problem
`use claude auth status to check the external CLI login`. That entry is
not a failure. When `claude` cannot start, the turn fails with `start
Claude Code: install claude, run claude auth login, and check the
session directory`.

### An API-key provider

For the built-in `openrouter` connection, either export the key in the
server's environment:

```sh
export OPENROUTER_API_KEY=...   # your key
ev restart
ev --provider openrouter "say hello"
```

or save the key in the configuration directory. A saved key works for
any connection that takes one, and it survives a restart:

```sh
revision=$(api http://localhost/v1/providers/settings | jq -r .revision)
read -rs key   # type or paste the key, then press Enter
jq -n --arg r "$revision" --arg k "$key" '{revision: $r, source: "key", key: $k}' |
  api -X PUT --data @- http://localhost/v1/providers/openrouter/credentials
```

`ev restart` refuses while sessions are working, with `the local server
has active work; finish it or use ev restart --force`. `--model` accepts
any model ID that the provider serves, whether or not the connection
lists it.

### A local Chat Completions server

The server must accept `POST <base_url>/chat/completions` with
`"stream": true`, answer with a `text/event-stream` body, and support
tool calls, because every session sends tool definitions.

1. Add a `chat` connection. This writes `providers.json`:

   ```sh
   api http://localhost/v1/providers/settings |
     jq '{revision, config: (.config | .connections += [{
       id: "local", name: "Local server", adapter: "chat",
       base_url: "http://127.0.0.1:8080/v1", models: ["my-model"]}])}' |
     api -X PUT --data @- http://localhost/v1/providers/settings
   ```

2. Save a key. ev requires one for every `chat` connection and sends it
   as a bearer token, so save any nonempty text when your server needs
   no key. Step 1 changed the revision, so read it again:

   ```sh
   revision=$(api http://localhost/v1/providers/settings | jq -r .revision)
   jq -n --arg r "$revision" '{revision: $r, source: "key", key: "unused"}' |
     api -X PUT --data @- http://localhost/v1/providers/local/credentials
   ```

3. Run `ev --provider local "say hello"`.

ev assumes a context window of 128,000 tokens for a model it does not
know. When your model's window is smaller, state it in
`~/.ev/models-local.json`, or long sessions overflow the window before
ev compacts them (see [Model metadata
overrides](#model-metadata-overrides)):

```json
[{"id": "my-model", "context_tokens": 32768}]
```

To make a connection the default for new sessions, assign it to the
`work` role in the viewer under **Settings > Defaults**, or with `PUT
/v1/providers/defaults` (see [HTTP routes](#http-routes)).

## Choose a provider, model, and effort for a session

Commands that start a session accept three flags:

| Flag | Meaning | When omitted |
| --- | --- | --- |
| `--provider NAME` | Connection ID | The `work` connection |
| `--model ID` | Model ID for that connection | The `work` model, or the first model of the connection you named |
| `--effort LEVEL` | Reasoning effort | The `work` effort |

If you name a connection that has no models and pass no `--model`, the
command fails with `provider has no default model; specify --model`. An
unknown ID fails with `unknown provider connection`.

`GET /v1/models` lists the connections that can run sessions, with their
models and effort levels: `low`, `medium`, `high` for a `claude`
connection, and `minimal`, `low`, `medium`, `high` for the others.

What the effort does depends on the adapter:

- `codex` sends it to the service as the reasoning effort. An empty
  effort leaves the choice to the service.
- `claude` requires one of `low`, `medium`, `high`, `xhigh`, or `max`.
  An empty effort or `minimal` fails the turn with `select explicit
  Claude effort: low, medium, high, xhigh, or max`. The `--effort` flag
  accepts `xhigh` and `max`; a role assignment in `providers.json` does
  not.
- `openrouter`, `chat`, and `router` do not send the effort to the
  provider.

In an interactive terminal session, `/provider [NAME [MODEL]]`,
`/model [ID]`, and `/effort [LEVEL]` change the running session. Without
an argument, each shows the current value. `ev ask --id ID` with these
flags changes an idle session before it continues. [Sessions](sessions.md)
covers the commands themselves.

## Files in the configuration directory

The configuration directory is `$EV_HOME`, `~/.ev` by default. All files
are optional.

| File | Holds | Written by |
| --- | --- | --- |
| `providers.json` | Connections and role assignments | The server, when you save settings; you can edit it |
| `provider-<id>-auth.json` | The credential choice for one connection, with any saved API key | The server's credentials routes |
| `settings.json` | Other server and viewer settings | You and the viewer |
| `models.json`, `models-<id>.json` | Model metadata overrides | You |

**`providers.json` and the `provider-<id>-auth.json` files must be
regular files (not symbolic links), owned by the user that runs the
server, with no group or other permissions (`chmod 600`). Otherwise the
server refuses them with `private credential/settings file must be a
regular file with mode 0600`, and no session can start until you fix the
file.** `settings.json` has no such check. Do not put API keys in it.

### `providers.json`

While this file is absent, the built-in settings above apply. The server
creates it, with mode 0600, the first time you save settings from the
viewer or over HTTP. Saving first and editing afterward is the easiest
way to get a complete file. The server notices an edit on its next read;
no restart is needed.

The file is one JSON object of at most 1 MiB. Unknown fields are errors,
and an invalid file fails every request that needs a provider with
`invalid provider settings JSON; repair or remove the file`.

| Field | Type | Meaning |
| --- | --- | --- |
| `connections` | array | The connections |
| `connections[].id` | string | 1 to 64 characters: lowercase letters, digits, `_`, `-`; starts with a letter; unique |
| `connections[].name` | string | Display name, 1 to 256 bytes |
| `connections[].adapter` | string | One of the adapters above |
| `connections[].base_url` | string | Endpoint; `chat` only. Default: empty |
| `connections[].models` | array of strings | Model IDs offered in pickers; the first is the connection's default. Default: empty, which means the adapter's built-in list |
| `defaults` | object | One assignment for each of `work`, `background`, `decisions`, `realtime`, `dictation` |

Each assignment has these fields. A field that is missing takes the
value in the last column, not the built-in assignment, so a hand-written
file must spell out every role it wants enabled.

| Field | Type | Meaning | When missing |
| --- | --- | --- | --- |
| `connection` | string | Connection ID. Its adapter must be able to serve the role. | `""` |
| `model` | string | Model ID. A `chat` connection requires one; `decisions` accepts only `jev-1.14.0`; `realtime` requires `gpt-live-1-codex`; `dictation` takes none. | `""` |
| `effort` | string | `minimal`, `low`, `medium`, `high`, or empty | `""` |
| `enabled` | boolean | Whether the role is on. `work` must be `true`. | `false` |
| `budget` | integer | Runs per hour. Must be positive when `background` or `decisions` is enabled. | `0` |
| `voice` | string | `realtime` only: `arbor`, `breeze`, `cove`, `ember`, `juniper`, `maple`, `sol`, `spruce`, or `vale` | `""` |

This example fragment adds a local Chat Completions server as a
connection. It is not a complete file:

```json
{
  "id": "local",
  "name": "Local server",
  "adapter": "chat",
  "base_url": "http://127.0.0.1:8080/v1",
  "models": ["my-model"]
}
```

### Environment overrides

These variables, set in the server's environment, apply over the saved
assignments without changing `providers.json`.

| Variable | Effect |
| --- | --- |
| `EV_PROVIDER` | Sets the `work` connection. If it differs from the saved one, the `work` model becomes that connection's first model. |
| `EV_MODEL` | Sets the `work` model |
| `EV_EFFORT` | Sets the `work` effort |
| `EV_ROUTINES=off` | Disables the `background` and `decisions` roles |
| `EV_HOME` | Moves the configuration directory |
| `CODEX_HOME` | Moves the directory that holds the Codex CLI login |

### Model metadata overrides

`models.json` (for the `codex` connection) and `models-<id>.json` (for
any other connection) each hold a JSON array of objects with `id`,
`context_tokens`, `vision`, and `auto_compact_tokens`. They override
or supply a model's context window, vision support, and automatic
compaction threshold. Compaction is the step that replaces the old part
of a long conversation with a summary. A file that is not valid JSON is
ignored without an error.
[catalog.rs](../crates/ev-provider/src/catalog.rs) has the built-in
values and the rules that combine them.

### `settings.json`

`settings.json` is one JSON object for settings that are not about
providers. The provider code ignores it: a `provider` key here has no
effect. Each reader takes its own keys and ignores the others.

Keep the file valid JSON. When it is not, `ev serve` without a
`--tailscale` flag refuses to start with `invalid settings JSON`, and
the session tools that reach other sessions fail with `cannot load
session approvals from <path>`.

| Key | Meaning | Default | Guide |
| --- | --- | --- | --- |
| `tailscale` | Boolean. Whether the server also serves its API to your Tailscale network. `ev serve --tailscale=false` overrides it. | `true` | [Remote work](remote.md), [HTTP API](http-api.md) |
| `memory` | Boolean. `false` turns durable memory off, as does `EV_MEMORY=off`. | on | [Memory](memory.md) |
| `approvals.sessions` | Object with `list_machine`, `read_outside_tree`, and `send_outside_tree`, each `allow`, `ask`, or `deny`: what a session may do to sessions outside its own tree | `allow` | [Subagents](subagents.md) |
| `compute` | Object of named compute pools for pod sessions | none | [Remote work](remote.md) |
| `ssh_workers` | Array of machines the server reaches over SSH | none | [Remote work](remote.md) |
| `dictation` | Boolean. Computer-wide dictation in the viewer | `false` | [Dictation](ev-view/dictation.md) |
| `notification_sounds` | Boolean. Viewer notification sounds | `true` | [Viewer](ev-view/README.md) |
| `preview` | Object with file-preview Mermaid diagram, byte, and structural-mark limits | 50 diagrams, 16384 bytes, 768 marks | [Documents](ev-view/documents.md#the-file-preview) |

## What a call says of the prompt cache

A provider reads a cached prompt only as far as a request repeats the
one before it. Next to its [usage](context.md#token-usage-and-cost),
the `call` of an assistant `message` event records what the adapter
knows about that:

| Field of `call` | Meaning |
| --- | --- |
| `cache_reported` | `read` and `write`: whether the answer held a count of the input read from the cache, and of the input written to it. The journal leaves a count of zero out of `usage`, so `false` means the provider sent no count, and `true` without a count means it counted zero |
| `images_left_out` | How many images, the earliest, the request replaced with a note to fit its limits. A request shows at most 8 images and 18 MiB of them. Images leave four at a time, except that the byte limit can cut off the grid, since the newest image always stays: of images of 1, 1, 16, and 16 MiB, three are left out. A change from the call before means the request rewrote its history from the first of those images on, which can shorten the prefix the provider is able to reuse. Whether it read less from its cache shows only in `cached_input_tokens` |
| `cache_breakpoints` | `marked`: the request marked cache breakpoints, as ev does for Anthropic models on `openrouter` and `router`. `unmarked`: the connection asks for none. `refused`: it asks for them, its endpoint refused them, and the request went without |
| `record_end` | On a turn's reply and a diagram repair: how many message records the session held when it built the request, which sent none after them |

The `codex`, `chat`, `openrouter`, and `router` adapters fill the first
three, also on a finished `compact.attempt`. A `claude` session records
no `call`, and a journal from before these fields has none of them. An
absent field means unknown: it is not a zero and not `false`. After
retries, `usage` sums every attempt, and these fields describe the
attempt that answered.

## HTTP routes

The viewer's settings use these routes, and you can call them yourself.
[HTTP API](http-api.md) explains how to reach the server. "Local" means
the route answers only over the server's Unix socket.

| Route | Caller | Purpose |
| --- | --- | --- |
| `GET /v1/models` | Any client | Connections that can run sessions, with models and efforts |
| `GET /v1/providers/metrics?window=15m` | Any client | Request metrics per connection over the last `15m` (default) or `1h` |
| `GET /v1/providers/settings` | Any client | Saved settings, effective role assignments, credential status of each connection, active overrides, and a `revision` |
| `PUT /v1/providers/settings` | Local | Replace the whole file. Body: `{"revision", "config"}` |
| `PUT /v1/providers/defaults` | Any client | Replace the role assignments. Body: `{"revision", "defaults"}` |
| `PUT /v1/providers/{id}/credentials` | Local | Save a credential choice. Body: `{"revision", "source", "key"}` with `source` one of `key`, `auto`, `logged-out` |
| `DELETE /v1/providers/{id}/credentials` | Local | Mark the connection logged out. Body: `{"revision"}` |

`revision` is a hash of the saved settings. Every write must carry the
revision from the latest read; a stale one is refused as a conflict, so
two editors cannot overwrite each other. Responses report where each
credential comes from (`key`, `environment`, `subscription`, or `cli`)
and never include a key. [Enable the Decisions
role](decide.md#enable-the-decisions-role) shows a complete read-modify-write
example.

## Related

- [Getting started](getting-started.md): the server and a first session
- [ev decide](decide.md) and [Goals](goals.md): the `decisions` role in
  use
- Source: [config.rs](../crates/ev-provider/src/config.rs),
  [auth.rs](../crates/ev-provider/src/auth.rs),
  [providers.rs](../crates/ev-protocol/src/providers.rs),
  [server routes](../crates/ev-server/src/providers.rs)
