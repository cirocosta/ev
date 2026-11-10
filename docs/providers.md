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
`base_url`.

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
| `background` | Work the server runs outside session turns | `codex`, `gpt-6-luna`, effort `low`, budget 120 runs per hour |
| `decisions` | Jev, the judge behind goals and [ev decide](decide.md) | `typesafe`, `jev-1.14.0`, budget 20 per hour, **disabled** |
| `realtime` | Voice conversation with a session | `codex`, `gpt-live-1-codex`, voice `maple` |
| `dictation` | Speech transcription | `codex`, no model |

The `work` assignment is the default for new sessions. The viewer shows
these roles under **Settings > Defaults**, where `decisions` appears as
**Decisions**.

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
compaction threshold.
[catalog.rs](../crates/ev-provider/src/catalog.rs) has the built-in
values and the rules that combine them.

### `settings.json`

`settings.json` is one JSON object for settings that are not about
providers. The provider code ignores it: a `provider` key here has no
effect.

| Key | Meaning | Default | Guide |
| --- | --- | --- | --- |
| `tailscale` | Boolean. Whether the server also serves its API to your Tailscale network. `ev serve --tailscale=false` overrides it. | `true` | [Remote servers](remote.md), [HTTP API](http-api.md) |
| `memory` | Boolean. `false` turns durable memory off, as does `EV_MEMORY=off`. | on | [Memory](memory.md) |
| `approvals.sessions` | Object with `list_machine`, `read_outside_tree`, and `send_outside_tree`, each `allow`, `ask`, or `deny`: what a session may do to sessions outside its own tree | `allow` | [Subagents](subagents.md) |
| `compute` | Object of named compute pools for pod sessions | none | [Remote servers](remote.md) |
| `ssh_workers` | Array of machines the server reaches over SSH | none | [Remote servers](remote.md) |
| `dictation` | Boolean. Computer-wide dictation in the viewer | `false` | [Dictation](ev-view/dictation.md) |
| `notification_sounds` | Boolean. Viewer notification sounds | `true` | [Viewer](ev-view/README.md) |

## HTTP routes

The viewer's settings use these routes, and you can call them yourself.
[HTTP API](http-api.md) explains how to reach the server. "Local" means
the route answers only over the server's Unix socket.

| Route | Caller | Purpose |
| --- | --- | --- |
| `GET /v1/models` | Any client | Connections that can run sessions, with models and efforts |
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
- [ev decide](decide.md): the `decisions` role in use
- Source: [config.rs](../crates/ev-provider/src/config.rs),
  [auth.rs](../crates/ev-provider/src/auth.rs),
  [providers.rs](../crates/ev-protocol/src/providers.rs),
  [server routes](../crates/ev-server/src/providers.rs)
